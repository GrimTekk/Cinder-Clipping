//! The Home screen's live preview.
//!
//! A small worker reads the newest captured frame from the capture session's
//! mailbox, scales it down to the size the preview is shown at (area
//! averaging, so text and HUDs stay crisp instead of aliasing), and sends it
//! to the UI, which uploads it into a GPU texture as is. It runs only while
//! the preview is on screen and never touches the encoder thread, so it
//! cannot slow down capture.

use crate::engine::EngineMsg;
use crate::media::ffmpeg::{self, format::Pixel, software::scaling, sys as ff};
use crate::media::frame::{BufPool, FrameBuf, Layout, VideoFrame};
use crate::media::RawVideoFrame;
use crate::protocol::PreviewSize;
use crate::source::Mailbox;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Size of the scaled frame: fits inside `max`, keeps the aspect ratio, even
/// dimensions, and never upscales.
pub fn fit(src_w: u32, src_h: u32, max: PreviewSize) -> (u32, u32) {
    let (sw, sh) = (src_w.max(1) as f64, src_h.max(1) as f64);
    let scale = (max.max_width.max(2) as f64 / sw).min(max.max_height.max(2) as f64 / sh).min(1.0);
    let even = |v: f64| ((v.round() as u32).max(2)) & !1;
    (even(sw * scale), even(sh * scale))
}

#[derive(Default)]
struct Shared {
    size: Option<PreviewSize>,
    mailbox: Option<Arc<Mailbox>>,
}

/// Handle to the preview worker. Dropping it stops the worker.
pub struct LivePreview {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
}

impl LivePreview {
    pub fn start(tx: Sender<EngineMsg>) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, stop2) = (shared.clone(), stop.clone());
        std::thread::Builder::new()
            .name("cinder-preview".into())
            .spawn(move || worker(s2, stop2, tx))
            .expect("spawn preview thread");
        Self { shared, stop }
    }

    /// Show frames at this size, or stop with `None`.
    pub fn set_size(&self, size: Option<PreviewSize>) {
        self.shared.lock().expect("preview poisoned").size = size;
    }

    /// Read frames from this session (or none).
    pub fn set_source(&self, mailbox: Option<Arc<Mailbox>>) {
        self.shared.lock().expect("preview poisoned").mailbox = mailbox;
    }
}

impl Drop for LivePreview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Scaler {
    ctx: scaling::Context,
    key: (u32, u32, u32, u32, crate::media::color::FrameFormat),
}

