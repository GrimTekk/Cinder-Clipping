//! The Editor's previewer: scrubbing and real-time playback of a timeline.
//!
//! One long-lived thread owns the decoders, so scrubbing doesn't reopen the
//! file (and the GPU decoder) for every frame:
//!
//! - **Hardware decoding** through VA-API (AMD, Intel), CUDA/NVDEC (NVIDIA)
//!   or Vulkan Video, whichever this machine has, falling back to
//!   multi-threaded software decoding per file. `CINDER_HWDEC=off|vaapi|
//!   cuda|vulkan` overrides the choice.
//! - **NV12 output** at the source's own resolution (capped at
//!   `max_height`): half the memory of RGBA, and converted to RGB on the GPU
//!   by the viewer.
//! - **Bounded memory**: frames live in a small recycled pool, at most two
//!   files stay open, and everything is freed when the previewer is dropped
//!   (the UI drops it when the Editor tab closes).
//! - **Latest request wins**: a new seek or play cancels unfinished work,
//!   so dragging the playhead stays responsive.
//! - **Shown in step with the screen**: while playing, decoded frames wait
//!   in a [`FrameQueue`] with the moment each is due, and the UI takes the
//!   right one each time it draws. A frame never waits for the next redraw
//!   after arriving at a random moment, and the picture isn't rebuilt twice
//!   per frame.

use super::ffmpeg::{self, format::Pixel, software::scaling, sys as ff};
use super::frame::{BufPool, FrameBuf, Layout, Matrix, Mix, Transfer, VideoFrame, Yuv};
use super::video_enc::EncodeError;
use cinder_core::timeline::{Timeline, TransitionKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One clip as the player sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub path: PathBuf,
    pub in_s: f64,
    pub out_s: f64,
    pub speed: f64,
    /// Where it starts on the timeline.
    pub start: f64,
    /// Length of the whole file, in seconds.
    pub source_len: f64,
    /// The transition it comes in with.
    pub enter: Option<Enter>,
    /// How long it goes on past its end, under the next one's transition.
    pub tail: f64,
    /// Tells apart the decoders of two clips from one file that play at once.
    slot: u8,
}

/// A transition into a clip, in timeline seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Enter {
    pub kind: TransitionKind,
    pub start: f64,
    pub end: f64,
    /// The exported picture's size.
    pub size: (u32, u32),
}

impl Enter {
    pub fn progress(&self, t: f64) -> f64 {
        ((t - self.start) / (self.end - self.start)).clamp(0.0, 1.0)
    }
    fn covers(&self, t: f64) -> bool {
        t >= self.start - 1e-9 && t < self.end
    }
}

impl Segment {
    fn len(&self) -> f64 {
        (self.out_s - self.in_s) / self.speed
    }
    pub fn end(&self) -> f64 {
        self.start + self.len()
    }
    /// The first moment it is seen or heard.
    pub fn first(&self) -> f64 {
        self.enter.map_or(self.start, |e| e.start.min(self.start))
    }
    /// The last one.
    pub fn last(&self) -> f64 {
        self.end() + self.tail
    }
    /// Source time at timeline time `t`, which may be past either end of the
    /// clip under a transition; its file's first or last picture is held
    /// where the footage runs out.
    fn source_time(&self, t: f64) -> f64 {
        (self.in_s + (t - self.start) * self.speed).clamp(0.0, (self.source_len.max(self.out_s) - 1e-3).max(0.0))
    }
    fn key(&self) -> Key {
        (self.path.clone(), self.slot)
    }
}

/// One open decoder: the file, and which of its uses.
type Key = (PathBuf, u8);

/// `segments` without their transitions: each clip's own picture up to its
/// edges, as when one is being trimmed.
pub fn plain(mut segments: Vec<Segment>) -> Vec<Segment> {
    for s in &mut segments {
        (s.enter, s.tail) = (None, 0.0);
    }
    segments
}

/// The clip whose transition is under way at `t`.
fn entering(segments: &[Segment], t: f64) -> Option<usize> {
    segments.iter().position(|s| s.enter.is_some_and(|e| e.covers(t))).filter(|i| *i > 0)
}

pub fn segments(tl: &Timeline) -> Vec<Segment> {
    let spans = tl.transitions();
    let size = tl.output_size();
    let mut out: Vec<Segment> = Vec::with_capacity(tl.clips.len());
    let mut start = 0.0;
    for (i, c) in tl.clips.iter().enumerate() {
        let enter = spans.iter().find(|s| s.index == i).map(|s| Enter { kind: s.kind, start: s.start, end: s.end, size });
        let tail = spans.iter().find(|s| s.index == i + 1).map_or(0.0, |s| s.end - s.cut);
        let slot = match out.last() {
            Some(p) if enter.is_some() && p.path == c.source => 1 - p.slot,
            _ => 0,
        };
        out.push(Segment { path: c.source.clone(), in_s: c.in_s, out_s: c.out_s, speed: c.speed, start, source_len: c.source_duration, enter, tail, slot });
        start += c.duration();
    }
    out
}

/// What the previewer is asked to do. Each request carries a token that the
/// UI uses to ignore output from superseded requests.
#[derive(Debug, Clone)]
pub enum Request {
    /// Show the exact frame at timeline time `at`.
    Show { segments: Arc<Vec<Segment>>, at: f64, token: u64 },
    /// Play from `from` in real time until the end or the next request,
    /// with sound when `audio` is given. Frames go to the previewer's
    /// [`FrameQueue`] rather than out as [`Output::Frame`].
    Play { segments: Arc<Vec<Segment>>, from: f64, token: u64, audio: Option<Arc<super::preview_audio::AudioPlan>> },
    /// Stop playing; keep the decoders.
    Stop,
    /// Close the decoders and free their memory (the previewer stays).
    Release,
}

#[derive(Debug, Clone)]
pub enum Output {
    /// A frame asked for with [`Request::Show`].
    Frame { token: u64, frame: Arc<VideoFrame> },
    /// Playback reached the end (or was asked to stop).
    Ended { token: u64 },
    /// Nothing to show at that time (a gap or past the end).
    Empty { token: u64 },
    Error { token: u64, message: String },
}

