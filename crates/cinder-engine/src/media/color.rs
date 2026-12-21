//! Pixel formats of captured frames, and the colour conversions between SDR
//! and HDR10.
//!
//! Screens are captured as 8-bit BGRx, or as packed 10-bit RGB when the
//! desktop offers it (see `source::portal`). A desktop may also say the
//! frames are HDR (PQ transfer, BT.2020 primaries). Everything that needs a
//! different form converts here:
//!
//! - HDR to SDR (8-bit files, the live preview, screenshots): tone mapping.
//!   PQ is decoded to light, gamut-mapped from BT.2020 to BT.709, and
//!   highlights are rolled off towards the configured peak: light up to 80 %
//!   of SDR reference white (203 nits, ITU-R BT.2408) passes unchanged, and
//!   above it an extended Reinhard shoulder takes the peak to white. The
//!   curve works on the largest channel, which keeps hues intact. Then
//!   sRGB-encoded.
//! - SDR to HDR10 (when files are always HDR): sRGB is decoded, widened to
//!   BT.2020 and placed at the 203-nit reference white, then PQ-encoded.
//!
//! The per-pixel curves are table lookups and large frames are split across
//! threads, so a 1080p frame converts in a few milliseconds.

use super::RawVideoFrame;
use super::ffmpeg::format::Pixel;
use std::sync::{Arc, Mutex, OnceLock};

/// How a captured frame's pixels are laid out. Every format is 4 bytes per
/// pixel, so cropping and copying rows work the same for all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameFormat {
    /// 8-bit B, G, R, then padding.
    #[default]
    Bgrx,
    /// 10-bit, one little-endian word per pixel: 2 bits padding, then R, G,
    /// B (DRM `XRGB2101010`, PipeWire `xRGB_210LE`).
    X2Rgb10,
    /// 10-bit, one little-endian word per pixel: 2 bits padding, then B, G,
    /// R (DRM `XBGR2101010`, PipeWire `xBGR_210LE`).
    X2Bgr10,
}

impl FrameFormat {
    pub fn ten_bit(self) -> bool {
        !matches!(self, FrameFormat::Bgrx)
    }

    /// The matching FFmpeg pixel format.
    pub fn pixel(self) -> Pixel {
        match self {
            FrameFormat::Bgrx => Pixel::BGRZ,
            FrameFormat::X2Rgb10 => Pixel::X2RGB10LE,
            FrameFormat::X2Bgr10 => Pixel::X2BGR10LE,
        }
    }

    /// (R, G, B) of one pixel, as 10-bit values (8-bit input is scaled up).
    #[inline]
    fn rgb10(self, px: &[u8]) -> (u32, u32, u32) {
        match self {
            FrameFormat::Bgrx => {
                let up = |v: u8| ((v as u32) << 2) | ((v as u32) >> 6);
                (up(px[2]), up(px[1]), up(px[0]))
            }
            FrameFormat::X2Rgb10 => {
                let w = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                ((w >> 20) & 0x3ff, (w >> 10) & 0x3ff, w & 0x3ff)
            }
            FrameFormat::X2Bgr10 => {
                let w = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                (w & 0x3ff, (w >> 10) & 0x3ff, (w >> 20) & 0x3ff)
            }
        }
    }
}

/// What the pixel values mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SourceColor {
    /// sRGB / BT.709: an ordinary desktop.
    #[default]
    Sdr,
    /// HDR10: PQ transfer, BT.2020 primaries.
    Hdr10,
}

/// The peak the live preview tone-maps from (it is only a preview).
pub const PREVIEW_PEAK_NITS: f32 = 1000.0;

/// SDR reference white in nits (ITU-R BT.2408): where SDR white sits inside
/// an HDR picture, and the level HDR is tone-mapped around.
pub const SDR_WHITE_NITS: f32 = 203.0;

