//! Encoder profiles: the four built-in presets plus fully custom profiles.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub const ALL: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];

    pub fn supports_10bit(self) -> bool {
        !matches!(self, Codec::H264)
    }
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
        })
    }
}

/// Which encoder family to use. `Auto` picks the best one the probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EncoderBackend {
    #[default]
    Auto,
    Vaapi,
    Nvenc,
    Software,
}

impl EncoderBackend {
    pub const ALL: [EncoderBackend; 4] =
        [EncoderBackend::Auto, EncoderBackend::Vaapi, EncoderBackend::Nvenc, EncoderBackend::Software];

    /// FFmpeg encoder name for this backend and codec, if one exists.
    pub fn ffmpeg_name(self, codec: Codec) -> Option<&'static str> {
        Some(match (self, codec) {
            (EncoderBackend::Vaapi, Codec::H264) => "h264_vaapi",
            (EncoderBackend::Vaapi, Codec::Hevc) => "hevc_vaapi",
            (EncoderBackend::Vaapi, Codec::Av1) => "av1_vaapi",
            (EncoderBackend::Nvenc, Codec::H264) => "h264_nvenc",
            (EncoderBackend::Nvenc, Codec::Hevc) => "hevc_nvenc",
            (EncoderBackend::Nvenc, Codec::Av1) => "av1_nvenc",
            (EncoderBackend::Software, Codec::H264) => "libx264",
            (EncoderBackend::Software, Codec::Hevc) => "libx265",
            (EncoderBackend::Software, Codec::Av1) => "libsvtav1",
            (EncoderBackend::Auto, _) => return None,
        })
    }
}

impl fmt::Display for EncoderBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EncoderBackend::Auto => "Auto (best available)",
            EncoderBackend::Vaapi => "VAAPI (AMD / Intel)",
            EncoderBackend::Nvenc => "NVENC (NVIDIA)",
            EncoderBackend::Software => "Software (CPU)",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateControl {
    Cbr,
    Vbr,
    Cqp,
    /// Constant quality, held under the bitrate (CRF on x264, `-cq` on
    /// NVENC, QVBR on VAAPI, or the nearest the card has).
    Quality,
}

impl RateControl {
    pub const ALL: [RateControl; 4] = [RateControl::Cbr, RateControl::Vbr, RateControl::Cqp, RateControl::Quality];

    pub fn uses_bitrate(self) -> bool {
        matches!(self, RateControl::Cbr | RateControl::Vbr)
    }
}

impl fmt::Display for RateControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RateControl::Cbr => "CBR (constant bitrate)",
            RateControl::Vbr => "VBR (variable bitrate)",
            RateControl::Cqp => "CQP (constant QP)",
            RateControl::Quality => "Quality, with a bitrate limit",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRange {
    Limited,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    Bt709,
    Bt2020,
}

/// High dynamic range output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HdrMode {
    /// SDR (BT.709) files. HDR screens are tone-mapped down to SDR.
    #[default]
    Off,
    /// HDR10 files when the desktop says the shared screen is HDR,
    /// SDR otherwise.
    Auto,
    /// Always HDR10 (BT.2020, PQ). SDR screens are placed at the standard
    /// 203-nit reference white, so they look the same on HDR displays.
    On,
}

impl HdrMode {
    pub const ALL: [HdrMode; 3] = [HdrMode::Off, HdrMode::Auto, HdrMode::On];
}

impl fmt::Display for HdrMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HdrMode::Off => "Off (SDR)",
            HdrMode::Auto => "Auto",
            HdrMode::On => "Always HDR10",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FramePacing {
    Constant,
    Variable,
}

/// Every encoder knob Cinder exposes. Presets are just named instances.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderProfile {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub pacing: FramePacing,
    pub codec: Codec,
    pub backend: EncoderBackend,
    /// Encoder speed/quality preset, e.g. `p5` for NVENC or `veryfast` for x264.
    /// Empty means the encoder default.
    pub encoder_preset: String,
    pub rate_control: RateControl,
    pub bitrate_kbps: u32,
    pub max_bitrate_kbps: u32,
    /// Quantiser for CQP, or quality level for constant-quality mode.
    pub qp: u8,
    pub keyframe_interval_s: f32,
    pub b_frames: u8,
    pub bit_depth: u8,
    pub color_range: ColorRange,
    pub color_space: ColorSpace,
    /// HDR10 output (needs 10-bit HEVC or AV1).
    pub hdr: HdrMode,
    /// Brightest highlight, in nits: written as the files' mastering and
    /// content light levels, and the level HDR screens are tone-mapped
    /// from when saving SDR.
    pub hdr_peak_nits: u16,
    pub audio_bitrate_kbps: u32,
    /// Extra `key=value` encoder options, one per line or comma separated.
    pub extra_options: String,
}

