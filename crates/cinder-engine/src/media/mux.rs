//! Muxing encoded packets into MKV or MP4 by stream copy.

use super::{ffmpeg, StreamInfo, StreamKind, TIME_BASE_US};
use ffmpeg::Rescale;
use super::video_enc::EncodeError;
use crate::ring::Packet;
use cinder_core::config::Container;
use std::path::Path;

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
        if container == Container::Mp4 {
            // Moov at the front so the file plays while streaming / in browsers.
            opts.set("movflags", "+faststart");
        }
        out.write_header_with(opts)?;
        let time_bases = out.streams().map(|s| s.time_base()).collect();
        let kinds: Vec<StreamKind> = streams.iter().map(|(_, s)| s.kind).collect();
        let has_video = kinds.contains(&StreamKind::Video);
        Ok(Self { out, time_bases, index_of, base_us: None, offset_us: 0, audio_offset_us: 0, kinds, has_video, last_dts: vec![None; streams.len()] })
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
        Ok(())
    }
}

/// Write a whole clip in one go, with the audio moved by `audio_offset_us`.
pub fn write_clip(path: &Path, container: Container, streams: &[(u8, StreamInfo)], packets: &[Packet], audio_offset_us: i64) -> Result<(), EncodeError> {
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

fn copy_range(input: &Path, output: &Path, format: &str, first_audio_only: bool, range: Option<(f64, f64)>) -> Result<(), EncodeError> {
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
    for (stream, mut packet) in ictx.packets() {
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