// SMPTE ST 2084 (PQ) constants.
const M1: f64 = 2610.0 / 16384.0;
const M2: f64 = 2523.0 / 4096.0 * 128.0;
const C1: f64 = 3424.0 / 4096.0;
const C2: f64 = 2413.0 / 4096.0 * 32.0;
const C3: f64 = 2392.0 / 4096.0 * 32.0;

/// PQ code value (0..1) to light in nits.
pub fn pq_to_nits(e: f64) -> f64 {
    let p = e.clamp(0.0, 1.0).powf(1.0 / M2);
    10_000.0 * ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1)
}

/// Light in nits to a PQ code value (0..1).
pub fn nits_to_pq(nits: f64) -> f64 {
    let y = (nits / 10_000.0).clamp(0.0, 1.0).powf(M1);
    ((C1 + C2 * y) / (1.0 + C3 * y)).powf(M2)
}

pub fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(l: f64) -> f64 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

/// Linear BT.2020 to linear BT.709 (ITU-R BT.2087).
const BT2020_TO_709: [[f32; 3]; 3] = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];
/// Linear BT.709 to linear BT.2020 (ITU-R BT.2087).
const BT709_TO_2020: [[f32; 3]; 3] = [[0.6274, 0.3293, 0.0433], [0.0691, 0.9195, 0.0114], [0.0164, 0.0880, 0.8956]];

#[inline]
fn mat(m: &[[f32; 3]; 3], (r, g, b): (f32, f32, f32)) -> (f32, f32, f32) {
    (m[0][0] * r + m[0][1] * g + m[0][2] * b, m[1][0] * r + m[1][1] * g + m[1][2] * b, m[2][0] * r + m[2][1] * g + m[2][2] * b)
}

/// Light (relative to SDR white) below this passes tone mapping unchanged.
const KNEE: f32 = 0.8;

/// Above the knee: an extended Reinhard curve that leaves the knee with
/// slope 1 and reaches 1.0 at the peak (`white2` is the peak, in units of
/// the output headroom, squared).
#[inline]
fn shoulder(m: f32, white2: f32) -> f32 {
    let x = (m - KNEE) / (1.0 - KNEE);
    KNEE + (1.0 - KNEE) * (x * (1.0 + x / white2) / (1.0 + x)).min(1.0)
}

/// Entries in the tables indexed by linear light in 0..1.
const LIN_STEPS: usize = 16_384;

/// Lookup tables for one peak brightness.
struct Tables {
    /// 10-bit PQ code -> light relative to SDR white (1.0 = 203 nits).
    pq_rel: Vec<f32>,
    /// 10-bit sRGB code -> linear 0..1.
    srgb_lin: Vec<f32>,
    /// Linear 0..1 (scaled to LIN_STEPS) -> 8-bit sRGB.
    lin_srgb8: Vec<u8>,
    /// Linear 0..1 relative to SDR white -> 10-bit PQ code.
    lin_pq10: Vec<u16>,
    /// The shoulder's white point, in units of its own input range, squared.
    white2: f32,
}

impl Tables {
    fn new(peak_nits: f32) -> Self {
        let sdr = SDR_WHITE_NITS as f64;
        let pq_rel = (0..1024).map(|c| (pq_to_nits(c as f64 / 1023.0) / sdr) as f32).collect();
        let srgb_lin = (0..1024).map(|c| srgb_to_linear(c as f64 / 1023.0) as f32).collect();
        let lin_srgb8 = (0..=LIN_STEPS).map(|i| (linear_to_srgb(i as f64 / LIN_STEPS as f64) * 255.0).round() as u8).collect();
        let lin_pq10 = (0..=LIN_STEPS).map(|i| (nits_to_pq(i as f64 / LIN_STEPS as f64 * sdr) * 1023.0).round() as u16).collect();
        // Peak relative to SDR white, then in shoulder units.
        let peak = (peak_nits.max(SDR_WHITE_NITS) / SDR_WHITE_NITS).max(KNEE + 0.01);
        let white = (peak - KNEE) / (1.0 - KNEE);
        Self { pq_rel, srgb_lin, lin_srgb8, lin_pq10, white2: white * white }
    }

