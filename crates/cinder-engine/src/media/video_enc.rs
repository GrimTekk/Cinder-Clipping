//! Video encoder: VAAPI, NVENC or software, fed with CPU frames (8-bit BGRx
//! or packed 10-bit RGB).
//!
//! - NVENC takes 8-bit BGR0 directly (the GPU converts to YUV), so there is
//!   no CPU colour conversion on NVIDIA; 10-bit gets P010.
//! - VAAPI gets NV12 (P010 for 10-bit) surfaces: frames are converted with
//!   swscale, then uploaded; or, when the screen is shared as a DMA-BUF,
//!   they arrive already converted on the GPU (see `media::gpu`) and are
//!   encoded as they are.
//! - Software (x264 / x265 / SVT-AV1) gets YUV420P (YUV420P10 for 10-bit).
//!
//! Colour: swscale is told the output's matrix and range (BT.709 or BT.2020,
//! limited or full), so the pixels match what the file says they are.
//!
//! HDR10 files (10-bit HEVC or AV1): tagged BT.2020 / PQ, with mastering
//! display and content light level metadata on every frame (and in the x265
//! and SVT-AV1 parameters, which don't read frame metadata). HDR screens go
//! in as they are; SDR screens are placed at the 203-nit reference white.
//! SDR files from an HDR screen are tone-mapped (see `media::color`).

use super::color::{self, SourceColor};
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
    if let Ok(d) = std::env::var("CINDER_VAAPI_DEVICE") {
        return d;
    }
    CHOSEN_DEVICE.lock().ok().and_then(|d| d.clone()).unwrap_or_else(|| "/dev/dri/renderD128".into())
}

static CHOSEN_DEVICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Encode on this render node from now on (`None`: the first). The device
/// shared with GPU capture is opened once, so a change applies after a
/// restart.
pub fn set_vaapi_device(path: Option<String>) {
    if let Ok(mut d) = CHOSEN_DEVICE.lock() {
        *d = path;
    }
}

/// A graphics card that can encode: its render node and a name for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    pub node: String,
    pub name: String,
}

/// Every render node, named by maker and driver ("AMD (amdgpu)").
pub fn gpus() -> Vec<Gpu> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return out };
    let mut names: Vec<String> = dir.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("renderD")).collect();
    names.sort();
    for n in names {
        let dev = std::path::Path::new("/sys/class/drm").join(&n).join("device");
        let vendor = std::fs::read_to_string(dev.join("vendor")).unwrap_or_default();
        let maker = match vendor.trim() {
            "0x1002" => "AMD",
            "0x10de" => "NVIDIA",
            "0x8086" => "Intel",
            _ => "Graphics card",
        };
        let driver = std::fs::read_link(dev.join("driver")).ok().and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned())).unwrap_or_default();
        let name = if driver.is_empty() { format!("{maker} ({n})") } else { format!("{maker} · {driver}") };
        out.push(Gpu { node: format!("/dev/dri/{n}"), name });
    }
    out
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

/// When the next keyframe is due. Frames take a while to come out of an
/// encoder, so one asked for counts at once.
struct KeyClock {
    every_us: i64,
    last: Option<i64>,
}

impl KeyClock {
    fn new(interval_s: f32, fps: u32) -> Self {
        let frame_us = 1_000_000 / fps.max(1) as i64;
        // Half a frame early rather than nearly a whole one late: a second
        // is not a whole number of (whole) microseconds of frames.
        Self { every_us: ((interval_s.max(0.05) as f64 * 1e6) as i64 - frame_us / 2).max(1), last: None }
    }

    fn due(&self, pts_us: i64) -> bool {
        self.last.is_none_or(|l| pts_us - l >= self.every_us)
    }

    fn made(&mut self, pts_us: i64) {
        self.last = Some(self.last.map_or(pts_us, |l| l.max(pts_us)));
    }
}

