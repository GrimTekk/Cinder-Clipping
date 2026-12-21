//! Small RGBA stills and audio outlines for the Library and the Editor.
//!
//! Each still comes from the keyframe at or before its position, so making a
//! strip of a long recording only decodes one frame per still.

use super::ffmpeg;
use super::video_enc::EncodeError;
use std::path::Path;

/// One decoded still, tightly packed RGBA.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Where in the file this still is, in seconds.
    pub at: f64,
}

/// `count` stills spread evenly over the file, each `height` pixels tall.
pub fn filmstrip(path: &Path, count: usize, height: u32) -> Result<Vec<Thumb>, EncodeError> {
    let duration = super::mux::duration_secs(path)?;
    let times: Vec<f64> = (0..count).map(|i| if count <= 1 { 0.0 } else { duration * i as f64 / count as f64 }).collect();
    stills(path, &times, height, false)
}

/// Stills at the given source times, each `height` pixels tall. Fast mode
/// takes the keyframe at or before each time; exact mode decodes forward to
/// the frame showing at that time.
pub fn stills(path: &Path, times: &[f64], height: u32, exact: bool) -> Result<Vec<Thumb>, EncodeError> {
    super::init();
    let mut ictx = ffmpeg::format::input(path)?;
    let stream = ictx.streams().best(ffmpeg::media::Type::Video).ok_or_else(|| EncodeError::Other("file has no video".into()))?;
    let index = stream.index();
    let tb = stream.time_base();
    let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?.decoder().video()?;

    let (sw, sh) = (decoder.width().max(1), decoder.height().max(1));
    let height = height.max(2) & !1;
    let width = ((sw as u64 * height as u64 / sh as u64) as u32).max(2) & !1;
    let mut scaler: Option<ffmpeg::software::scaling::Context> = None;

    let mut out = Vec::with_capacity(times.len());
    for &at in times {
        let ts = (at.max(0.0) * 1e6) as i64;
        if ictx.seek(ts, ..ts + 1).is_err() {
            break;
        }
        decoder.flush();
        let mut frame = ffmpeg::frame::Video::empty();
        let mut got = false;
        'packets: for (s, packet) in ictx.packets() {
            if s.index() != index {
                continue;
            }
            if decoder.send_packet(&packet).is_err() {
                continue;
            }
            while decoder.receive_frame(&mut frame).is_ok() {
                got = true;
                let t = frame.pts().map(|p| p as f64 * f64::from(tb)).unwrap_or(at);
                // Within half a frame at 60 fps counts as there.
                if !exact || t + 0.008 >= at {
                    break 'packets;
                }
            }
        }
        if !got {
            // Decoders with delay hand the frame over only once drained.
            let _ = decoder.send_eof();
            got = decoder.receive_frame(&mut frame).is_ok();
        }
        if !got {
            continue;
        }
        let sc = match &mut scaler {
            Some(s) => s,
            None => scaler.insert(ffmpeg::software::scaling::Context::get(
                frame.format(),
                frame.width(),
                frame.height(),
                ffmpeg::format::Pixel::RGBA,
                width,
                height,
                ffmpeg::software::scaling::Flags::BILINEAR,
            )?),
        };
        let real_at = frame.pts().map(|p| p as f64 * f64::from(tb)).unwrap_or(at);
        out.push(Thumb { width, height, rgba: to_rgba(sc, &frame, width, height)?, at: real_at.max(0.0) });
    }
    Ok(out)
}

/// The frame showing at `at` seconds, `height` pixels tall.
pub fn frame_at(path: &Path, at: f64, height: u32) -> Result<Thumb, EncodeError> {
    stills(path, &[at], height, true)?.into_iter().next().ok_or_else(|| EncodeError::Other("no frame there".into()))
}

pub(crate) fn to_rgba(sc: &mut ffmpeg::software::scaling::Context, frame: &ffmpeg::frame::Video, width: u32, height: u32) -> Result<Vec<u8>, EncodeError> {
    let mut rgb = ffmpeg::frame::Video::empty();
    sc.run(frame, &mut rgb)?;
    let stride = rgb.stride(0);
    let data = rgb.data(0);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height as usize {
        rgba.extend_from_slice(&data[y * stride..y * stride + width as usize * 4]);
    }
    Ok(rgba)
}