    fn get(peak_nits: f32) -> Arc<Tables> {
        type Cache = Mutex<Option<(u32, Arc<Tables>)>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let key = peak_nits.round().max(1.0) as u32;
        let mut slot = CACHE.get_or_init(|| Mutex::new(None)).lock().expect("colour tables poisoned");
        match &*slot {
            Some((k, t)) if *k == key => t.clone(),
            _ => {
                let t = Arc::new(Tables::new(key as f32));
                *slot = Some((key, t.clone()));
                t
            }
        }
    }

    #[inline]
    fn lin_index(v: f32) -> usize {
        ((v.clamp(0.0, 1.0) * LIN_STEPS as f32) + 0.5) as usize
    }

    /// One HDR10 pixel to 8-bit sRGB.
    #[inline]
    fn tonemap(&self, (r, g, b): (u32, u32, u32)) -> (u8, u8, u8) {
        let rgb = mat(&BT2020_TO_709, (self.pq_rel[r as usize], self.pq_rel[g as usize], self.pq_rel[b as usize]));
        let (r, g, b) = (rgb.0.max(0.0), rgb.1.max(0.0), rgb.2.max(0.0));
        let m = r.max(g).max(b);
        let scale = if m > KNEE { shoulder(m, self.white2) / m } else { 1.0 };
        let idx = |v: f32| self.lin_srgb8[Self::lin_index(v * scale)];
        (idx(r), idx(g), idx(b))
    }

    /// One SDR pixel (10-bit sRGB codes) to 10-bit PQ codes in BT.2020.
    #[inline]
    fn to_pq(&self, (r, g, b): (u32, u32, u32)) -> (u32, u32, u32) {
        let rgb = mat(&BT709_TO_2020, (self.srgb_lin[r as usize], self.srgb_lin[g as usize], self.srgb_lin[b as usize]));
        let idx = |v: f32| self.lin_pq10[Self::lin_index(v)] as u32;
        (idx(rgb.0), idx(rgb.1), idx(rgb.2))
    }
}

/// Run `f(first_row, rows)` over horizontal bands of a frame, on several
/// threads when the frame is big enough for that to pay off.
fn bands(height: usize, row_bytes: usize, out: &mut [u8], f: impl Fn(usize, &mut [u8]) + Sync) {
    let threads = if height * row_bytes >= 1 << 20 { std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8) } else { 1 };
    if threads <= 1 {
        f(0, out);
        return;
    }
    let per = height.div_ceil(threads);
    std::thread::scope(|s| {
        for (i, chunk) in out.chunks_mut(per * row_bytes).enumerate() {
            let f = &f;
            s.spawn(move || f(i * per, chunk));
        }
    });
}

/// The frame as 8-bit SDR BGRx (tone-mapped from HDR when needed). A frame
/// that already is one is returned as is.
pub fn to_bgrx8(frame: &RawVideoFrame, peak_nits: f32) -> std::borrow::Cow<'_, RawVideoFrame> {
    if frame.format == FrameFormat::Bgrx && frame.color == SourceColor::Sdr {
        return std::borrow::Cow::Borrowed(frame);
    }
    let (w, h) = (frame.width as usize, frame.height as usize);
    let row = w * 4;
    let mut out = vec![0u8; row * h];
    let tables = (frame.color == SourceColor::Hdr10).then(|| Tables::get(peak_nits));
    let fmt = frame.format;
    bands(h, row, &mut out, |y0, dst| {
        for (dy, drow) in dst.chunks_exact_mut(row).enumerate() {
            let y = y0 + dy;
            let src = &frame.data[y * frame.stride..y * frame.stride + row];
            for (s, d) in src.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                let px = fmt.rgb10(s);
                let (r, g, b) = match &tables {
                    Some(t) => t.tonemap(px),
                    None => {
                        let down = |v: u32| ((v + 2) >> 2).min(255) as u8;
                        (down(px.0), down(px.1), down(px.2))
                    }
                };
                d.copy_from_slice(&[b, g, r, 255]);
            }
        }
    });
    std::borrow::Cow::Owned(RawVideoFrame {
        width: frame.width,
        height: frame.height,
        stride: row,
        data: out.into(),
        pts_us: frame.pts_us,
        format: FrameFormat::Bgrx,
        color: SourceColor::Sdr,
        gpu: None,
    })
}