pub struct VideoEncoder {
    encoder: ffmpeg::encoder::Video,
    backend: EncoderBackend,
    name: &'static str,
    /// The scaler and the source size and pixel format it was built for.
    scaler: Option<(scaling::Context, u32, u32, Pixel)>,
    input_format: Pixel,
    width: u32,
    height: u32,
    vaapi: Option<Vaapi>,
    sw_frame: ffmpeg::frame::Video,
    /// HDR10 output.
    hdr: bool,
    /// Where HDR screens are tone-mapped from for SDR output.
    peak_nits: f32,
    /// swscale colourspace (`SWS_CS_*`) and range of the output.
    sws_space: i32,
    full_range: bool,
    keys: KeyClock,
}

// libavutil's HDR metadata (mastering_display_metadata.h); not part of the
// generated bindings, and stable since FFmpeg 3.
#[repr(C)]
struct AVMasteringDisplayMetadata {
    display_primaries: [[ff::AVRational; 2]; 3],
    white_point: [ff::AVRational; 2],
    min_luminance: ff::AVRational,
    max_luminance: ff::AVRational,
    has_primaries: i32,
    has_luminance: i32,
}

#[repr(C)]
struct AVContentLightMetadata {
    max_cll: u32,
    max_fall: u32,
}

unsafe extern "C" {
    fn av_mastering_display_metadata_create_side_data(frame: *mut ff::AVFrame) -> *mut AVMasteringDisplayMetadata;
    fn av_content_light_metadata_create_side_data(frame: *mut ff::AVFrame) -> *mut AVContentLightMetadata;
}

/// HDR10 mastering metadata: BT.2020 primaries, D65 white, the configured
/// peak, and a frame-average light level capped at 400 nits.
pub struct HdrMeta {
    pub peak_nits: u32,
}