impl Default for EncoderProfile {
    fn default() -> Self {
        Preset::Balanced1080p60.profile()
    }
}

impl EncoderProfile {
    /// Parsed `extra_options`, skipping blank and malformed entries.
    pub fn extra_option_pairs(&self) -> Vec<(String, String)> {
        self.extra_options
            .split(['\n', ','])
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                let (k, v) = (k.trim(), v.trim());
                (!k.is_empty()).then(|| (k.to_owned(), v.to_owned()))
            })
            .collect()
    }

    /// A copy of a preset from before presets went by quality, never
    /// changed since.
    pub fn is_old_preset_rate(&self) -> bool {
        const OLD: [(u32, u32); 6] = [(8_000, 12_000), (20_000, 30_000), (28_000, 40_000), (45_000, 60_000), (80_000, 110_000), (90_000, 120_000)];
        self.rate_control == RateControl::Vbr && self.qp == 24 && OLD.contains(&(self.bitrate_kbps, self.max_bitrate_kbps))
    }

    /// Problems with this combination of settings, as user-facing sentences.
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.width == 0 || self.height == 0 || !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            problems.push("Width and height must be even numbers above zero.".into());
        }
        if self.width > 7680 || self.height > 4320 {
            problems.push("Resolution above 8K is not supported.".into());
        }
        if !(1..=240).contains(&self.fps) {
            problems.push("Frame rate must be between 1 and 240.".into());
        }
        if self.bit_depth == 10 && !self.codec.supports_10bit() {
            problems.push("10-bit needs HEVC or AV1; H.264 hardware encoders are 8-bit only.".into());
        }
        if self.bit_depth != 8 && self.bit_depth != 10 {
            problems.push("Bit depth must be 8 or 10.".into());
        }
        if self.hdr != HdrMode::Off && !self.hdr_capable() {
            problems.push("HDR needs 10-bit HEVC or AV1; until then files are saved in SDR.".into());
        }
        if !(100..=10_000).contains(&self.hdr_peak_nits) {
            problems.push("HDR peak brightness must be between 100 and 10000 nits.".into());
        }
        if self.rate_control != RateControl::Cqp && self.bitrate_kbps < 500 {
            problems.push("Bitrate below 500 kbps will look very poor.".into());
        }
        if self.rate_control == RateControl::Vbr && self.max_bitrate_kbps < self.bitrate_kbps {
            problems.push("Max bitrate must be at least the target bitrate.".into());
        }
        if !(0.25..=10.0).contains(&self.keyframe_interval_s) {
            problems.push("Keyframe interval must be between 0.25 and 10 seconds.".into());
        }
        problems
    }

    /// 10-bit with a codec that carries HDR10.
    pub fn hdr_capable(&self) -> bool {
        self.bit_depth == 10 && self.codec.supports_10bit()
    }

    /// The HDR mode that actually applies: `Off` unless the profile can
    /// carry HDR10.
    pub fn effective_hdr(&self) -> HdrMode {
        if self.hdr_capable() { self.hdr } else { HdrMode::Off }
    }

    /// Rough bytes per second of video plus audio, used to size the replay buffer.
    pub fn estimated_bytes_per_second(&self, audio_tracks: u32) -> u64 {
        let video_kbps = match self.rate_control {
            // By quality it is usually far less; this is what busy scenes take.
            RateControl::Cbr | RateControl::Vbr | RateControl::Quality => self.bitrate_kbps as u64,
            // A rough guess with nothing to hold it: scale with pixels per second.
            RateControl::Cqp => {
                let mpix_per_s = (self.width as u64 * self.height as u64 * self.fps as u64) / 1_000_000;
                (mpix_per_s * 120).clamp(4_000, 150_000)
            }
        };
        (video_kbps + self.audio_bitrate_kbps as u64 * audio_tracks as u64) * 1000 / 8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Balanced1080p60,
    /// 720p at 60: the least work for the PC, for older machines or when
    /// every frame of the game counts.
    Light720p60,
    /// 1440p at 60: sharp, at half the frames of the high-refresh preset.
    Sharp1440p60,
    High1440p120,
    Quality4k60,
    SmallFiles,
    /// High frame rate capture meant to be blended down for motion blur.
    MotionBlur,
    Custom,
}

impl Preset {
    pub const ALL: [Preset; 8] = [
        Preset::Light720p60,
        Preset::Balanced1080p60,
        Preset::Sharp1440p60,
        Preset::High1440p120,
        Preset::Quality4k60,
        Preset::SmallFiles,
        Preset::MotionBlur,
        Preset::Custom,
    ];

