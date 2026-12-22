//! Muxing encoded packets into MKV or MP4 by stream copy.
//!
//! Files are written under a `.part` name (which the Library ignores) and
//! renamed into place once complete, so a crash never leaves a broken file
//! that looks finished. Recordings are also written to survive one: see
//! [`Muxer::create_recording`] and `crate::recovery`.

use super::{ffmpeg, StreamInfo, StreamKind, TIME_BASE_US};
use ffmpeg::Rescale;
use super::video_enc::EncodeError;
use crate::ring::Packet;
use cinder_core::config::Container;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Where a file is written until it is complete: `clip.mkv.part`.
pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Files still being written or finished off the engine thread (clips,
/// MP4 recordings being finalised), so quitting can wait for them.
static IN_FLIGHT: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Held while a file is being written; quitting waits for all of them.
pub struct InFlight(());

impl InFlight {
    pub fn start() -> Self {
        *IN_FLIGHT.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        InFlight(())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut n = IN_FLIGHT.0.lock().unwrap_or_else(|e| e.into_inner());
        *n = n.saturating_sub(1);
        IN_FLIGHT.1.notify_all();
    }
}

/// Wait until no file is being written, or `timeout` passes. True if done.
pub fn wait_for_writes(timeout: Duration) -> bool {
    let n = IN_FLIGHT.0.lock().unwrap_or_else(|e| e.into_inner());
    let (n, _) = IN_FLIGHT.1.wait_timeout_while(n, timeout, |n| *n > 0).unwrap_or_else(|e| e.into_inner());
    *n == 0
}

/// Pushes a recording's data to the disk every couple of seconds, so a power
/// cut or kernel crash loses only the last moments (the system would
/// otherwise hold up to half a minute in memory).
struct Syncer {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

const SYNC_EVERY: Duration = Duration::from_secs(2);

/// How often a recording's buffered data is handed to the system: what a
/// crash of Cinder itself can lose (a crash of the whole computer can lose
/// up to `SYNC_EVERY` more).
const FLUSH_EVERY: Duration = Duration::from_millis(500);

impl Syncer {
    fn start(path: &Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("cinder-sync".into())
            .spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    std::thread::park_timeout(SYNC_EVERY);
                    let _ = file.sync_data();
                }
            })
            .ok()?;
        Some(Self { stop, thread: Some(thread) })
    }
}

impl Drop for Syncer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

pub struct Muxer {
    out: ffmpeg::format::context::Output,
    time_bases: Vec<ffmpeg::Rational>,
    /// Engine stream id -> index in the file.
    index_of: [Option<usize>; 8],
    /// Subtracted from every timestamp so files start at zero.
    base_us: Option<i64>,
    /// Added after a pause so the recording has no gap.
    pub offset_us: i64,
    /// Added to audio timestamps only: the audio sync offset. Positive
    /// delays the sound against the picture.
    pub audio_offset_us: i64,
    kinds: Vec<StreamKind>,
    has_video: bool,
    last_dts: Vec<Option<i64>>,
    /// A recording: buffered data goes to the file every half second and to
    /// the disk every two (see [`Muxer::create_recording`]).
    durable: Option<(Instant, Syncer)>,
    path: PathBuf,
}

unsafe impl Send for Muxer {}

pub fn format_name(c: Container) -> &'static str {
    match c {
        Container::Mkv => "matroska",
        Container::Mp4 => "mp4",
    }
}

impl Muxer {
    pub fn create(path: &Path, container: Container, streams: &[(u8, StreamInfo)]) -> Result<Self, EncodeError> {
        Self::open(path, container, streams, false)
    }

    /// A recording that survives a crash: Matroska, or fragmented MP4, both
    /// readable without the index written at the end. What the muxer holds
    /// is written out every half second (closing the cluster or fragment)
    /// and synced to the disk every two.
    pub fn create_recording(path: &Path, container: Container, streams: &[(u8, StreamInfo)]) -> Result<Self, EncodeError> {
        let mut m = Self::open(path, container, streams, true)?;
        m.durable = Syncer::start(path).map(|s| (Instant::now(), s));
        Ok(m)
    }

