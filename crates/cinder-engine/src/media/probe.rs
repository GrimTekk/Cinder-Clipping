//! Find out which encoders actually work on this machine by opening each
//! one at a small size. Runs once at startup (a few hundred ms).

use super::video_enc::VideoEncoder;
use cinder_core::preset::{Codec, EncoderBackend, EncoderProfile, Preset};

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeResult {
    pub backend: EncoderBackend,
    pub codec: Codec,
    pub ffmpeg_name: &'static str,
    pub ok: bool,
    pub error: Option<String>,
}

pub fn probe_all() -> Vec<ProbeResult> {
    let mut out = Vec::new();
    for backend in [EncoderBackend::Vaapi, EncoderBackend::Nvenc, EncoderBackend::Software] {
        for codec in Codec::ALL {
            let name = backend.ffmpeg_name(codec).expect("concrete backend");
            let profile = EncoderProfile { width: 640, height: 360, fps: 30, codec, backend, ..Preset::Balanced1080p60.profile() };
            let res = VideoEncoder::open(&profile, backend, false);
            out.push(ProbeResult { backend, codec, ffmpeg_name: name, ok: res.is_ok(), error: res.err().map(|e| e.to_string()) });
        }
    }
    out
}
