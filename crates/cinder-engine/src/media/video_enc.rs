//! Video encoder: VAAPI, NVENC or software, fed with BGRx CPU frames.
//!
//! - NVENC takes BGR0 directly (the GPU converts to YUV), so there is no CPU
//!   colour conversion on NVIDIA.
//! - VAAPI gets NV12 surfaces: frames are converted with swscale, then
//!   uploaded. (The zero-copy DMA-BUF route replaces this in a later step.)
//! - Software (x264 / x265 / SVT-AV1) gets YUV420P.

use super::{ffmpeg, RawVideoFrame, StreamInfo, StreamKind, TIME_BASE_US};
use crate::ring::Packet;
use cinder_core::preset::{Codec, ColorRange, ColorSpace, EncoderBackend, EncoderProfile, RateControl};
use ffmpeg::format::Pixel;
use ffmpeg::software::scaling;
use ffmpeg::sys as ff;
use std::ptr;

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("encoder {0} is not available in this FFmpeg build")]
    Missing(String),
    #[error("no working encoder for {0}")]
    NoneWorking(Codec),
    #[error("FFmpeg: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
    #[error("{0}")]
    Other(String),
}

/// Default VAAPI render node; overridable with CINDER_VAAPI_DEVICE.
pub fn vaapi_device() -> String {
    std::env::var("CINDER_VAAPI_DEVICE").unwrap_or_else(|_| "/dev/dri/renderD128".into())
}

struct Vaapi {
    device: *mut ff::AVBufferRef,
    frames: *mut ff::AVBufferRef,
}

impl Drop for Vaapi {
    fn drop(&mut self) {
        unsafe {
            ff::av_buffer_unref(&mut self.frames);
            ff::av_buffer_unref(&mut self.device);
        }
    }
}

pub struct VideoEncoder {
    encoder: ffmpeg::encoder::Video,
    backend: EncoderBackend,
    name: &'static str,
    scaler: Option<(scaling::Context, u32, u32)>,
    input_format: Pixel,
    width: u32,
    height: u32,
    vaapi: Option<Vaapi>,
    sw_frame: ffmpeg::frame::Video,
}

// The raw pointers are only touched from the thread that owns the encoder.
unsafe impl Send for VideoEncoder {}

fn pick_order(requested: EncoderBackend) -> Vec<EncoderBackend> {
    match requested {
        EncoderBackend::Auto => {
            let vendor = crate::gpu::primary_vendor();
            match vendor {
                crate::gpu::Vendor::Nvidia => vec![EncoderBackend::Nvenc, EncoderBackend::Vaapi, EncoderBackend::Software],
                _ => vec![EncoderBackend::Vaapi, EncoderBackend::Nvenc, EncoderBackend::Software],
            }
        }
        b => vec![b],
    }
}

impl VideoEncoder {
    /// Open the best encoder for `profile`, falling back in order. Returns the
    /// encoder and the problems hit on the way (for the UI / logs).
    pub fn open_best(profile: &EncoderProfile) -> Result<(Self, Vec<String>), EncodeError> {
        super::init();
        let mut notes = Vec::new();
        for backend in pick_order(profile.backend) {
            match Self::open(profile, backend) {
                Ok(enc) => return Ok((enc, notes)),
                Err(e) => notes.push(format!("{backend:?}: {e}")),
            }
        }
        Err(EncodeError::NoneWorking(profile.codec)).inspect_err(|_| tracing::warn!("encoders failed: {notes:?}"))
    }