    pub fn profile(self) -> EncoderProfile {
        let base = EncoderProfile {
            width: 1920,
            height: 1080,
            fps: 60,
            pacing: FramePacing::Constant,
            codec: Codec::H264,
            backend: EncoderBackend::Auto,
            encoder_preset: String::new(),
            rate_control: RateControl::Quality,
            bitrate_kbps: 20_000,
            max_bitrate_kbps: 30_000,
            qp: 24,
            keyframe_interval_s: 1.0,
            b_frames: 0,
            bit_depth: 8,
            color_range: ColorRange::Limited,
            color_space: ColorSpace::Bt709,
            hdr: HdrMode::Off,
            hdr_peak_nits: 1000,
            audio_bitrate_kbps: 160,
            extra_options: String::new(),
        };
        match self {
            Preset::Balanced1080p60 | Preset::Custom => base,
            Preset::Light720p60 => EncoderProfile { width: 1280, height: 720, bitrate_kbps: 8_000, max_bitrate_kbps: 12_000, audio_bitrate_kbps: 128, ..base },
            Preset::Sharp1440p60 => EncoderProfile {
                width: 2560,
                height: 1440,
                codec: Codec::Hevc,
                bitrate_kbps: 28_000,
                max_bitrate_kbps: 40_000,
                ..base
            },
            Preset::High1440p120 => EncoderProfile {
                width: 2560,
                height: 1440,
                fps: 120,
                codec: Codec::Hevc,
                bitrate_kbps: 45_000,
                max_bitrate_kbps: 60_000,
                ..base
            },
            Preset::Quality4k60 => EncoderProfile {
                width: 3840,
                height: 2160,
                codec: Codec::Hevc,
                bit_depth: 10,
                bitrate_kbps: 80_000,
                max_bitrate_kbps: 110_000,
                ..base
            },
            Preset::SmallFiles => EncoderProfile { codec: Codec::Av1, qp: 30, bitrate_kbps: 10_000, max_bitrate_kbps: 15_000, ..base },
            Preset::MotionBlur => EncoderProfile {
                fps: 240,
                codec: Codec::Hevc,
                bitrate_kbps: 90_000,
                max_bitrate_kbps: 120_000,
                ..base
            },
        }
    }
}

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Preset::Balanced1080p60 => "1080p 60fps Balanced",
            Preset::Light720p60 => "720p 60fps Light",
            Preset::Sharp1440p60 => "1440p 60fps Sharp",
            Preset::High1440p120 => "1440p 120fps High",
            Preset::Quality4k60 => "4K 60fps Quality",
            Preset::SmallFiles => "1080p 60fps Small files",
            Preset::MotionBlur => "1080p 240fps For motion blur",
            Preset::Custom => "Custom",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_presets_are_valid() {
        for p in Preset::ALL {
            assert!(p.profile().validate().is_empty(), "{p} invalid: {:?}", p.profile().validate());
        }
    }

    #[test]
    fn rejects_10bit_h264() {
        let p = EncoderProfile { bit_depth: 10, codec: Codec::H264, ..Default::default() };
        assert_eq!(p.validate().len(), 1);
    }

    #[test]
    fn hdr_needs_ten_bit_hevc_or_av1() {
        let p = EncoderProfile { hdr: HdrMode::On, ..Default::default() };
        assert_eq!(p.effective_hdr(), HdrMode::Off);
        assert_eq!(p.validate().len(), 1);
        let p = EncoderProfile { hdr: HdrMode::Auto, bit_depth: 10, codec: Codec::Hevc, ..Default::default() };
        assert_eq!(p.effective_hdr(), HdrMode::Auto);
        assert!(p.validate().is_empty());
    }

    #[test]
    fn old_profiles_load_without_hdr_keys() {
        let p: EncoderProfile = toml::from_str("fps = 144\n").unwrap();
        assert_eq!((p.fps, p.hdr, p.hdr_peak_nits), (144, HdrMode::Off, 1000));
    }

    #[test]
    fn parses_extra_options() {
        let p = EncoderProfile { extra_options: "rc-lookahead=20, spatial_aq=1\nbad\n=x".into(), ..Default::default() };
        assert_eq!(
            p.extra_option_pairs(),
            vec![("rc-lookahead".into(), "20".into()), ("spatial_aq".into(), "1".into())]
        );
    }

    #[test]
    fn presets_go_by_quality() {
        for p in Preset::ALL {
            let p = p.profile();
            assert_eq!(p.rate_control, RateControl::Quality);
            assert!(p.max_bitrate_kbps > p.bitrate_kbps && !p.is_old_preset_rate());
        }
    }

    #[test]
    fn buffer_size_estimate() {
        // 20 Mbps video + 4 x 160 kbps audio = 20.64 Mbps = 2.58 MB/s
        assert_eq!(Preset::Balanced1080p60.profile().estimated_bytes_per_second(4), 2_580_000);
    }
}
