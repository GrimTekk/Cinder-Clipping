//! Real-time, silent preview playback of an Editor timeline.
//!
//! One thread decodes the clips in order from the playhead, paces frames to
//! the wall clock at each clip's speed and hands small RGBA frames to the UI.
//! Frames that would arrive late are dropped rather than slowing playback.

use super::ffmpeg;
use super::thumbs::{to_rgba, Thumb};
use super::video_enc::EncodeError;
use cinder_core::timeline::Timeline;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
}

pub fn segments(tl: &Timeline) -> Vec<Segment> {
    let mut start = 0.0;
    tl.clips
        .iter()
        .map(|c| {
            let s = Segment { path: c.source.clone(), in_s: c.in_s, out_s: c.out_s, speed: c.speed, start };
            start += c.duration();
            s
        })
        .collect()
}

/// Play from timeline time `from` until the end, `stop` is set, or `show`
/// returns false. `show` gets each frame with its timeline time in `at`.
pub fn play(segments: &[Segment], from: f64, height: u32, max_fps: f64, stop: &AtomicBool, mut show: impl FnMut(Thumb) -> bool) -> Result<(), EncodeError> {
    super::init();
    let clock = Instant::now();
    let min_gap = 1.0 / max_fps.max(1.0);
    let mut last_shown = f64::NEG_INFINITY;
    let mut last_wall = clock;

    for seg in segments {
        let len = (seg.out_s - seg.in_s) / seg.speed;
        if seg.start + len <= from {
            continue;
        }
        let src_from = seg.in_s + (from - seg.start).max(0.0) * seg.speed;
        let mut ictx = ffmpeg::format::input(&seg.path)?;
        let stream = ictx.streams().best(ffmpeg::media::Type::Video).ok_or_else(|| EncodeError::Other("file has no video".into()))?;
        let index = stream.index();
        let tb = f64::from(stream.time_base());
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?.decoder().video()?;
        let (sw, sh) = (decoder.width().max(1), decoder.height().max(1));
        let h = height.max(2) & !1;
        let w = ((sw as u64 * h as u64 / sh as u64) as u32).max(2) & !1;
        let ts = (src_from * 1e6) as i64;
        ictx.seek(ts, ..ts + 1)?;
        let mut scaler: Option<ffmpeg::software::scaling::Context> = None;
        let mut frame = ffmpeg::frame::Video::empty();

        for (s, packet) in ictx.packets() {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if s.index() != index || decoder.send_packet(&packet).is_err() {
                continue;
            }
            while decoder.receive_frame(&mut frame).is_ok() {
                let src_t = frame.pts().map(|p| p as f64 * tb).unwrap_or(src_from);
                if src_t + 1e-3 < src_from {
                    continue;
                }
                if src_t >= seg.out_s {
                    break;
                }
                let at = seg.start + (src_t - seg.in_s) / seg.speed;
                if at - last_shown < min_gap - 1e-4 {
                    continue;
                }
                let due = clock + Duration::from_secs_f64((at - from).max(0.0));
                let now = Instant::now();
                // Behind by more than a few frames: drop, unless the picture
                // has been frozen for a while.
                if now > due + Duration::from_millis(60) && now.duration_since(last_wall) < Duration::from_millis(250) {
                    continue;
                }
                if due > now {
                    std::thread::sleep(due - now);
                }
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let sc = match &mut scaler {
                    Some(s) => s,
                    None => scaler.insert(ffmpeg::software::scaling::Context::get(
                        frame.format(),
                        frame.width(),
                        frame.height(),
                        ffmpeg::format::Pixel::RGBA,
                        w,
                        h,
                        ffmpeg::software::scaling::Flags::FAST_BILINEAR,
                    )?),
                };
                let rgba = to_rgba(sc, &frame, w, h)?;
                last_shown = at;
                last_wall = Instant::now();
                if !show(Thumb { width: w, height: h, rgba, at }) {
                    return Ok(());
                }
            }
            if frame.pts().map(|p| p as f64 * tb >= seg.out_s).unwrap_or(false) {
                break;
            }
        }
    }
    Ok(())
}