    fn open(path: &Path, container: Container, streams: &[(u8, StreamInfo)], durable: bool) -> Result<Self, EncodeError> {
        super::init();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| EncodeError::Other(format!("{}: {e}", dir.display())))?;
        }
        let mut out = ffmpeg::format::output_as(path, format_name(container))?;
        let mut index_of = [None; 8];
        for (i, (id, s)) in streams.iter().enumerate() {
            if let Some(slot) = index_of.get_mut(*id as usize) {
                *slot = Some(i);
            }
            let mut st = out.add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))?;
            st.set_parameters(s.params.clone());
            unsafe {
                (*(*st.as_mut_ptr()).codecpar).codec_tag = 0;
            }
            let mut meta = ffmpeg::Dictionary::new();
            meta.set("title", &s.title);
            if i == 0 {
                meta.set("handler_name", &s.title);
            }
            st.set_metadata(meta);
        }
        let mut meta = ffmpeg::Dictionary::new();
        meta.set("encoder", cinder_core::brand::APP_DISPLAY_NAME);
        out.set_metadata(meta);
        let mut opts = ffmpeg::Dictionary::new();
        match (container, durable) {
            // Moov at the front so the file plays while streaming / in browsers.
            (Container::Mp4, false) => opts.set("movflags", "+faststart"),
            // Readable without the index written at the end.
            (Container::Mp4, true) => opts.set("movflags", "+frag_keyframe+empty_moov+default_base_moof"),
            (Container::Mkv, true) => opts.set("cluster_time_limit", "500"),
            (Container::Mkv, false) => {}
        }
        out.write_header_with(opts)?;
        let time_bases = out.streams().map(|s| s.time_base()).collect();
        let kinds: Vec<StreamKind> = streams.iter().map(|(_, s)| s.kind).collect();
        let has_video = kinds.contains(&StreamKind::Video);
        Ok(Self { out, time_bases, index_of, base_us: None, offset_us: 0, audio_offset_us: 0, kinds, has_video, last_dts: vec![None; streams.len()], durable: None, path: path.to_path_buf() })
    }

    /// Set the audio sync offset (before the first write).
    pub fn with_audio_offset(mut self, us: i64) -> Self {
        self.audio_offset_us = us;
        self
    }

    pub fn write(&mut self, p: &Packet) -> Result<(), EncodeError> {
        let Some(Some(idx)) = self.index_of.get(p.stream as usize).copied() else { return Ok(()) };
        let tb = self.time_bases[idx];
        let audio = self.kinds[idx] == StreamKind::Audio;
        let shift = if audio { self.audio_offset_us } else { 0 };
        // The file starts with the picture: audio waits for the first video
        // packet, and sound moved before the start by the sync offset is cut.
        if audio && self.has_video && self.base_us.is_none() {
            return Ok(());
        }
        let base = *self.base_us.get_or_insert(p.dts_us.min(p.pts_us));
        if audio && p.pts_us + shift < base {
            return Ok(());
        }
        let pts = p.pts_us + shift - base + self.offset_us;
        let mut dts = p.dts_us + shift - base + self.offset_us;
        // Muxers reject non-increasing DTS; nudge forward if a source jittered.
        if let Some(prev) = self.last_dts[idx] {
            let prev_us = prev;
            if dts <= prev_us {
                dts = prev_us + 1;
            }
        }
        self.last_dts[idx] = Some(dts);
        let mut pkt = ffmpeg::Packet::copy(&p.data);
        pkt.set_stream(idx);
        pkt.set_pts(Some(pts.max(dts)));
        pkt.set_dts(Some(dts));
        if p.keyframe {
            pkt.set_flags(ffmpeg::codec::packet::Flags::KEY);
        }
        pkt.rescale_ts(TIME_BASE_US, tb);
        pkt.write_interleaved(&mut self.out)?;
        if let Some((last, _)) = self.durable.as_mut()
            && last.elapsed() >= FLUSH_EVERY
        {
            *last = Instant::now();
            unsafe {
                // Ask the muxer for what it holds (Matroska keeps the open
                // cluster in memory; fragmented MP4 the open fragment), then
                // hand the bytes to the system.
                let ctx = self.out.as_mut_ptr();
                ffmpeg::ffi::av_write_frame(ctx, std::ptr::null_mut());
                let pb = (*ctx).pb;
                if !pb.is_null() {
                    ffmpeg::ffi::avio_flush(pb);
                }
            }
        }
        Ok(())
    }

    /// True once the first packet has been written.
    /// The engine time (µs) the file's time zero stands for.
    pub fn base_us(&self) -> Option<i64> {
        self.base_us
    }

    pub fn started(&self) -> bool {
        self.base_us.is_some()
    }

    pub fn finish(mut self) -> Result<(), EncodeError> {
        self.out.write_trailer()?;
        // On the disk before it is renamed into place.
        self.durable = None;
        if let Ok(f) = std::fs::File::open(&self.path) {
            let _ = f.sync_all();
        }
        Ok(())
    }
}