/// An SDR frame as HDR10 (packed 10-bit RGB, PQ, BT.2020), with SDR white at
/// the 203-nit reference level. HDR frames are returned as they are.
pub fn to_hdr10(frame: &RawVideoFrame) -> std::borrow::Cow<'_, RawVideoFrame> {
    if frame.color == SourceColor::Hdr10 {
        return std::borrow::Cow::Borrowed(frame);
    }
    let (w, h) = (frame.width as usize, frame.height as usize);
    let row = w * 4;
    let mut out = vec![0u8; row * h];
    let t = Tables::get(1000.0);
    let fmt = frame.format;
    bands(h, row, &mut out, |y0, dst| {
        for (dy, drow) in dst.chunks_exact_mut(row).enumerate() {
            let y = y0 + dy;
            let src = &frame.data[y * frame.stride..y * frame.stride + row];
            for (s, d) in src.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                let (r, g, b) = t.to_pq(fmt.rgb10(s));
                d.copy_from_slice(&((3 << 30) | (r << 20) | (g << 10) | b).to_le_bytes());
            }
        }
    });
    std::borrow::Cow::Owned(RawVideoFrame {
        width: frame.width,
        height: frame.height,
        stride: row,
        data: out.into(),
        pts_us: frame.pts_us,
        format: FrameFormat::X2Rgb10,
        color: SourceColor::Hdr10,
        gpu: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(format: FrameFormat, color: SourceColor, px: [u8; 4]) -> RawVideoFrame {
        RawVideoFrame { width: 1, height: 1, stride: 4, data: px.to_vec().into(), pts_us: 0, format, color, gpu: None }
    }

    fn word(r: u32, g: u32, b: u32) -> [u8; 4] {
        ((r << 20) | (g << 10) | b).to_le_bytes()
    }

    #[test]
    fn pq_round_trips() {
        for nits in [0.0, 0.5, 100.0, 203.0, 1000.0, 4000.0, 10_000.0] {
            assert!((pq_to_nits(nits_to_pq(nits)) - nits).abs() < 1e-6 * nits.max(1.0), "{nits}");
        }
        // Reference points from BT.2100.
        assert!((nits_to_pq(203.0) - 0.58).abs() < 0.005);
        assert!((nits_to_pq(1000.0) - 0.7518).abs() < 0.001);
    }

    #[test]
    fn eight_bit_sdr_is_untouched() {
        let f = frame(FrameFormat::Bgrx, SourceColor::Sdr, [1, 2, 3, 4]);
        assert!(matches!(to_bgrx8(&f, 1000.0), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn ten_bit_sdr_scales_down() {
        let f = frame(FrameFormat::X2Rgb10, SourceColor::Sdr, word(1023, 512, 0));
        let out = to_bgrx8(&f, 1000.0);
        assert_eq!(&out.data[..4], &[0, 128, 255, 255]);
        let f = frame(FrameFormat::X2Bgr10, SourceColor::Sdr, word(0, 512, 1023));
        assert_eq!(&to_bgrx8(&f, 1000.0).data[..4], &[0, 128, 255, 255], "xBGR puts red in the low bits");
    }

    #[test]
    fn tone_mapping_keeps_reference_white_bright_and_greys_grey() {
        let code = (nits_to_pq(SDR_WHITE_NITS as f64) * 1023.0).round() as u32;
        let out = to_bgrx8(&frame(FrameFormat::X2Rgb10, SourceColor::Hdr10, word(code, code, code)), 1000.0).into_owned();
        let (b, g, r) = (out.data[0], out.data[1], out.data[2]);
        assert!(r == g && g == b, "grey stays grey");
        assert!(r > 235, "reference white stays near white, got {r}");
        // The peak lands on full white, brighter content clips there.
        let peak = (nits_to_pq(1000.0) * 1023.0).round() as u32;
        let out = to_bgrx8(&frame(FrameFormat::X2Rgb10, SourceColor::Hdr10, word(peak, peak, peak)), 1000.0).into_owned();
        assert!(out.data[2] >= 254);
        let black = to_bgrx8(&frame(FrameFormat::X2Rgb10, SourceColor::Hdr10, word(0, 0, 0)), 1000.0).into_owned();
        assert_eq!(&black.data[..3], &[0, 0, 0]);
    }

    #[test]
    fn tone_mapping_keeps_hue() {
        // A saturated HDR red stays red, not pink or orange.
        let hi = (nits_to_pq(800.0) * 1023.0).round() as u32;
        let lo = (nits_to_pq(5.0) * 1023.0).round() as u32;
        let out = to_bgrx8(&frame(FrameFormat::X2Rgb10, SourceColor::Hdr10, word(hi, lo, lo)), 1000.0).into_owned();
        let (b, g, r) = (out.data[0], out.data[1], out.data[2]);
        assert!(r > 200 && g < 80 && b < 80, "{r} {g} {b}");
    }

    #[test]
    fn shoulder_is_smooth_and_reaches_white_at_the_peak() {
        let peak = 1000.0 / SDR_WHITE_NITS;
        let w = (peak - KNEE) / (1.0 - KNEE);
        let w2 = w * w;
        assert!((shoulder(KNEE + 1e-4, w2) - (KNEE + 1e-4)).abs() < 1e-3, "slope 1 at the knee");
        assert!((shoulder(peak, w2) - 1.0).abs() < 1e-4);
        assert_eq!(shoulder(peak * 4.0, w2), 1.0);
        let mut last = KNEE;
        for i in 1..100 {
            let v = shoulder(KNEE + i as f32 * (peak - KNEE) / 100.0, w2);
            assert!(v > last, "monotonic");
            last = v;
        }
    }

    #[test]
    fn sdr_white_lands_on_hdr_reference_white() {
        let out = to_hdr10(&frame(FrameFormat::Bgrx, SourceColor::Sdr, [255, 255, 255, 255])).into_owned();
        assert_eq!(out.format, FrameFormat::X2Rgb10);
        let w = u32::from_le_bytes([out.data[0], out.data[1], out.data[2], out.data[3]]);
        let want = (nits_to_pq(SDR_WHITE_NITS as f64) * 1023.0).round() as i64;
        for c in [(w >> 20) & 0x3ff, (w >> 10) & 0x3ff, w & 0x3ff] {
            assert!((c as i64 - want).abs() <= 2, "{c} vs {want}");
        }
    }

    #[test]
    fn big_frames_convert_in_bands() {
        let (w, h) = (1024u32, 300u32);
        let data: Vec<u8> = (0..w * h).flat_map(|i| word(i % 1024, 0, 0)).collect();
        let f = RawVideoFrame { width: w, height: h, stride: (w * 4) as usize, data: data.into(), pts_us: 7, format: FrameFormat::X2Rgb10, color: SourceColor::Sdr, gpu: None };
        let out = to_bgrx8(&f, 1000.0).into_owned();
        assert_eq!(out.pts_us, 7);
        // The last row converted like the first.
        let last = ((h - 1) * w * 4) as usize;
        assert_eq!(&out.data[4..8], &out.data[last + 4..last + 8]);
        assert_eq!(out.data[last + 1023 * 4 + 2], 255);
    }
}