fn worker(shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>, tx: Sender<EngineMsg>) {
    crate::media::init();
    // Two frames in flight to the UI plus one being filled.
    let pool = BufPool::new(3);
    let mut scaler: Option<Scaler> = None;
    let mut last_seq = 0u64;
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let (size, mailbox) = {
            let s = shared.lock().expect("preview poisoned");
            (s.size, s.mailbox.clone())
        };
        let (Some(size), Some(mailbox)) = (size, mailbox) else {
            // Idle: drop the scaler and spare buffers so nothing is held.
            scaler = None;
            pool.shrink();
            std::thread::sleep(Duration::from_millis(80));
            next = Instant::now();
            continue;
        };
        let interval = Duration::from_secs_f64(1.0 / size.fps.clamp(1, 60) as f64);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
        next = Instant::now().max(next + interval);

        let Some((seq, frame)) = mailbox.latest() else { continue };
        if seq == last_seq || frame.data.is_empty() {
            continue; // static screen, or a GPU-only frame with no pixels here
        }
        last_seq = seq;
        match scale(&frame, size, &pool, &mut scaler) {
            Ok(v) => {
                if tx.send(EngineMsg::Preview(Arc::new(v))).is_err() {
                    break;
                }
            }
            Err(e) => {
                tracing::warn!("preview scaling failed: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

fn scale(frame: &RawVideoFrame, size: PreviewSize, pool: &Arc<BufPool>, scaler: &mut Option<Scaler>) -> Result<VideoFrame, String> {
    // HDR is tone-mapped for the (SDR) window; 10-bit SDR is converted by
    // the scaler itself.
    let sdr;
    let frame = if frame.color == crate::media::color::SourceColor::Hdr10 {
        sdr = crate::media::color::to_bgrx8(frame, crate::media::color::PREVIEW_PEAK_NITS);
        &*sdr
    } else {
        frame
    };
    let (tw, th) = fit(frame.width, frame.height, size);
    let stride = tw as usize * 4;
    let mut out: FrameBuf = pool.get(stride * th as usize);
    if (tw, th) == (frame.width, frame.height) && frame.format == crate::media::color::FrameFormat::Bgrx {
        // Same size: copy rows (the capture stride may be padded).
        let row = frame.width as usize * 4;
        for y in 0..th as usize {
            out[y * stride..y * stride + row].copy_from_slice(&frame.data[y * frame.stride..y * frame.stride + row]);
        }
    } else {
        let key = (frame.width, frame.height, tw, th, frame.format);
        if scaler.as_ref().is_none_or(|s| s.key != key) {
            // Area averaging is the right filter for downscaling: every
            // source pixel counts, so fine detail doesn't shimmer.
            let ctx = scaling::Context::get(frame.format.pixel(), frame.width, frame.height, Pixel::BGRZ, tw, th, scaling::Flags::AREA)
                .map_err(|e| e.to_string())?;
            *scaler = Some(Scaler { ctx, key });
        }
        let ctx = &mut scaler.as_mut().expect("set above").ctx;
        if frame.data.len() < frame.stride * frame.height as usize {
            return Err("captured frame is smaller than its size says".into());
        }
        let src: [*const u8; 4] = [frame.data.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()];
        let src_stride: [i32; 4] = [frame.stride as i32, 0, 0, 0];
        let dst: [*mut u8; 4] = [out.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()];
        let dst_stride: [i32; 4] = [stride as i32, 0, 0, 0];
        let res = unsafe { ff::sws_scale(ctx.as_mut_ptr(), src.as_ptr(), src_stride.as_ptr(), 0, frame.height as i32, dst.as_ptr(), dst_stride.as_ptr()) };
        if res < 0 {
            return Err(ffmpeg::Error::from(res).to_string());
        }
    }
    Ok(VideoFrame {
        id: VideoFrame::next_id(),
        width: tw,
        height: th,
        layout: Layout::Bgrx,
        planes: vec![out],
        strides: vec![stride],
        at: frame.pts_us as f64 / 1e6,
        mix: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: u32, h: u32) -> PreviewSize {
        PreviewSize { max_width: w, max_height: h, fps: 30 }
    }

    #[test]
    fn fits_inside_and_never_upscales() {
        assert_eq!(fit(2560, 1440, size(1280, 1280)), (1280, 720));
        assert_eq!(fit(1920, 1080, size(4000, 4000)), (1920, 1080));
        assert_eq!(fit(1920, 1200, size(800, 450)), (720, 450));
        let (w, h) = fit(1001, 777, size(333, 999));
        assert!(w % 2 == 0 && h % 2 == 0 && w <= 334);
    }

    #[test]
    fn scales_a_frame_with_area_filter() {
        crate::media::init();
        let (w, h) = (64u32, 36u32);
        let mut data = vec![0u8; (w * h * 4) as usize];
        for px in data.chunks_exact_mut(4) {
            px.copy_from_slice(&[10, 20, 200, 255]);
        }
        let frame = RawVideoFrame::bgrx(w, h, (w * 4) as usize, data.into(), 0);
        let pool = BufPool::new(2);
        let mut scaler = None;
        let out = scale(&frame, size(32, 32), &pool, &mut scaler).unwrap();
        assert_eq!((out.width, out.height), (32, 18));
        assert_eq!(out.planes[0].len(), 32 * 18 * 4);
        // A flat colour stays the same colour.
        let px = &out.planes[0][100 * 4..100 * 4 + 3];
        assert!(px.iter().zip([10u8, 20, 200]).all(|(a, b)| a.abs_diff(b) <= 2), "{px:?}");
    }
}