    pub fn open(profile: &EncoderProfile, backend: EncoderBackend) -> Result<Self, EncodeError> {
        super::init();
        let name = backend.ffmpeg_name(profile.codec).ok_or_else(|| EncodeError::Other("Auto is not a concrete encoder".into()))?;
        let codec = ffmpeg::encoder::find_by_name(name).ok_or_else(|| EncodeError::Missing(name.into()))?;
        let mut enc = ffmpeg::codec::context::Context::new_with_codec(codec).encoder().video()?;

        let (w, h) = (profile.width, profile.height);
        enc.set_width(w);
        enc.set_height(h);
        enc.set_time_base(TIME_BASE_US);
        enc.set_frame_rate(Some(ffmpeg::Rational(profile.fps as i32, 1)));
        enc.set_gop(((profile.keyframe_interval_s * profile.fps as f32).round() as u32).max(1));
        enc.set_max_b_frames(profile.b_frames as usize);
        enc.set_color_range(match profile.color_range {
            ColorRange::Limited => ffmpeg::color::Range::MPEG,
            ColorRange::Full => ffmpeg::color::Range::JPEG,
        });
        let (space, prim, trc) = match profile.color_space {
            ColorSpace::Bt709 => (ffmpeg::color::Space::BT709, ffmpeg::color::Primaries::BT709, ffmpeg::color::TransferCharacteristic::BT709),
            ColorSpace::Bt2020 => (ffmpeg::color::Space::BT2020NCL, ffmpeg::color::Primaries::BT2020, ffmpeg::color::TransferCharacteristic::BT2020_10),
        };
        enc.set_colorspace(space);
        enc.set_color_primaries(prim);
        enc.set_color_transfer_characteristic(trc);
        unsafe {
            // Containers like MKV/MP4 want codec extradata in the header.
            (*enc.as_mut_ptr()).flags |= ff::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
        }

        let ten_bit = profile.bit_depth == 10;
        let mut opts = ffmpeg::Dictionary::new();
        let mut vaapi = None;

        let (enc_format, input_format) = match backend {
            EncoderBackend::Nvenc => {
                // NVENC converts RGB on the GPU; 10-bit wants P010 input.
                if ten_bit { (Pixel::P010LE, Pixel::P010LE) } else { (Pixel::BGRZ, Pixel::BGRZ) }
            }
            EncoderBackend::Vaapi => {
                let sw = if ten_bit { Pixel::P010LE } else { Pixel::NV12 };
                vaapi = Some(unsafe { setup_vaapi(&mut enc, w, h, sw)? });
                (Pixel::VAAPI, sw)
            }
            EncoderBackend::Software => {
                let f = if ten_bit { Pixel::YUV420P10LE } else { Pixel::YUV420P };
                (f, f)
            }
            EncoderBackend::Auto => unreachable!(),
        };
        enc.set_format(enc_format);

        // Rate control.
        let kbps = profile.bitrate_kbps as usize * 1000;
        let max_kbps = profile.max_bitrate_kbps.max(profile.bitrate_kbps) as usize * 1000;
        match (backend, profile.rate_control) {
            (_, RateControl::Cbr) => {
                enc.set_bit_rate(kbps);
                enc.set_max_bit_rate(kbps);
                unsafe { (*enc.as_mut_ptr()).rc_buffer_size = (kbps * 2) as i32 };
                match backend {
                    EncoderBackend::Nvenc => opts.set("rc", "cbr"),
                    EncoderBackend::Vaapi => opts.set("rc_mode", "CBR"),
                    _ => opts.set("nal-hrd", "cbr"),
                }
            }
            (_, RateControl::Vbr) => {
                enc.set_bit_rate(kbps);
                enc.set_max_bit_rate(max_kbps);
                unsafe { (*enc.as_mut_ptr()).rc_buffer_size = (max_kbps * 2) as i32 };
                match backend {
                    EncoderBackend::Nvenc => opts.set("rc", "vbr"),
                    EncoderBackend::Vaapi => opts.set("rc_mode", "VBR"),
                    _ => {}
                }
            }
            (EncoderBackend::Nvenc, RateControl::Cqp) => {
                opts.set("rc", "constqp");
                opts.set("qp", &profile.qp.to_string());
            }
            (EncoderBackend::Vaapi, RateControl::Cqp) => {
                opts.set("rc_mode", "CQP");
                unsafe { (*enc.as_mut_ptr()).global_quality = profile.qp as i32 };
            }
            (_, RateControl::Cqp) => opts.set("qp", &profile.qp.to_string()),
            (EncoderBackend::Nvenc, RateControl::Quality) => {
                opts.set("rc", "vbr");
                opts.set("cq", &profile.qp.to_string());
            }
            (EncoderBackend::Vaapi, RateControl::Quality) => {
                opts.set("rc_mode", "ICQ");
                unsafe { (*enc.as_mut_ptr()).global_quality = profile.qp as i32 };
            }
            (_, RateControl::Quality) => opts.set("crf", &profile.qp.to_string()),
        }

        // Low-latency, capture-friendly defaults per backend.
        match backend {
            EncoderBackend::Nvenc => {
                opts.set("preset", if profile.encoder_preset.is_empty() { "p4" } else { &profile.encoder_preset });
                opts.set("tune", "ll");
                opts.set("zerolatency", "1");
                // Requested keyframes become IDRs, so clips can start on them.
                opts.set("forced-idr", "1");
            }
            EncoderBackend::Vaapi => {
                if !profile.encoder_preset.is_empty() {
                    opts.set("quality", &profile.encoder_preset);
                }
            }
            EncoderBackend::Software => {
                if profile.codec == Codec::Hevc {
                    opts.set("x265-params", "log-level=error");
                }
                if profile.codec != Codec::Av1 {
                    opts.set("forced-idr", "1");
                }
                if profile.codec == Codec::Av1 {
                    opts.set("preset", if profile.encoder_preset.is_empty() { "10" } else { &profile.encoder_preset });
                } else {
                    opts.set("preset", if profile.encoder_preset.is_empty() { "veryfast" } else { &profile.encoder_preset });
                    opts.set("tune", "zerolatency");
                }
            }
            EncoderBackend::Auto => {}
        }
        for (k, v) in profile.extra_option_pairs() {
            opts.set(&k, &v);
        }

        let encoder = enc.open_as_with(codec, opts)?;
        Ok(Self {
            encoder,
            backend,
            name,
            scaler: None,
            input_format,
            width: w,
            height: h,
            vaapi,
            sw_frame: ffmpeg::frame::Video::new(input_format, w, h),
        })
    }

