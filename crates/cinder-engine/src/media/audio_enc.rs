//! AAC (or Opus) encoder for one audio track. Input is interleaved stereo
//! f32 at 48 kHz with a start timestamp; output packets carry microsecond pts.

use super::{ffmpeg, StreamInfo, StreamKind};
use super::video_enc::EncodeError;
use crate::ring::Packet;
use ffmpeg::format::Sample;
use ffmpeg::format::sample::Type as SampleType;
use ffmpeg::ChannelLayout;

pub const SAMPLE_RATE: u32 = 48_000;

pub struct AudioEncoder {
    encoder: ffmpeg::encoder::Audio,
    stream: u8,
    title: String,
    frame_size: usize,
    /// Interleaved samples waiting for a full frame.
    pending: Vec<f32>,
    /// Timestamp (in samples) of the first pending sample.
    pending_start: Option<i64>,
}

unsafe impl Send for AudioEncoder {}

impl AudioEncoder {
    pub fn open(stream: u8, title: &str, bitrate_kbps: u32, opus: bool) -> Result<Self, EncodeError> {
        super::init();
        let name = if opus { "libopus" } else { "aac" };
        let codec = ffmpeg::encoder::find_by_name(name).ok_or_else(|| EncodeError::Missing(name.into()))?;
        let mut enc = ffmpeg::codec::context::Context::new_with_codec(codec).encoder().audio()?;
        enc.set_rate(SAMPLE_RATE as i32);
        enc.set_channel_layout(ChannelLayout::STEREO);
        enc.set_format(Sample::F32(SampleType::Planar));
        enc.set_bit_rate(bitrate_kbps as usize * 1000);
        enc.set_time_base(ffmpeg::Rational(1, SAMPLE_RATE as i32));
        unsafe {
            (*enc.as_mut_ptr()).flags |= ffmpeg::sys::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
        }
        let encoder = enc.open_as(codec)?;
        let frame_size = (encoder.frame_size() as usize).max(960);
        Ok(Self { encoder, stream, title: title.into(), frame_size, pending: Vec::new(), pending_start: None })
    }

    pub fn stream_info(&self) -> StreamInfo {
        StreamInfo { kind: StreamKind::Audio, params: ffmpeg::codec::Parameters::from(&*self.encoder), title: self.title.clone() }
    }

    /// Push interleaved stereo samples that start at `pts_us`.
    pub fn push(&mut self, samples: &[f32], pts_us: i64) -> Result<Vec<Packet>, EncodeError> {
        if self.pending_start.is_none() {
            self.pending_start = Some(pts_us * SAMPLE_RATE as i64 / 1_000_000);
        }
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= self.frame_size * 2 {
            let chunk: Vec<f32> = self.pending.drain(..self.frame_size * 2).collect();
            let start = self.pending_start.expect("set above");
            self.pending_start = Some(start + self.frame_size as i64);
            out.extend(self.encode_frame(&chunk, start)?);
        }
        Ok(out)
    }

    pub fn flush(&mut self) -> Result<Vec<Packet>, EncodeError> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let mut chunk = std::mem::take(&mut self.pending);
            chunk.resize(self.frame_size * 2, 0.0);
            let start = self.pending_start.unwrap_or(0);
            out.extend(self.encode_frame(&chunk, start)?);
        }
        self.encoder.send_eof()?;
        out.extend(self.drain()?);
        Ok(out)
    }

    fn encode_frame(&mut self, interleaved: &[f32], start_samples: i64) -> Result<Vec<Packet>, EncodeError> {
        let n = interleaved.len() / 2;
        let mut frame = ffmpeg::frame::Audio::new(Sample::F32(SampleType::Planar), n, ChannelLayout::STEREO);
        frame.set_rate(SAMPLE_RATE);
        {
            let (l, r): (Vec<f32>, Vec<f32>) = interleaved.chunks_exact(2).map(|s| (s[0], s[1])).unzip();
            frame.plane_mut::<f32>(0)[..n].copy_from_slice(&l);
            frame.plane_mut::<f32>(1)[..n].copy_from_slice(&r);
        }
        frame.set_pts(Some(start_samples));
        self.encoder.send_frame(&frame)?;
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<Packet>, EncodeError> {
        let mut out = Vec::new();
        let mut pkt = ffmpeg::Packet::empty();
        let to_us = |s: i64| s * 1_000_000 / SAMPLE_RATE as i64;
        loop {
            match self.encoder.receive_packet(&mut pkt) {
                Ok(()) => out.push(Packet {
                    stream: self.stream,
                    pts_us: to_us(pkt.pts().unwrap_or(0)),
                    dts_us: to_us(pkt.dts().or(pkt.pts()).unwrap_or(0)),
                    keyframe: true,
                    data: pkt.data().map(<[u8]>::to_vec).unwrap_or_default(),
                }),
                Err(ffmpeg::Error::Other { errno: ffmpeg::util::error::EAGAIN }) | Err(ffmpeg::Error::Eof) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }
}