/// The display's refresh rate, in millihertz, as last measured by the UI.
static DISPLAY_MHZ: AtomicU32 = AtomicU32::new(60_000);

/// Tell the players how often the screen refreshes (the UI measures it from
/// its frame ticks). Playback converts about as many frames as can be shown.
pub fn set_display_refresh(hz: f64) {
    if hz.is_finite() && (20.0..=1000.0).contains(&hz) {
        DISPLAY_MHZ.store((hz * 1000.0) as u32, AtomicOrdering::Relaxed);
    }
}

/// Seconds between screen refreshes.
pub fn display_interval() -> f64 {
    1000.0 / DISPLAY_MHZ.load(AtomicOrdering::Relaxed).max(1) as f64
}

/// The moment a redraw that starts at `now` is expected to reach the screen:
/// frames due by then are the ones to show.
pub fn present_by(now: Instant) -> Instant {
    now + Duration::from_secs_f64(display_interval() * 0.5)
}

/// Frames decoded ahead during playback, each with the moment it is due.
#[derive(Default)]
pub struct FrameQueue {
    inner: Mutex<QueueInner>,
}

#[derive(Default)]
struct QueueInner {
    token: u64,
    frames: VecDeque<(Instant, Arc<VideoFrame>)>,
}

impl FrameQueue {
    /// The newest frame of playback `token` due by `by`, with its due time.
    /// Older frames are dropped; later ones stay queued.
    pub fn take(&self, token: u64, by: Instant) -> Option<(Instant, Arc<VideoFrame>)> {
        let mut q = self.inner.lock().expect("frame queue poisoned");
        if q.token != token {
            return None;
        }
        let mut got = None;
        while q.frames.front().is_some_and(|(due, _)| *due <= by) {
            got = q.frames.pop_front();
        }
        got
    }

    fn start(&self, token: u64) {
        let mut q = self.inner.lock().expect("frame queue poisoned");
        q.token = token;
        q.frames.clear();
    }

    fn clear(&self) {
        self.inner.lock().expect("frame queue poisoned").frames.clear();
    }

    fn push(&self, due: Instant, frame: VideoFrame) {
        self.inner.lock().expect("frame queue poisoned").frames.push_back((due, Arc::new(frame)));
    }

    /// Frames waiting, after dropping any long overdue (nobody is drawing,
    /// say the window is hidden) so decoding never stalls on them.
    fn waiting(&self, now: Instant) -> usize {
        let mut q = self.inner.lock().expect("frame queue poisoned");
        while q.frames.len() > 1 && q.frames.front().is_some_and(|(due, _)| *due + Duration::from_millis(100) < now) {
            q.frames.pop_front();
        }
        q.frames.len()
    }

    /// Due time of the last frame queued.
    fn last_due(&self) -> Option<Instant> {
        self.inner.lock().expect("frame queue poisoned").frames.back().map(|(d, _)| *d)
    }
}

/// Handle to the previewer thread. Dropping it ends the thread.
pub struct Previewer {
    tx: Sender<Request>,
    queue: Arc<FrameQueue>,
}

impl std::fmt::Debug for Previewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Previewer")
    }
}

impl Previewer {
    /// Start the thread. `emit` gets every output; when it returns false
    /// (the UI went away) the thread ends and frees everything.
    pub fn spawn(max_height: u32, max_fps: f64, emit: impl FnMut(Output) -> bool + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let queue = Arc::new(FrameQueue::default());
        let q = queue.clone();
        std::thread::Builder::new()
            .name("cinder-previewer".into())
            .spawn(move || Worker::new(max_height, max_fps, q, emit).run(rx))
            .expect("spawn previewer thread");
        Self { tx, queue }
    }

    pub fn send(&self, r: Request) {
        let _ = self.tx.send(r);
    }

    /// Where playback frames wait to be shown (see [`FrameQueue::take`]).
    pub fn queue(&self) -> &FrameQueue {
        &self.queue
    }
}

// ---- hardware decoding -------------------------------------------------------

/// A hardware decoding device, shared by every file the previewer opens.
struct HwDevice {
    buf: *mut ff::AVBufferRef,
    pix: ff::AVPixelFormat,
}

unsafe impl Send for HwDevice {}

impl Drop for HwDevice {
    fn drop(&mut self) {
        unsafe { ff::av_buffer_unref(&mut self.buf) };
    }
}

fn hw_candidates() -> Vec<(ff::AVHWDeviceType, ff::AVPixelFormat, &'static str)> {
    use ff::AVHWDeviceType as T;
    use ff::AVPixelFormat as P;
    let vaapi = (T::AV_HWDEVICE_TYPE_VAAPI, P::AV_PIX_FMT_VAAPI, "VA-API");
    let cuda = (T::AV_HWDEVICE_TYPE_CUDA, P::AV_PIX_FMT_CUDA, "NVDEC");
    let vulkan = (T::AV_HWDEVICE_TYPE_VULKAN, P::AV_PIX_FMT_VULKAN, "Vulkan");
    match std::env::var("CINDER_HWDEC").map(|s| s.to_ascii_lowercase()).as_deref() {
        Ok("off" | "none" | "0" | "software") => vec![],
        Ok("vaapi") => vec![vaapi],
        Ok("cuda" | "nvdec") => vec![cuda],
        Ok("vulkan") => vec![vulkan],
        _ => match crate::gpu::primary_vendor() {
            crate::gpu::Vendor::Nvidia => vec![cuda, vaapi, vulkan],
            _ => vec![vaapi, vulkan, cuda],
        },
    }
}

fn open_hw_device() -> Option<HwDevice> {
    for (kind, pix, name) in hw_candidates() {
        let mut buf: *mut ff::AVBufferRef = ptr::null_mut();
        let device = if kind == ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI {
            std::ffi::CString::new(super::video_enc::vaapi_device()).ok()
        } else {
            None
        };
        let dev_ptr = device.as_ref().map_or(ptr::null(), |c| c.as_ptr());
        let res = unsafe { ff::av_hwdevice_ctx_create(&mut buf, kind, dev_ptr, ptr::null_mut(), 0) };
        if res >= 0 && !buf.is_null() {
            tracing::info!("editor preview decodes with {name}");
            return Some(HwDevice { buf, pix });
        }
    }
    tracing::info!("editor preview decodes in software");
    None
}