/// Write a whole clip in one go, with the audio moved by `audio_offset_us`.
/// It appears at `path` only once complete.
pub fn write_clip(path: &Path, container: Container, streams: &[(u8, StreamInfo)], packets: &[Packet], audio_offset_us: i64) -> Result<(), EncodeError> {
    let part = part_path(path);
    let res = write_clip_to(&part, container, streams, packets, audio_offset_us).and_then(|()| std::fs::rename(&part, path).map_err(|e| EncodeError::Other(format!("{}: {e}", path.display()))));
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    res
}

fn write_clip_to(path: &Path, container: Container, streams: &[(u8, StreamInfo)], packets: &[Packet], audio_offset_us: i64) -> Result<(), EncodeError> {
    let mut m = Muxer::create(path, container, streams)?.with_audio_offset(audio_offset_us);
    // Audio packets that (after the offset) precede the first video keyframe
    // would start the file with sound over a black frame; skip them.
    let start = packets.iter().find(|p| p.stream == 0 && p.keyframe).map(|p| p.pts_us).unwrap_or(i64::MIN);
    let mut video_started = false;
    for p in packets {
        if p.stream == 0 {
            video_started |= p.keyframe;
            if !video_started {
                continue;
            }
        } else if p.pts_us + audio_offset_us < start {
            continue;
        }
        m.write(p)?;
    }
    m.finish()
}

/// Converter targets that need no re-encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertTarget {
    /// MP4 with every track kept.
    Mp4,
    /// MP4 with only the video and the first (mixed) audio track: plays and
    /// uploads everywhere.
    Mp4Share,
    /// QuickTime, for editors that prefer it.
    Mov,
}

impl ConvertTarget {
    pub fn extension(self) -> &'static str {
        match self {
            ConvertTarget::Mp4 | ConvertTarget::Mp4Share => "mp4",
            ConvertTarget::Mov => "mov",
        }
    }

    fn format(self) -> &'static str {
        match self {
            ConvertTarget::Mp4 | ConvertTarget::Mp4Share => "mp4",
            ConvertTarget::Mov => "mov",
        }
    }
}

/// Remux any file to another container with streams copied (the converter).
pub fn remux(input: &Path, output: &Path, container: Container) -> Result<(), EncodeError> {
    let target = match container {
        Container::Mp4 => ConvertTarget::Mp4,
        Container::Mkv => return copy_range(input, output, "matroska", false, None),
    };
    convert(input, output, target)
}

pub fn convert(input: &Path, output: &Path, target: ConvertTarget) -> Result<(), EncodeError> {
    copy_range(input, output, target.format(), target == ConvertTarget::Mp4Share, None)
}

/// [`convert`], telling `progress` how far it is (0..1) and stopping, with
/// nothing left behind, once `cancel` is set.
pub fn convert_watched(input: &Path, output: &Path, target: ConvertTarget, cancel: &AtomicBool, progress: &mut dyn FnMut(f32)) -> Result<(), EncodeError> {
    if input.canonicalize().is_ok_and(|a| output.canonicalize().is_ok_and(|b| a == b)) {
        return Err(EncodeError::Other("That is the clip itself. Choose another name.".into()));
    }
    copy_watched(input, output, target.format(), target == ConvertTarget::Mp4Share, None, Some((cancel, progress)))
}

/// What a copy was stopped with.
pub const CANCELLED: &str = "Cancelled";

type Watch<'a> = Option<(&'a AtomicBool, &'a mut dyn FnMut(f32))>;

/// Cut `[start, end)` seconds out of `input` without re-encoding. The start
/// snaps back to the keyframe at or before `start` (Cinder records with a 1 s
/// keyframe interval, so this is within a second).
pub fn trim(input: &Path, output: &Path, start: f64, end: f64) -> Result<(), EncodeError> {
    let fmt = match output.extension().and_then(|e| e.to_str()).unwrap_or("mkv") {
        "mp4" => "mp4",
        "mov" => "mov",
        _ => "matroska",
    };
    copy_range(input, output, fmt, false, Some((start, end)))
}

/// Stream-copy into `output`, which appears only once complete. The copy
/// is written as `output.cinder-copy.part`: never `output.part`, which may be the
/// very file being read (recovering a recording copies `x.mkv.part` to
/// `x.mkv`).
fn copy_range(input: &Path, output: &Path, format: &str, first_audio_only: bool, range: Option<(f64, f64)>) -> Result<(), EncodeError> {
    copy_watched(input, output, format, first_audio_only, range, None)
}