/// Loudness outline of one audio stream: the peak of each `1 / per_second`
/// slice, 0.0 to 1.0. `track` counts audio streams only, from 0.
pub fn waveform(path: &Path, track: usize, per_second: u32) -> Result<Vec<f32>, EncodeError> {
    use ffmpeg::format::Sample;
    super::init();
    let mut ictx = ffmpeg::format::input(path)?;
    let duration = (ictx.duration().max(0) as f64) / 1e6;
    let stream = ictx
        .streams()
        .filter(|s| s.parameters().medium() == ffmpeg::media::Type::Audio)
        .nth(track)
        .ok_or_else(|| EncodeError::Other(format!("no audio track {}", track + 1)))?;
    let index = stream.index();
    let tb = stream.time_base();
    let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?.decoder().audio()?;
    let per_second = per_second.max(1) as f64;
    let mut peaks = vec![0f32; ((duration * per_second).ceil() as usize).clamp(1, 200_000)];
    let mut frame = ffmpeg::frame::Audio::empty();

    let take = |frame: &ffmpeg::frame::Audio, peaks: &mut Vec<f32>| {
        let rate = frame.rate().max(1) as f64;
        let n = frame.samples();
        if n == 0 {
            return;
        }
        let start = frame.pts().map(|p| p as f64 * f64::from(tb)).unwrap_or(0.0).max(0.0);
        let data = frame.data(0);
        let value = |i: usize| -> f32 {
            match frame.format() {
                Sample::F32(_) => data.get(i * 4..i * 4 + 4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]).abs()).unwrap_or(0.0),
                Sample::I16(_) => data.get(i * 2..i * 2 + 2).map(|b| (i16::from_ne_bytes([b[0], b[1]]) as f32 / 32768.0).abs()).unwrap_or(0.0),
                Sample::I32(_) => data.get(i * 4..i * 4 + 4).map(|b| (i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0).abs()).unwrap_or(0.0),
                Sample::F64(_) => data.get(i * 8..i * 8 + 8).map(|b| f64::from_ne_bytes(b.try_into().unwrap()).abs() as f32).unwrap_or(0.0),
                _ => 0.0,
            }
        };
        // Packed formats interleave channels; reading the first `n` values
        // then covers the start of the frame, which is plenty for an outline.
        let step = (n / 64).max(1);
        for i in (0..n).step_by(step) {
            let t = start + i as f64 / rate;
            let b = (t * per_second) as usize;
            if let Some(p) = peaks.get_mut(b) {
                *p = p.max(value(i).min(1.0));
            }
        }
    };

    for (s, packet) in ictx.packets() {
        if s.index() != index || decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut frame).is_ok() {
            take(&frame, &mut peaks);
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut frame).is_ok() {
        take(&frame, &mut peaks);
    }
    Ok(peaks)
}

/// One still from a quarter of the way in, where game footage is usually
/// past any loading screen.
pub fn poster(path: &Path, height: u32) -> Result<Thumb, EncodeError> {
    let strip = filmstrip(path, 4, height)?;
    strip.into_iter().nth(1).or_else(|| filmstrip(path, 1, height).ok()?.into_iter().next()).ok_or_else(|| EncodeError::Other("no frames".into()))
}

/// What the Library shows about a video file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// The video codec's FFmpeg name ("h264", "hevc", "av1").
    pub video_codec: String,
    pub audio_tracks: u32,
    /// Each audio stream's title (empty when it has none).
    pub audio_titles: Vec<String>,
}

pub fn info(path: &Path) -> Result<MediaInfo, EncodeError> {
    super::init();
    let ictx = ffmpeg::format::input(path)?;
    let mut out = MediaInfo { duration: (ictx.duration().max(0) as f64) / 1e6, ..Default::default() };
    for s in ictx.streams() {
        match s.parameters().medium() {
            ffmpeg::media::Type::Video if out.width == 0 => {
                if let Ok(dec) = ffmpeg::codec::context::Context::from_parameters(s.parameters()).and_then(|c| c.decoder().video()) {
                    out.width = dec.width();
                    out.height = dec.height();
                }
                out.video_codec = s.parameters().id().name().to_string();
                let r = s.avg_frame_rate();
                if r.denominator() != 0 {
                    out.fps = f64::from(r);
                }
            }
            ffmpeg::media::Type::Audio => {
                out.audio_tracks += 1;
                let meta = s.metadata();
                // MP4 keeps the name as the handler; ignore generic ones.
                let title = meta.get("title").or_else(|| meta.get("handler_name").filter(|h| !h.ends_with("Handler"))).unwrap_or("");
                out.audio_titles.push(title.trim().to_string());
            }
            _ => {}
        }
    }
    Ok(out)
}