    pub fn backend(&self) -> EncoderBackend {
        self.backend
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn stream_info(&self) -> StreamInfo {
        StreamInfo { kind: StreamKind::Video, params: ffmpeg::codec::Parameters::from(&*self.encoder), title: "Video".into() }
    }

    /// Encode one frame at its own timestamp; returns any packets that came out.
    pub fn encode(&mut self, frame: &RawVideoFrame) -> Result<Vec<Packet>, EncodeError> {
        self.encode_at(frame, frame.pts_us, false)
    }

    /// Encode `frame` with timestamp `pts_us`. With `force_key` the encoder
    /// makes this frame a keyframe (an IDR), whatever its own GOP logic would
    /// do; the capture loop uses this to place keyframes exactly at the
    /// configured interval on every backend, which is what keeps the replay
    /// buffer's sliding window precise.
    pub fn encode_at(&mut self, frame: &RawVideoFrame, pts_us: i64, force_key: bool) -> Result<Vec<Packet>, EncodeError> {
        self.fill_sw_frame(frame)?;
        let kind = if force_key { ffmpeg::picture::Type::I } else { ffmpeg::picture::Type::None };
        self.sw_frame.set_pts(Some(pts_us));
        self.sw_frame.set_kind(kind);
        if let Some(v) = &self.vaapi {
            let mut hw = ffmpeg::frame::Video::empty();
            unsafe {
                check(ff::av_hwframe_get_buffer(v.frames, hw.as_mut_ptr(), 0))?;
                check(ff::av_hwframe_transfer_data(hw.as_mut_ptr(), self.sw_frame.as_ptr(), 0))?;
            }
            hw.set_pts(Some(pts_us));
            hw.set_kind(kind);
            self.encoder.send_frame(&hw)?;
        } else {
            self.encoder.send_frame(&self.sw_frame)?;
        }
        self.drain()
    }

    pub fn flush(&mut self) -> Result<Vec<Packet>, EncodeError> {
        self.encoder.send_eof()?;
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<Packet>, EncodeError> {
        let mut out = Vec::new();
        let mut pkt = ffmpeg::Packet::empty();
        loop {
            match self.encoder.receive_packet(&mut pkt) {
                Ok(()) => out.push(Packet {
                    stream: crate::ring::PacketRing::VIDEO_STREAM,
                    pts_us: pkt.pts().unwrap_or(0),
                    dts_us: pkt.dts().or(pkt.pts()).unwrap_or(0),
                    keyframe: pkt.is_key(),
                    data: pkt.data().map(<[u8]>::to_vec).unwrap_or_default(),
                }),
                Err(ffmpeg::Error::Other { errno: ffmpeg::util::error::EAGAIN }) | Err(ffmpeg::Error::Eof) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(out)
    }

    /// Convert/scale the BGRx input into `sw_frame` in the encoder's input format.
    fn fill_sw_frame(&mut self, f: &RawVideoFrame) -> Result<(), EncodeError> {
        let direct = self.input_format == Pixel::BGRZ && f.width == self.width && f.height == self.height;
        if direct {
            let stride = self.sw_frame.stride(0);
            let row = (f.width * 4) as usize;
            let dst = self.sw_frame.data_mut(0);
            for y in 0..f.height as usize {
                dst[y * stride..y * stride + row].copy_from_slice(&f.data[y * f.stride..y * f.stride + row]);
            }
            return Ok(());
        }
        let rebuild = !matches!(&self.scaler, Some((_, w, h)) if *w == f.width && *h == f.height);
        if rebuild {
            let ctx = scaling::Context::get(Pixel::BGRZ, f.width, f.height, self.input_format, self.width, self.height, scaling::Flags::BILINEAR)?;
            self.scaler = Some((ctx, f.width, f.height));
        }
        let (scaler, _, _) = self.scaler.as_mut().expect("scaler set above");
        // Scale straight from the captured bytes: no intermediate copy.
        let src: [*const u8; 4] = [f.data.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
        let src_stride: [i32; 4] = [f.stride as i32, 0, 0, 0];
        if f.data.len() < f.stride * f.height as usize {
            return Err(EncodeError::Other("captured frame is smaller than its size says".into()));
        }
        unsafe {
            let dst = self.sw_frame.as_mut_ptr();
            let res = ff::sws_scale(
                scaler.as_mut_ptr(),
                src.as_ptr(),
                src_stride.as_ptr(),
                0,
                f.height as i32,
                (*dst).data.as_ptr(),
                (*dst).linesize.as_ptr(),
            );
            if res < 0 {
                return Err(EncodeError::Ffmpeg(ffmpeg::Error::from(res)));
            }
        }
        Ok(())
    }
}

fn check(code: i32) -> Result<(), EncodeError> {
    if code < 0 { Err(EncodeError::Ffmpeg(ffmpeg::Error::from(code))) } else { Ok(()) }
}

/// Create a VAAPI device + frames context and attach it to the encoder.
unsafe fn setup_vaapi(enc: &mut ffmpeg::encoder::video::Video, w: u32, h: u32, sw: Pixel) -> Result<Vaapi, EncodeError> {
    unsafe {
        let dev_path = std::ffi::CString::new(vaapi_device()).expect("no NUL in path");
        let mut device: *mut ff::AVBufferRef = ptr::null_mut();
        check(ff::av_hwdevice_ctx_create(&mut device, ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, dev_path.as_ptr(), ptr::null_mut(), 0))
            .map_err(|e| EncodeError::Other(format!("cannot open VAAPI device {}: {e}", vaapi_device())))?;
        let frames = ff::av_hwframe_ctx_alloc(device);
        if frames.is_null() {
            ff::av_buffer_unref(&mut device);
            return Err(EncodeError::Other("av_hwframe_ctx_alloc failed".into()));
        }
        let mut guard = Vaapi { device, frames };
        let fc = (*frames).data as *mut ff::AVHWFramesContext;
        (*fc).format = ff::AVPixelFormat::AV_PIX_FMT_VAAPI;
        (*fc).sw_format = sw.into();
        (*fc).width = w as i32;
        (*fc).height = h as i32;
        (*fc).initial_pool_size = 8;
        check(ff::av_hwframe_ctx_init(frames))?;
        (*enc.as_mut_ptr()).hw_frames_ctx = ff::av_buffer_ref(frames);
        let out = Vaapi { device: guard.device, frames: guard.frames };
        guard.device = ptr::null_mut();
        guard.frames = ptr::null_mut();
        Ok(out)
    }
}