/// Picks the hardware format when the decoder offers it, else the first
/// software one. The wanted format is stashed in `opaque`.
unsafe extern "C" fn pick_format(ctx: *mut ff::AVCodecContext, fmts: *const ff::AVPixelFormat) -> ff::AVPixelFormat {
    unsafe {
        let want = (*ctx).opaque as usize as i32;
        let mut p = fmts;
        let mut first_sw = ff::AVPixelFormat::AV_PIX_FMT_NONE;
        while *p != ff::AVPixelFormat::AV_PIX_FMT_NONE {
            if *p as i32 == want {
                return *p;
            }
            let desc = ff::av_pix_fmt_desc_get(*p);
            let hw = !desc.is_null() && ((*desc).flags & ff::AV_PIX_FMT_FLAG_HWACCEL as u64) != 0;
            if !hw && first_sw == ff::AVPixelFormat::AV_PIX_FMT_NONE {
                first_sw = *p;
            }
            p = p.add(1);
        }
        first_sw
    }
}

// ---- one open file -------------------------------------------------------------

struct Source {
    input: ffmpeg::format::context::Input,
    stream: usize,
    tb: f64,
    decoder: ffmpeg::decoder::Video,
    hw: bool,
    frame_dur: f64,
    /// Source time of the last frame decoded, to decode forward instead of
    /// seeking when the next request is just ahead.
    last_t: Option<f64>,
    /// A frame that was decoded but not used yet (it lay past the target).
    pending: Option<ffmpeg::frame::Video>,
    eof: bool,
}

impl Source {
    fn open(path: &Path, hw: Option<&HwDevice>) -> Result<Self, EncodeError> {
        let input = ffmpeg::format::input(path)?;
        let stream = input.streams().best(ffmpeg::media::Type::Video).ok_or_else(|| EncodeError::Other("file has no video".into()))?;
        let index = stream.index();
        let tb = f64::from(stream.time_base());
        let rate = stream.avg_frame_rate();
        let fps = if rate.denominator() != 0 && rate.numerator() > 0 { f64::from(rate) } else { 60.0 };
        let mut ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        if let Some(dev) = hw {
            unsafe {
                let raw = ctx.as_mut_ptr();
                (*raw).hw_device_ctx = ff::av_buffer_ref(dev.buf);
                (*raw).opaque = dev.pix as i32 as usize as *mut std::ffi::c_void;
                (*raw).get_format = Some(pick_format);
            }
        } else {
            ctx.set_threading(ffmpeg::codec::threading::Config { kind: ffmpeg::codec::threading::Type::Frame, count: threads });
        }
        let decoder = ctx.decoder().video()?;
        Ok(Self { input, stream: index, tb, decoder, hw: hw.is_some(), frame_dur: 1.0 / fps.clamp(1.0, 1000.0), last_t: None, pending: None, eof: false })
    }

    fn seek(&mut self, t: f64) -> Result<(), EncodeError> {
        let ts = (t.max(0.0) * 1e6) as i64;
        self.input.seek(ts, ..ts + 1)?;
        self.decoder.flush();
        self.last_t = None;
        self.pending = None;
        self.eof = false;
        Ok(())
    }