fn copy_watched(input: &Path, output: &Path, format: &str, first_audio_only: bool, range: Option<(f64, f64)>, watch: Watch<'_>) -> Result<(), EncodeError> {
    let mut part = output.as_os_str().to_owned();
    part.push(".cinder-copy.part");
    let part = PathBuf::from(part);
    if part == input {
        return Err(EncodeError::Other(format!("{} can't be copied onto itself", input.display())));
    }
    let res = copy_range_to(input, &part, format, first_audio_only, range, watch).and_then(|()| std::fs::rename(&part, output).map_err(|e| EncodeError::Other(format!("{}: {e}", output.display()))));
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    res
}

fn copy_range_to(input: &Path, output: &Path, format: &str, first_audio_only: bool, range: Option<(f64, f64)>, mut watch: Watch<'_>) -> Result<(), EncodeError> {
    super::init();
    let mut ictx = ffmpeg::format::input(input)?;
    let mut octx = ffmpeg::format::output_as(output, format)?;
    let mut map = vec![None; ictx.nb_streams() as usize];
    let mut n = 0;
    let mut audio_seen = false;
    let mut video_index = None;
    for (i, ist) in ictx.streams().enumerate() {
        let kind = ist.parameters().medium();
        match kind {
            ffmpeg::media::Type::Video => video_index = video_index.or(Some(i)),
            ffmpeg::media::Type::Audio if first_audio_only && audio_seen => continue,
            ffmpeg::media::Type::Audio => audio_seen = true,
            _ => continue,
        }
        let mut ost = octx.add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))?;
        ost.set_parameters(ist.parameters());
        ost.set_metadata(ist.metadata().to_owned());
        unsafe {
            (*(*ost.as_mut_ptr()).codecpar).codec_tag = 0;
        }
        map[i] = Some(n);
        n += 1;
    }
    let mut opts = ffmpeg::Dictionary::new();
    if format == "mp4" || format == "mov" {
        opts.set("movflags", "+faststart");
    }
    octx.write_header_with(opts)?;

    let (start_us, end_us) = match range {
        Some((s, e)) => ((s.max(0.0) * 1e6) as i64, (e * 1e6) as i64),
        None => (0, i64::MAX),
    };
    if start_us > 0 {
        // Seek to the keyframe at or before the start.
        ictx.seek(start_us, ..start_us)?;
    }
    // Offset so the output starts at zero: the first video keyframe we keep.
    let mut base: Option<i64> = None;
    let mut started = video_index.is_none();
    let length_us = ictx.duration();
    for (stream, mut packet) in ictx.packets() {
        if let Some((cancel, progress)) = watch.as_mut() {
            if cancel.load(Ordering::Relaxed) {
                return Err(EncodeError::Other(CANCELLED.into()));
            }
            if let Some(t) = packet.pts().or(packet.dts()).filter(|_| length_us > 0) {
                progress((t.rescale(stream.time_base(), TIME_BASE_US) as f64 / length_us as f64).clamp(0.0, 1.0) as f32);
            }
        }
        let Some(o) = map[stream.index()] else { continue };
        let itb = stream.time_base();
        let to_us = |t: i64| t.rescale(itb, TIME_BASE_US);
        let pts_us = packet.pts().or(packet.dts()).map(to_us).unwrap_or(0);
        if Some(stream.index()) == video_index {
            if !started {
                if !packet.is_key() {
                    continue;
                }
                started = true;
            }
            if pts_us >= end_us {
                break;
            }
        } else if !started || pts_us >= end_us {
            continue;
        }
        let b = *base.get_or_insert(pts_us);
        if pts_us < b {
            continue; // audio from before the first kept keyframe
        }
        let shift = b.rescale(TIME_BASE_US, itb);
        packet.set_pts(packet.pts().map(|t| t - shift));
        packet.set_dts(packet.dts().map(|t| t - shift));
        let otb = octx.stream(o).expect("mapped").time_base();
        packet.rescale_ts(itb, otb);
        packet.set_position(-1);
        packet.set_stream(o);
        packet.write_interleaved(&mut octx)?;
    }
    octx.write_trailer()?;
    Ok(())
}

/// Length of a media file in seconds.
pub fn duration_secs(path: &Path) -> Result<f64, EncodeError> {
    super::init();
    let ictx = ffmpeg::format::input(path)?;
    Ok((ictx.duration().max(0) as f64) / 1e6)
}