impl HdrMeta {
    /// (x, y) chromaticities of R, G, B and white (BT.2020, D65).
    const PRIMARIES: [(f64, f64); 4] = [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046), (0.3127, 0.3290)];

    pub fn max_fall(&self) -> u32 {
        self.peak_nits.min(400)
    }

    /// x265's `master-display` (units of 0.00002 and 0.0001 nits) and
    /// `max-cll` values.
    pub fn x265_params(&self) -> String {
        let c = |v: f64| (v / 0.00002).round() as u32;
        let [r, g, b, w] = Self::PRIMARIES;
        format!(
            "hdr10=1:hdr10-opt=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G({},{})B({},{})R({},{})WP({},{})L({},1):max-cll={},{}",
            c(g.0), c(g.1), c(b.0), c(b.1), c(r.0), c(r.1), c(w.0), c(w.1), self.peak_nits as u64 * 10_000, self.peak_nits, self.max_fall()
        )
    }

    /// SVT-AV1's `mastering-display` and `content-light` values.
    pub fn svtav1_params(&self) -> String {
        let [r, g, b, w] = Self::PRIMARIES;
        format!(
            "enable-hdr=1:mastering-display=G({},{})B({},{})R({},{})WP({},{})L({},0.0001):content-light={},{}",
            g.0, g.1, b.0, b.1, r.0, r.1, w.0, w.1, self.peak_nits, self.peak_nits, self.max_fall()
        )
    }

    /// Attach the metadata to a frame, for encoders that write it from
    /// there (NVENC, VAAPI, and x265 / SVT-AV1 in newer FFmpeg).
    unsafe fn attach(&self, frame: *mut ff::AVFrame) {
        let q = |v: f64, den: i32| ff::AVRational { num: (v * den as f64).round() as i32, den };
        unsafe {
            let md = av_mastering_display_metadata_create_side_data(frame);
            if let Some(md) = md.as_mut() {
                for (i, (x, y)) in Self::PRIMARIES[..3].iter().enumerate() {
                    md.display_primaries[i] = [q(*x, 50_000), q(*y, 50_000)];
                }
                md.white_point = [q(Self::PRIMARIES[3].0, 50_000), q(Self::PRIMARIES[3].1, 50_000)];
                md.min_luminance = ff::AVRational { num: 1, den: 10_000 };
                md.max_luminance = ff::AVRational { num: self.peak_nits as i32, den: 1 };
                md.has_primaries = 1;
                md.has_luminance = 1;
            }
            if let Some(cl) = av_content_light_metadata_create_side_data(frame).as_mut() {
                cl.max_cll = self.peak_nits;
                cl.max_fall = self.max_fall();
            }
        }
    }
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
    /// encoder and the problems hit on the way (for the UI / logs). With
    /// `hdr`, the file is HDR10 (the profile must be 10-bit HEVC or AV1).
    pub fn open_best(profile: &EncoderProfile, hdr: bool) -> Result<(Self, Vec<String>), EncodeError> {
        super::init();
        let mut notes = Vec::new();
        for backend in pick_order(profile.backend) {
            match Self::open(profile, backend, hdr) {
                Ok(enc) => return Ok((enc, notes)),
                Err(e) => notes.push(format!("{backend:?}: {e}")),
            }
        }
        Err(EncodeError::NoneWorking(profile.codec)).inspect_err(|_| tracing::warn!("encoders failed: {notes:?}"))
    }

    pub fn open(profile: &EncoderProfile, backend: EncoderBackend, hdr: bool) -> Result<Self, EncodeError> {
        if backend != EncoderBackend::Vaapi || profile.rate_control != RateControl::Quality {
            return Self::open_with(profile, backend, hdr, "");
        }
        // Graphics cards differ in what they offer for a steady quality
        // (AMD has no ICQ): with a limit if there is that, else without.
        let mut first = None;
        for mode in ["QVBR", "ICQ", "CQP"] {
            match Self::open_with(profile, backend, hdr, mode) {
                Ok(e) => {
                    tracing::debug!("quality by {mode}");
                    return Ok(e);
                }
                Err(e) => first = first.or(Some(e)),
            }
        }
        Err(first.expect("tried at least one"))
    }

    /// `quality_mode` is how VAAPI is to keep a constant quality.
    fn open_with(profile: &EncoderProfile, backend: EncoderBackend, hdr: bool, quality_mode: &str) -> Result<Self, EncodeError> {
        super::init();
        let hdr = hdr && profile.hdr_capable();
        let meta = HdrMeta { peak_nits: profile.hdr_peak_nits.clamp(100, 10_000) as u32 };
        let name = backend.ffmpeg_name(profile.codec).ok_or_else(|| EncodeError::Other("Auto is not a concrete encoder".into()))?;
        let codec = ffmpeg::encoder::find_by_name(name).ok_or_else(|| EncodeError::Missing(name.into()))?;
        let mut enc = ffmpeg::codec::context::Context::new_with_codec(codec).encoder().video()?;

        let (w, h) = (profile.width, profile.height);
        enc.set_width(w);
        enc.set_height(h);
        enc.set_time_base(TIME_BASE_US);
        enc.set_frame_rate(Some(ffmpeg::Rational(profile.fps as i32, 1)));
        // Keyframes are asked for on time (see [`KeyClock`]). The encoder's
        // own count is only there should one not be honoured: were it the
        // same length, it would come out a frame beside ours, and every
        // keyframe, the largest frame there is, would be written twice.
        enc.set_gop(((profile.keyframe_interval_s * profile.fps as f32 * 2.0).round() as u32).max(2));
        enc.set_max_b_frames(profile.b_frames as usize);
        enc.set_color_range(match profile.color_range {
            ColorRange::Limited => ffmpeg::color::Range::MPEG,
            ColorRange::Full => ffmpeg::color::Range::JPEG,
        });
        let (space, prim, trc, sws_space) = match (hdr, profile.color_space) {
            (true, _) => (ffmpeg::color::Space::BT2020NCL, ffmpeg::color::Primaries::BT2020, ffmpeg::color::TransferCharacteristic::SMPTE2084, ff::SWS_CS_BT2020),
            (false, ColorSpace::Bt709) => (ffmpeg::color::Space::BT709, ffmpeg::color::Primaries::BT709, ffmpeg::color::TransferCharacteristic::BT709, ff::SWS_CS_ITU709),
            (false, ColorSpace::Bt2020) => (ffmpeg::color::Space::BT2020NCL, ffmpeg::color::Primaries::BT2020, ffmpeg::color::TransferCharacteristic::BT2020_10, ff::SWS_CS_BT2020),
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
        // AV1's own scale on graphics cards goes to 255, not 51 or 63.
        let fixed_qp = if profile.codec == Codec::Av1 { (profile.qp as i32 * 4).min(255) } else { profile.qp as i32 };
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
                opts.set("qp", &fixed_qp.to_string());
            }
            (EncoderBackend::Vaapi, RateControl::Cqp) => {
                opts.set("rc_mode", "CQP");
                unsafe { (*enc.as_mut_ptr()).global_quality = fixed_qp };
            }
            (_, RateControl::Cqp) => opts.set("qp", &profile.qp.to_string()),
            // As good as asked for with as few bits as that takes, and in
            // the busiest scenes no more than the limit.
            (EncoderBackend::Nvenc, RateControl::Quality) => {
                enc.set_max_bit_rate(max_kbps);
                unsafe { (*enc.as_mut_ptr()).rc_buffer_size = (max_kbps * 2) as i32 };
                opts.set("rc", "vbr");
                opts.set("cq", &profile.qp.to_string());
            }
            (EncoderBackend::Vaapi, RateControl::Quality) => {
                opts.set("rc_mode", quality_mode);
                let quality = if quality_mode == "CQP" { fixed_qp } else { profile.qp as i32 };
                unsafe { (*enc.as_mut_ptr()).global_quality = quality };
                if quality_mode == "QVBR" {
                    enc.set_bit_rate(kbps);
                    enc.set_max_bit_rate(max_kbps);
                    unsafe { (*enc.as_mut_ptr()).rc_buffer_size = (max_kbps * 2) as i32 };
                }
            }
            (_, RateControl::Quality) => {
                enc.set_max_bit_rate(max_kbps);
                unsafe { (*enc.as_mut_ptr()).rc_buffer_size = (max_kbps * 2) as i32 };
                opts.set("crf", &profile.qp.to_string());
            }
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
                    if hdr {
                        opts.set("x265-params", &format!("log-level=error:{}", meta.x265_params()));
                    } else {
                        opts.set("x265-params", "log-level=error");
                    }
                }
                if profile.codec == Codec::Av1 && hdr {
                    opts.set("svtav1-params", &meta.svtav1_params());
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
        let mut sw_frame = ffmpeg::frame::Video::new(input_format, w, h);
        if hdr {
            // Kept on the reused frame, so every frame carries it.
            unsafe { meta.attach(sw_frame.as_mut_ptr()) };
        }
        Ok(Self {
            encoder,
            backend,
            name,
            scaler: None,
            input_format,
            width: w,
            height: h,
            vaapi,
            sw_frame,
            hdr,
            peak_nits: meta.peak_nits as f32,
            sws_space,
            full_range: profile.color_range == ColorRange::Full,
            keys: KeyClock::new(profile.keyframe_interval_s, profile.fps),
        })
    }

    /// Whether this encoder writes HDR10.
    pub fn is_hdr(&self) -> bool {
        self.hdr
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
        self.encode_tick(frame, frame.pts_us)
    }

    /// Encode `frame` with timestamp `pts_us`, as a keyframe when one is due.
    pub fn encode_tick(&mut self, frame: &RawVideoFrame, pts_us: i64) -> Result<Vec<Packet>, EncodeError> {
        let due = self.keys.due(pts_us);
        let packets = self.encode_at(frame, pts_us, due)?;
        if due {
            self.keys.made(pts_us);
        }
        for p in packets.iter().filter(|p| p.keyframe) {
            self.keys.made(p.pts_us);
        }
        Ok(packets)
    }

    /// The next frame starts the picture afresh.
    pub fn restart(&mut self) {
        self.keys.last = None;
    }

    /// Encode `frame` with timestamp `pts_us`. With `force_key` the encoder
    /// makes this frame a keyframe (an IDR), whatever its own GOP logic would
    /// do; the capture loop uses this to place keyframes exactly at the
    /// configured interval on every backend, which is what keeps the replay
    /// buffer's sliding window precise.
    pub fn encode_at(&mut self, frame: &RawVideoFrame, pts_us: i64, force_key: bool) -> Result<Vec<Packet>, EncodeError> {
        if let Some(g) = &frame.gpu {
            // Already an NV12 surface on our device: encode it as it is.
            if self.vaapi.is_some() && !self.hdr && self.input_format == Pixel::NV12 && g.size() == (self.width, self.height) {
                let kind = if force_key { ff::AVPictureType::AV_PICTURE_TYPE_I } else { ff::AVPictureType::AV_PICTURE_TYPE_NONE };
                let mut hw = ffmpeg::frame::Video::empty();
                unsafe {
                    check(ff::av_frame_ref(hw.as_mut_ptr(), g.as_ptr()))?;
                    (*hw.as_mut_ptr()).pict_type = kind;
                }
                hw.set_pts(Some(pts_us));
                self.encoder.send_frame(&hw)?;
                return self.drain();
            }
            // Made for another encoder setup (settings just changed): with
            // no CPU copy there is nothing to encode until frames catch up.
            if frame.data.is_empty() {
                return Ok(Vec::new());
            }
        }
        self.fill_sw_frame(frame)?;
        let kind = if force_key { ffmpeg::picture::Type::I } else { ffmpeg::picture::Type::None };
        self.sw_frame.set_pts(Some(pts_us));
        self.sw_frame.set_kind(kind);
        if let Some(v) = &self.vaapi {
            let mut hw = ffmpeg::frame::Video::empty();
            unsafe {
                check(ff::av_hwframe_get_buffer(v.frames, hw.as_mut_ptr(), 0))?;
                check(ff::av_hwframe_transfer_data(hw.as_mut_ptr(), self.sw_frame.as_ptr(), 0))?;
                // Colour tags and HDR metadata travel with the frame.
                check(ff::av_frame_copy_props(hw.as_mut_ptr(), self.sw_frame.as_ptr()))?;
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

    /// Convert/scale the captured frame into `sw_frame` in the encoder's
    /// input format, mapping between SDR and HDR10 first when the screen and
    /// the file differ.
    fn fill_sw_frame(&mut self, f: &RawVideoFrame) -> Result<(), EncodeError> {
        let mapped;
        let f: &RawVideoFrame = match (self.hdr, f.color) {
            (true, SourceColor::Sdr) => {
                mapped = color::to_hdr10(f);
                &mapped
            }
            (false, SourceColor::Hdr10) => {
                mapped = color::to_bgrx8(f, self.peak_nits);
                &mapped
            }
            _ => f,
        };
        if f.data.len() < f.stride * f.height as usize || f.stride < f.width as usize * 4 {
            return Err(EncodeError::Other("captured frame is smaller than its size says".into()));
        }
        let src_format = f.format.pixel();
        let direct = self.input_format == Pixel::BGRZ && src_format == Pixel::BGRZ && f.width == self.width && f.height == self.height;
        if direct {
            let stride = self.sw_frame.stride(0);
            let row = (f.width * 4) as usize;
            let dst = self.sw_frame.data_mut(0);
            for y in 0..f.height as usize {
                dst[y * stride..y * stride + row].copy_from_slice(&f.data[y * f.stride..y * f.stride + row]);
            }
            return Ok(());
        }
        let rebuild = !matches!(&self.scaler, Some((_, w, h, p)) if *w == f.width && *h == f.height && *p == src_format);
        if rebuild {
            let mut ctx = scaling::Context::get(src_format, f.width, f.height, self.input_format, self.width, self.height, scaling::Flags::BILINEAR)?;
            unsafe {
                // RGB in, the file's matrix and range out (swscale would
                // otherwise use BT.601, limited).
                let res = ff::sws_setColorspaceDetails(
                    ctx.as_mut_ptr(),
                    ff::sws_getCoefficients(ff::SWS_CS_DEFAULT),
                    1,
                    ff::sws_getCoefficients(self.sws_space),
                    self.full_range as i32,
                    0,
                    1 << 16,
                    1 << 16,
                );
                if res < 0 {
                    tracing::debug!("swscale kept its default colourspace ({res})");
                }
            }
            self.scaler = Some((ctx, f.width, f.height, src_format));
        }
        let (scaler, _, _, _) = self.scaler.as_mut().expect("scaler set above");
        // Scale straight from the captured bytes: no intermediate copy.
        let src: [*const u8; 4] = [f.data.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
        let src_stride: [i32; 4] = [f.stride as i32, 0, 0, 0];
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
        // The device frames shared on the GPU are converted on, so their
        // surfaces can be encoded as they are.
        let mut device = super::gpu::vaapi_device_ref().map_err(EncodeError::Other)?;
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