    /// The next decoded frame and its source time, or None at the end.
    fn next(&mut self) -> Result<Option<(ffmpeg::frame::Video, f64)>, EncodeError> {
        if let Some(f) = self.pending.take() {
            let t = self.time_of(&f);
            return Ok(Some((f, t)));
        }
        let mut frame = ffmpeg::frame::Video::empty();
        loop {
            if self.decoder.receive_frame(&mut frame).is_ok() {
                let t = self.time_of(&frame);
                self.last_t = Some(t);
                return Ok(Some((frame, t)));
            }
            if self.eof {
                return Ok(None);
            }
            let mut packet = ffmpeg::Packet::empty();
            match packet.read(&mut self.input) {
                Ok(()) => {
                    if packet.stream() == self.stream {
                        // A corrupt packet is skipped rather than ending playback.
                        let _ = self.decoder.send_packet(&packet);
                    }
                }
                Err(ffmpeg::Error::Eof) => {
                    let _ = self.decoder.send_eof();
                    self.eof = true;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn time_of(&self, f: &ffmpeg::frame::Video) -> f64 {
        f.timestamp().or(f.pts()).map(|p| p as f64 * self.tb).unwrap_or(self.last_t.unwrap_or(0.0) + self.frame_dur)
    }

    /// Whether decoding on gets to `t` sooner than seeking. Not once the file
    /// has ended: there is nothing more to decode, though its last frame may
    /// be wanted again.
    fn reaches(&self, t: f64) -> bool {
        !self.eof && self.last_t.is_some_and(|last| t >= last - 1e-6 && t - last < 1.5)
    }

    /// Decode up to the frame showing at source time `t`.
    fn frame_at(&mut self, t: f64, cancelled: &mut dyn FnMut() -> bool) -> Result<Option<ffmpeg::frame::Video>, EncodeError> {
        if !self.reaches(t) {
            self.seek(t)?;
        }
        let mut best: Option<ffmpeg::frame::Video> = None;
        let mut n = 0u32;
        while let Some((f, ft)) = self.next()? {
            if ft > t + self.frame_dur * 0.5 {
                // Past the target: show the previous frame, keep this one.
                if best.is_some() {
                    self.pending = Some(f);
                    break;
                }
                best = Some(f);
                break;
            }
            best = Some(f);
            n += 1;
            if n.is_multiple_of(8) && cancelled() {
                return Ok(None);
            }
        }
        Ok(best)
    }
}

// ---- conversion to NV12 -------------------------------------------------------------

/// A scaler and the (format, source size, target size) it was made for.
type CachedScaler = (scaling::Context, (Pixel, u32, u32, u32, u32));

struct Converter {
    pool: Arc<BufPool>,
    max_height: u32,
    scaler: Option<CachedScaler>,
    sw: ffmpeg::frame::Video,
    nv12: ffmpeg::frame::Video,
}

fn is_hw_format(p: Pixel) -> bool {
    matches!(p, Pixel::VAAPI | Pixel::CUDA | Pixel::VULKAN | Pixel::DRM_PRIME)
}

impl Converter {
    fn new(max_height: u32) -> Self {
        // Lookahead + two in flight to the UI + one on screen + one being made.
        Self { pool: BufPool::new(LOOKAHEAD + 4), max_height, scaler: None, sw: ffmpeg::frame::Video::empty(), nv12: ffmpeg::frame::Video::empty() }
    }

    fn convert(&mut self, frame: &ffmpeg::frame::Video, at: f64) -> Result<VideoFrame, EncodeError> {
        // Hardware frames come down to system memory first (NV12 or P010).
        let src: &ffmpeg::frame::Video = if is_hw_format(frame.format()) {
            unsafe {
                ff::av_frame_unref(self.sw.as_mut_ptr());
                let r = ff::av_hwframe_transfer_data(self.sw.as_mut_ptr(), frame.as_ptr(), 0);
                if r < 0 {
                    return Err(EncodeError::Ffmpeg(ffmpeg::Error::from(r)));
                }
                ff::av_frame_copy_props(self.sw.as_mut_ptr(), frame.as_ptr());
            }
            &self.sw
        } else {
            frame
        };
        let (w, h) = (src.width(), src.height());
        let yuv = yuv_of(src);
        let (tw, th) = if h > self.max_height {
            let th = self.max_height & !1;
            (((w as u64 * th as u64 / h.max(1) as u64) as u32).max(2) & !1, th)
        } else {
            (w & !1, h & !1)
        };
        if tw == 0 || th == 0 {
            return Err(EncodeError::Other("empty frame".into()));
        }
        let direct = (tw, th) == (w & !1, h & !1);
        match src.format() {
            Pixel::NV12 if direct => Ok(self.copy_semi_planar(src, tw, th, 1, Layout::Nv12(yuv), at)),
            Pixel::P010LE if direct => Ok(self.copy_semi_planar(src, tw, th, 2, Layout::P010(yuv), at)),
            Pixel::YUV420P | Pixel::YUVJ420P if direct => Ok(self.interleave_i420(src, tw, th, Layout::Nv12(yuv), at)),
            Pixel::YUV420P10LE if direct => Ok(self.interleave_i420_10(src, tw, th, Layout::P010(yuv), at)),
            fmt => {
                // Anything else (4:2:2, 4:4:4, RGB, or a size change): one
                // swscale pass at the target size, keeping 10-bit as 10-bit.
                let deep = unsafe {
                    let d = ff::av_pix_fmt_desc_get(fmt.into());
                    !d.is_null() && (*d).comp[0].depth > 8
                };
                let (out_fmt, layout, bytes) = if deep { (Pixel::P010LE, Layout::P010(yuv), 2) } else { (Pixel::NV12, Layout::Nv12(yuv), 1) };
                let key = (fmt, w, h, tw, th);
                if self.scaler.as_ref().is_none_or(|(_, k)| *k != key) {
                    let flags = if th < h { scaling::Flags::AREA } else { scaling::Flags::BICUBIC };
                    let ctx = scaling::Context::get(fmt, w, h, out_fmt, tw, th, flags | scaling::Flags::ACCURATE_RND | scaling::Flags::FULL_CHR_H_INT)?;
                    self.scaler = Some((ctx, key));
                    self.nv12 = ffmpeg::frame::Video::new(out_fmt, tw, th);
                }
                let (ctx, _) = self.scaler.as_mut().expect("set above");
                ctx.run(src, &mut self.nv12)?;
                let out = std::mem::replace(&mut self.nv12, ffmpeg::frame::Video::empty());
                let frame = self.copy_semi_planar(&out, tw, th, bytes, layout, at);
                self.nv12 = out;
                Ok(frame)
            }
        }
    }

    fn copy_plane(&self, src: &[u8], src_stride: usize, row: usize, rows: usize) -> (FrameBuf, usize) {
        let mut out = self.pool.get(row * rows);
        if src_stride == row {
            out.copy_from_slice(&src[..row * rows]);
        } else {
            for y in 0..rows {
                out[y * row..(y + 1) * row].copy_from_slice(&src[y * src_stride..y * src_stride + row]);
            }
        }
        (out, row)
    }

    /// NV12 (1 byte per sample) or P010 (2) as it is.
    fn copy_semi_planar(&self, f: &ffmpeg::frame::Video, w: u32, h: u32, bytes: usize, layout: Layout, at: f64) -> VideoFrame {
        let (y, ys) = self.copy_plane(f.data(0), f.stride(0), w as usize * bytes, h as usize);
        let cw = w.div_ceil(2) as usize * 2 * bytes;
        let (uv, uvs) = self.copy_plane(f.data(1), f.stride(1), cw, h.div_ceil(2) as usize);
        VideoFrame { id: VideoFrame::next_id(), width: w, height: h, layout, planes: vec![y, uv], strides: vec![ys, uvs], at, mix: None }
    }

    fn interleave_i420(&self, f: &ffmpeg::frame::Video, w: u32, h: u32, layout: Layout, at: f64) -> VideoFrame {
        let (y, ys) = self.copy_plane(f.data(0), f.stride(0), w as usize, h as usize);
        let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
        let mut uv = self.pool.get(cw * 2 * ch);
        let (u, v, us, vs) = (f.data(1), f.data(2), f.stride(1), f.stride(2));
        for row in 0..ch {
            let dst = &mut uv[row * cw * 2..(row + 1) * cw * 2];
            let (ur, vr) = (&u[row * us..row * us + cw], &v[row * vs..row * vs + cw]);
            for (i, px) in dst.chunks_exact_mut(2).enumerate() {
                px[0] = ur[i];
                px[1] = vr[i];
            }
        }
        VideoFrame { id: VideoFrame::next_id(), width: w, height: h, layout, planes: vec![y, uv], strides: vec![ys, cw * 2], at, mix: None }
    }

    /// Planar 10-bit (values in the low bits) to P010 (high bits,
    /// interleaved chroma), as software HEVC and AV1 decoders hand it out.
    fn interleave_i420_10(&self, f: &ffmpeg::frame::Video, w: u32, h: u32, layout: Layout, at: f64) -> VideoFrame {
        let up = |lo: u8, hi: u8| (u16::from_le_bytes([lo, hi]) << 6).to_le_bytes();
        let (wb, hh) = (w as usize * 2, h as usize);
        let mut y = self.pool.get(wb * hh);
        let (src, ss) = (f.data(0), f.stride(0));
        for row in 0..hh {
            let s = &src[row * ss..row * ss + wb];
            for (d, p) in y[row * wb..(row + 1) * wb].chunks_exact_mut(2).zip(s.chunks_exact(2)) {
                d.copy_from_slice(&up(p[0], p[1]));
            }
        }
        let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
        let mut uv = self.pool.get(cw * 4 * ch);
        let (u, v, us, vs) = (f.data(1), f.data(2), f.stride(1), f.stride(2));
        for row in 0..ch {
            let dst = &mut uv[row * cw * 4..(row + 1) * cw * 4];
            let (ur, vr) = (&u[row * us..row * us + cw * 2], &v[row * vs..row * vs + cw * 2]);
            for (i, px) in dst.chunks_exact_mut(4).enumerate() {
                px[0..2].copy_from_slice(&up(ur[2 * i], ur[2 * i + 1]));
                px[2..4].copy_from_slice(&up(vr[2 * i], vr[2 * i + 1]));
            }
        }
        VideoFrame { id: VideoFrame::next_id(), width: w, height: h, layout, planes: vec![y, uv], strides: vec![wb, cw * 4], at, mix: None }
    }
}

/// The colour a decoded frame says it is in, with the usual guesses where
/// the file doesn't say.
pub(super) fn yuv_of(f: &ffmpeg::frame::Video) -> Yuv {
    use ffmpeg::chroma::Location;
    use ffmpeg::color::{Primaries, Range, Space, TransferCharacteristic as Trc};
    let jpeg = matches!(f.format(), Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P);
    let transfer = match f.color_transfer_characteristic() {
        Trc::SMPTE2084 => Transfer::Pq,
        Trc::ARIB_STD_B67 => Transfer::Hlg,
        _ => Transfer::Sdr,
    };
    let matrix = match f.color_space() {
        Space::BT709 => Matrix::Bt709,
        Space::BT2020NCL | Space::BT2020CL => Matrix::Bt2020,
        Space::BT470BG | Space::SMPTE170M => Matrix::Bt601,
        _ if transfer != Transfer::Sdr => Matrix::Bt2020,
        _ if f.height() >= 720 => Matrix::Bt709,
        _ => Matrix::Bt601,
    };
    let wide_gamut = match f.color_primaries() {
        Primaries::BT2020 => true,
        Primaries::Unspecified => transfer != Transfer::Sdr || matrix == Matrix::Bt2020,
        _ => false,
    };
    let chroma_left = match f.chroma_location() {
        Location::Center | Location::Top | Location::Bottom => false,
        Location::Unspecified => !jpeg,
        _ => true,
    };
    Yuv { full_range: matches!(f.color_range(), Range::JPEG) || jpeg, matrix, transfer, wide_gamut, chroma_left }
}

// ---- the worker ---------------------------------------------------------------------

struct Worker<E: FnMut(Output) -> bool> {
    emit: E,
    max_fps: f64,
    queue: Arc<FrameQueue>,
    hw: Option<HwDevice>,
    hw_tried: bool,
    /// Files whose hardware decode failed; they use software from then on.
    sw_only: std::collections::HashSet<PathBuf>,
    sources: HashMap<Key, Source>,
    /// The open ones, the one used longest ago first.
    order: Vec<Key>,
    conv: Converter,
    /// The PipeWire output for preview sound, opened on first use.
    audio_out: Option<Arc<super::preview_audio::AudioOut>>,
    audio_tried: bool,
}

/// Frames decoded ahead of the one on screen, to ride out slow frames.
const LOOKAHEAD: usize = 5;

/// Stops the sound when playback ends, however it ends.
struct SoundGuard {
    cancel: Arc<std::sync::atomic::AtomicBool>,
    out: Option<Arc<super::preview_audio::AudioOut>>,
}

impl Drop for SoundGuard {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(o) = &self.out {
            o.clear();
        }
    }
}

/// Decoding ahead for a transition starts this long before it...
const WARM_UP: f64 = 2.5;
/// ...a few frames at a time, between those on their way to the screen.
const WARM_STEP: u32 = 3;

/// One of the two clips of a transition, decoded in step with the other.
struct Reel {
    key: Key,
    /// The picture on screen, kept while the next is not due.
    shown: Option<Arc<VideoFrame>>,
    /// Decoded and due, but not converted yet.
    due: Option<ffmpeg::frame::Video>,
    /// The first frame that is not due yet.
    ahead: Option<(ffmpeg::frame::Video, f64)>,
}

/// At most this many files stay open.
const OPEN_FILES: usize = 2;

impl<E: FnMut(Output) -> bool> Worker<E> {
    fn new(max_height: u32, max_fps: f64, queue: Arc<FrameQueue>, emit: E) -> Self {
        super::init();
        Self {
            emit,
            max_fps,
            queue,
            hw: None,
            hw_tried: false,
            sw_only: Default::default(),
            sources: HashMap::new(),
            order: Vec::new(),
            conv: Converter::new(max_height.max(240)),
            audio_out: None,
            audio_tried: false,
        }
    }

    fn run(mut self, rx: Receiver<Request>) {
        let mut next: Option<Request> = None;
        loop {
            let req = match next.take() {
                Some(r) => r,
                None => match rx.recv() {
                    Ok(r) => r,
                    Err(_) => return,
                },
            };
            // Only the newest request matters.
            let req = latest(&rx, req);
            let res = match req {
                Request::Show { segments, at, token } => self.show(&segments, at, token, &rx, &mut next),
                Request::Play { segments, from, token, audio } => self.play(segments, from, token, audio, &rx, &mut next),
                Request::Stop => true,
                Request::Release => {
                    self.sources.clear();
                    self.order.clear();
                    self.audio_out = None;
                    self.audio_tried = false;
                    self.conv = Converter::new(self.conv.max_height);
                    true
                }
            };
            if !res {
                return;
            }
        }
    }

    fn source(&mut self, key: &Key) -> Result<&mut Source, EncodeError> {
        let path = &key.0;
        if !self.sources.contains_key(key) {
            if !self.hw_tried {
                self.hw_tried = true;
                self.hw = open_hw_device();
            }
            let hw = if self.sw_only.contains(path) { None } else { self.hw.as_ref() };
            let src = match Source::open(path, hw) {
                Ok(s) => s,
                Err(e) if hw.is_some() => {
                    tracing::info!("hardware decode unavailable for {} ({e}); using software", path.display());
                    self.sw_only.insert(path.to_path_buf());
                    Source::open(path, None)?
                }
                Err(e) => return Err(e),
            };
            self.sources.insert(key.clone(), src);
        }
        if self.order.last() != Some(key) {
            self.order.retain(|k| k != key);
            self.order.push(key.clone());
            while self.order.len() > OPEN_FILES {
                let old = self.order.remove(0);
                self.sources.remove(&old);
            }
        }
        Ok(self.sources.get_mut(key).expect("opened above"))
    }

    /// Close files no longer on the timeline.
    fn forget_unused(&mut self, segments: &[Segment]) {
        let used = |k: &Key| segments.iter().any(|s| s.path == k.0 && s.slot == k.1);
        self.sources.retain(|k, _| used(k));
        self.order.retain(used);
    }

    /// After a decode error on the GPU: use software for this file from now
    /// on. False when it already did.
    fn fall_back(&mut self, key: &Key, e: &EncodeError) -> bool {
        if !self.sources.get(key).is_some_and(|s| s.hw) {
            return false;
        }
        tracing::info!("hardware decode failed for {} ({e}); switching to software", key.0.display());
        self.sw_only.insert(key.0.clone());
        self.sources.retain(|k, _| k.0 != key.0);
        true
    }

    /// Decode and convert, retrying once in software if the GPU path fails.
    fn decode_at(&mut self, key: &Key, t: f64, at: f64, rx: &Receiver<Request>, next: &mut Option<Request>) -> Result<Option<VideoFrame>, EncodeError> {
        for attempt in 0..2 {
            let mut cancelled = || {
                if next.is_none()
                    && let Ok(r) = rx.try_recv() {
                        *next = Some(r);
                    }
                next.is_some()
            };
            let result = self.source(key)?.frame_at(t, &mut cancelled).and_then(|f| f.map(|f| self.conv.convert(&f, at)).transpose());
            match result {
                Err(e) if attempt == 0 && self.fall_back(key, &e) => {}
                other => return other,
            }
        }
        unreachable!("second attempt always returns")
    }

    fn show(&mut self, segments: &[Segment], at: f64, token: u64, rx: &Receiver<Request>, next: &mut Option<Request>) -> bool {
        self.forget_unused(segments);
        let found = match entering(segments, at) {
            Some(i) => {
                let e = segments[i].enter.expect("entering");
                let (a, b) = (&segments[i - 1], &segments[i]);
                self.decode_at(&a.key(), a.source_time(at), at, rx, next).and_then(|from| {
                    let Some(from) = from else { return Ok(None) };
                    let to = self.decode_at(&b.key(), b.source_time(at), at, rx, next)?;
                    Ok(to.map(|to| VideoFrame::mixed(Mix { from: Arc::new(from), to: Arc::new(to), kind: e.kind, progress: e.progress(at) as f32 }, e.size, at)))
                })
            }
            None => {
                let Some(seg) = segments.iter().find(|s| at >= s.start - 1e-9 && at < s.end()).or_else(|| segments.last().filter(|s| at >= s.end() - 1e-6)) else {
                    return (self.emit)(Output::Empty { token });
                };
                let t = (seg.in_s + (at - seg.start).max(0.0) * seg.speed).min(seg.out_s - 1e-3).max(seg.in_s);
                self.decode_at(&seg.key(), t, at, rx, next)
            }
        };
        match found {
            Ok(Some(f)) => (self.emit)(Output::Frame { token, frame: Arc::new(f) }),
            Ok(None) if next.is_some() => true,
            Ok(None) => (self.emit)(Output::Empty { token }),
            Err(e) => (self.emit)(Output::Error { token, message: e.to_string() }),
        }
    }

    // ---- transitions while playing ----

    /// Start a reel at source time `t`, seeking unless it is just ahead.
    fn reel(&mut self, seg: &Segment, t: f64) -> Result<Reel, EncodeError> {
        let key = seg.key();
        let src = self.source(&key)?;
        if !src.reaches(t) {
            src.seek(t)?;
        }
        Ok(Reel { key, shown: None, due: None, ahead: None })
    }

    /// Decode a reel up to the frame showing at source time `t`, at most
    /// `limit` frames now. True once it is there.
    fn wind(&mut self, reel: &mut Reel, t: f64, limit: u32) -> Result<bool, EncodeError> {
        let src = self.source(&reel.key)?;
        let by = t + src.frame_dur * 0.5;
        for _ in 0..limit {
            if reel.ahead.is_none() {
                reel.ahead = src.next()?;
            }
            match &reel.ahead {
                None => return Ok(true), // the file's end: hold its last frame
                Some((_, ft)) if *ft > by => {
                    // The very first frame may start a little late.
                    if reel.due.is_none() && reel.shown.is_none() {
                        reel.due = reel.ahead.take().map(|f| f.0);
                    }
                    return Ok(true);
                }
                Some(_) => reel.due = reel.ahead.take().map(|f| f.0),
            }
        }
        Ok(false)
    }

    /// The reel's picture at source time `t`.
    fn picture(&mut self, reel: &mut Reel, t: f64, at: f64) -> Result<Option<Arc<VideoFrame>>, EncodeError> {
        self.wind(reel, t, u32::MAX)?;
        if let Some(f) = reel.due.take() {
            reel.shown = Some(Arc::new(self.conv.convert(&f, at)?));
        }
        Ok(reel.shown.clone())
    }

    /// A reel at `t`, falling back to software decoding if the GPU fails.
    fn reel_ready(&mut self, seg: &Segment, t: f64) -> Result<Reel, EncodeError> {
        for attempt in 0..2 {
            let made = self.reel(seg, t).and_then(|mut r| self.wind(&mut r, t, u32::MAX).map(|_| r));
            match made {
                Err(e) if attempt == 0 && self.fall_back(&seg.key(), &e) => {}
                other => return other,
            }
        }
        unreachable!("second attempt always returns")
    }

    /// Real-time playback. Frames are decoded a few ahead into the shared
    /// [`FrameQueue`], each with the moment it is due, and the UI takes them
    /// as it draws. A frame that is slow to decode (a keyframe in 4K footage,
    /// say) is covered by the ones already queued; frames that would show
    /// late, or more often than the screen refreshes, are dropped before
    /// conversion. Sound, when asked for, is mixed on its own thread against
    /// the same clock.
    fn play(
        &mut self,
        segments: Arc<Vec<Segment>>,
        from: f64,
        token: u64,
        audio: Option<Arc<super::preview_audio::AudioPlan>>,
        rx: &Receiver<Request>,
        next: &mut Option<Request>,
    ) -> bool {
        self.forget_unused(&segments);
        self.queue.start(token);
        // Whatever ends playback, queued frames are not shown afterwards.
        struct ClearOnExit(Arc<FrameQueue>);
        impl Drop for ClearOnExit {
            fn drop(&mut self) {
                self.0.clear();
            }
        }
        let _clear = ClearOnExit(self.queue.clone());
        // The clock starts once the first frame is ready (opening and seeking
        // a file can take a while), plus a short pre-roll so the first sound
        // is out on time too.
        let mut clock: Option<Instant> = None;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut _sound = SoundGuard { cancel: cancel.clone(), out: None };
        let mut audio = audio;
        let due = |clock: Instant, at: f64| clock + Duration::from_secs_f64((at - from).max(0.0));
        let mut seg_i = segments.iter().position(|s| s.end() > from);
        let mut positioned = false;
        // A transition being played: the clip it leads into and both reels.
        let mut fading: Option<(usize, Reel, Reel)> = None;
        // The next one's incoming clip, on its way to its first frame.
        let mut warm: Option<(usize, Reel, bool)> = None;
        if let Some(i) = entering(&segments, from) {
            let (a, b) = (&segments[i - 1], &segments[i]);
            let reels = self.reel_ready(a, a.source_time(from)).and_then(|ra| Ok((i, ra, self.reel_ready(b, b.source_time(from))?)));
            match reels {
                Ok(r) => fading = Some(r),
                Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
            }
        }
        // The newest frame decoded of the clip being played: what a transition
        // holds when the clip has no more.
        let mut newest: Option<ffmpeg::frame::Video> = None;
        let mut last_queued = f64::NEG_INFINITY;
        let mut finished = seg_i.is_none();

        loop {
            if next.is_none()
                && let Ok(r) = rx.try_recv() {
                    *next = Some(r);
                }
            if next.is_some() {
                return true;
            }
            let now = Instant::now();
            // Keep about as many frames as the screen can show: converting
            // more is wasted work. The gap is three quarters of a refresh, so
            // a 125 fps clip on a 60 Hz screen keeps every other frame (a
            // full 1/60 s gap kept every third: 42 fps) and 60 fps keeps all.
            let min_gap = (display_interval() * 0.75).max(1.0 / self.max_fps.max(1.0));
            if self.queue.waiting(now) < LOOKAHEAD
                && let Some((i, ra, rb)) = &mut fading {
                    let i = *i;
                    let e = segments[i].enter.expect("a transition");
                    let (a, b) = (&segments[i - 1], &segments[i]);
                    // As often as the livelier clip has frames, or the screen.
                    let frame = |w: &Self, s: &Segment| w.sources.get(&s.key()).map_or(1.0 / 60.0, |x| x.frame_dur) / s.speed;
                    let step = frame(self, a).min(frame(self, b)).max(min_gap);
                    let mut at = if last_queued.is_finite() { (last_queued + step).max(e.start) } else { from.max(e.start) };
                    if let Some(c) = clock {
                        // Behind: go on from the present.
                        let behind = now.saturating_duration_since(due(c, at)).as_secs_f64();
                        if behind > 0.02 {
                            at += behind;
                        }
                    }
                    if at >= e.end {
                        // The next clip plays on alone.
                        let (_, _, rb) = fading.take().expect("fading");
                        let Some(src) = self.sources.get_mut(&rb.key) else { return (self.emit)(Output::Ended { token }) };
                        src.pending = rb.ahead.map(|f| f.0);
                        seg_i = Some(i);
                        positioned = true;
                        continue;
                    }
                    let pictures = self.picture(ra, a.source_time(at), at).and_then(|pa| Ok(pa.zip(self.picture(rb, b.source_time(at), at)?)));
                    match pictures {
                        Ok(Some((pa, pb))) => {
                            let c = *clock.get_or_insert_with(|| {
                                let c = Instant::now() + Duration::from_millis(60);
                                self.start_sound(audio.take(), &segments, from, c, &cancel, &mut _sound);
                                c
                            });
                            last_queued = at;
                            self.queue.push(due(c, at), VideoFrame::mixed(Mix { from: pa, to: pb, kind: e.kind, progress: e.progress(at) as f32 }, e.size, at));
                        }
                        // A clip without a single frame: skip the transition.
                        Ok(None) => {
                            fading = None;
                            seg_i = Some(i);
                            positioned = false;
                            last_queued = last_queued.max(e.end);
                        }
                        // The GPU can't hand its frames over: decode both on
                        // the CPU from here.
                        Err(err) if self.fall_back(&a.key(), &err) | self.fall_back(&b.key(), &err) => {
                            match self.reel_ready(a, a.source_time(at)).and_then(|ra| Ok((i, ra, self.reel_ready(b, b.source_time(at))?))) {
                                Ok(r) => fading = Some(r),
                                Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                            }
                        }
                        Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                    }
                    continue;
                }
            if fading.is_none() && !finished && self.queue.waiting(now) < LOOKAHEAD {
                let Some(i) = seg_i else {
                    finished = true;
                    continue;
                };
                let seg = segments[i].clone();
                if !positioned {
                    positioned = true;
                    newest = None;
                    let begin = from.max(seg.start);
                    let src_from = seg.in_s + (begin - seg.start) * seg.speed;
                    match self.decode_at(&seg.key(), src_from, begin, rx, next) {
                        Ok(Some(f)) => {
                            let c = *clock.get_or_insert_with(|| {
                                let c = Instant::now() + Duration::from_millis(60);
                                self.start_sound(audio.take(), &segments, from, c, &cancel, &mut _sound);
                                c
                            });
                            last_queued = f.at;
                            self.queue.push(due(c, f.at), f);
                        }
                        Ok(None) if next.is_some() => return true,
                        Ok(None) => {}
                        Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                    }
                    continue;
                }
                let decoded = match self.sources.get_mut(&seg.key()).map(|s| s.next()) {
                    Some(Ok(Some(v))) => Some(v),
                    Some(Ok(None)) | None => None,
                    Some(Err(e)) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                };
                // Up to its end, or to the next clip's transition.
                let turn = segments.get(i + 1).and_then(|n| n.enter).map(|e| e.start);
                let timeline = |src_t: f64| seg.start + (src_t - seg.in_s) / seg.speed;
                if let Some(turn) = turn
                    && decoded.as_ref().is_none_or(|(_, t)| timeline(*t) >= turn) {
                        let b = &segments[i + 1];
                        // Where this clip has come to, so it needn't seek.
                        let ra = match (newest.take(), decoded) {
                            (None, None) => self.reel_ready(&seg, seg.source_time(turn)),
                            (due, ahead) => Ok(Reel { key: seg.key(), shown: None, due, ahead }),
                        };
                        // (One whose warm-up failed has no picture: start over.)
                        let ready = match warm.take().filter(|w| w.0 == i + 1 && w.1.due.is_some()) {
                            Some((_, mut r, _)) => self.wind(&mut r, b.source_time(turn), u32::MAX).map(|_| r).or_else(|_| self.reel_ready(b, b.source_time(turn))),
                            None => self.reel_ready(b, b.source_time(turn)),
                        };
                        match ra.and_then(|ra| Ok((ra, ready?))) {
                            Ok((ra, rb)) => fading = Some((i + 1, ra, rb)),
                            Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                        }
                        continue;
                    }
                let Some((raw, src_t)) = decoded.filter(|(_, t)| *t < seg.out_s) else {
                    // This clip is done; the next starts at its in point.
                    seg_i = (i + 1 < segments.len()).then_some(i + 1);
                    positioned = false;
                    finished = seg_i.is_none();
                    continue;
                };
                let at = timeline(src_t);
                if at - last_queued < min_gap - 1e-4 {
                    newest = Some(raw);
                    continue; // faster than the screen can show
                }
                let Some(c) = clock else { continue };
                if Instant::now() > due(c, at) + Duration::from_millis(20) {
                    newest = Some(raw);
                    continue; // would be late: skip it without converting
                }
                match self.conv.convert(&raw, at) {
                    Ok(f) => {
                        newest = Some(raw);
                        last_queued = at;
                        self.queue.push(due(c, at), f);
                    }
                    Err(e) => return (self.emit)(Output::Error { token, message: e.to_string() }),
                }
                continue;
            }
            // Time to spare: get the next transition's incoming clip ready.
            if let (None, Some(i), Some(c)) = (&fading, seg_i, clock)
                && let Some(b) = segments.get(i + 1)
                && let Some(e) = b.enter
                && now + Duration::from_secs_f64(WARM_UP) > due(c, e.start) {
                    let t = b.source_time(e.start);
                    let mut w = match warm.take().filter(|w| w.0 == i + 1) {
                        Some(w) => w,
                        None => match self.reel(b, t) {
                            Ok(r) => (i + 1, r, false),
                            Err(_) => (i + 1, Reel { key: b.key(), shown: None, due: None, ahead: None }, true),
                        },
                    };
                    if !w.2 {
                        // (An error shows up again, and is handled, at the cut.)
                        w.2 = self.wind(&mut w.1, t, WARM_STEP).unwrap_or_else(|_| {
                            w.1.due = None;
                            true
                        });
                        // The clip on screen stays the most recently used.
                        let _ = self.source(&segments[i].key());
                        warm = Some(w);
                        if self.queue.waiting(Instant::now()) < LOOKAHEAD {
                            continue;
                        }
                    } else {
                        warm = Some(w);
                    }
                }
            // Everything decoded: done once the last frame has had its turn.
            if finished && self.queue.last_due().is_none_or(|d| now > d + Duration::from_secs_f64(display_interval() * 2.0)) {
                break;
            }
            // Queue full (or done and draining): wait a little, noticing new
            // requests at once.
            match rx.recv_timeout(Duration::from_millis(3)) {
                Ok(r) => *next = Some(r),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        }
        (self.emit)(Output::Ended { token })
    }
}

impl<E: FnMut(Output) -> bool> Worker<E> {
    fn start_sound(&mut self, plan: Option<Arc<super::preview_audio::AudioPlan>>, segments: &Arc<Vec<Segment>>, from: f64, start: Instant, cancel: &Arc<std::sync::atomic::AtomicBool>, guard: &mut SoundGuard) {
        let Some(plan) = plan else { return };
        if !self.audio_tried {
            self.audio_tried = true;
            self.audio_out = super::preview_audio::AudioOut::open().map(Arc::new);
        }
        if let Some(out) = self.audio_out.clone() {
            out.clear();
            super::preview_audio::run(plan, segments.clone(), from, start, out.clone(), cancel.clone());
            guard.out = Some(out);
        }
    }
}

/// Skip to the newest request: older ones are already out of date.
fn latest(rx: &Receiver<Request>, mut req: Request) -> Request {
    while let Ok(r) = rx.try_recv() {
        req = r;
    }
    req
}
