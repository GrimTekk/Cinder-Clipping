//! FFmpeg-backed encoding and muxing.
//!
//! All timestamps inside the engine are microseconds on one shared clock.
//! Encoders run with a 1/1_000_000 time base (video) or convert from sample
//! counts (audio); the muxer rescales to whatever the container wants.

pub mod audio_enc;
pub mod color;
pub mod frame;
pub mod gpu;
pub mod mux;
pub mod player;
pub mod preview_audio;
pub mod probe;
pub mod render;
pub mod share;
pub mod thumbs;
pub mod video_enc;

pub use ffmpeg_next as ffmpeg;

use std::sync::Once;

/// Microsecond time base used for every packet in the engine.
pub const TIME_BASE_US: ffmpeg::Rational = ffmpeg::Rational(1, 1_000_000);

pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        ffmpeg::init().expect("FFmpeg failed to initialise");
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
}

/// What the muxer needs to know about one stream.
#[derive(Clone)]
pub struct StreamInfo {
    pub kind: StreamKind,
    pub params: ffmpeg::codec::Parameters,
    /// Track name written to the file, e.g. "Game".
    pub title: String,
}

// Parameters is a heap copy owned by this struct; it is only read when a
// muxer is created, on whichever thread does that.
unsafe impl Sync for StreamInfo {}

impl std::fmt::Debug for StreamInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamInfo").field("kind", &self.kind).field("title", &self.title).finish()
    }
}

/// One captured video frame in CPU memory, 4 bytes per pixel: BGRx, or
/// packed 10-bit RGB (see [`color::FrameFormat`]).
///
/// The bytes live in a recycled [`frame::FrameBuf`], and frames travel
/// between threads behind an `Arc`, so the encoder, screenshots and the live
/// preview share one copy instead of each taking their own.
#[derive(Debug, Clone)]
pub struct RawVideoFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub data: frame::FrameBuf,
    pub pts_us: i64,
    pub format: color::FrameFormat,
    pub color: color::SourceColor,
    /// The same frame already converted on the GPU (NV12 at the recording
    /// size), when the screen is shared as a DMA-BUF. `data` is then empty
    /// unless a CPU copy was asked for (screenshots).
    pub gpu: Option<std::sync::Arc<gpu::GpuFrame>>,
}

impl RawVideoFrame {
    /// An 8-bit SDR BGRx frame (the usual case).
    pub fn bgrx(width: u32, height: u32, stride: usize, data: frame::FrameBuf, pts_us: i64) -> Self {
        Self { width, height, stride, data, pts_us, format: color::FrameFormat::Bgrx, color: color::SourceColor::Sdr, gpu: None }
    }
}

impl From<Vec<u8>> for frame::FrameBuf {
    fn from(v: Vec<u8>) -> Self {
        frame::FrameBuf::owned(v)
    }
}
