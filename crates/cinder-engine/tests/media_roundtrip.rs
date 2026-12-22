//! End-to-end: encode real frames and audio, keep them in the ring, save a
//! clip by stream copy, and read the file back.

use cinder_core::config::Container;
use cinder_core::preset::{Codec, EncoderBackend, EncoderProfile, Preset, RateControl};
use cinder_engine::media::audio_enc::AudioEncoder;
use cinder_engine::media::video_enc::VideoEncoder;
use cinder_engine::media::{self, ffmpeg, mux, RawVideoFrame};
use cinder_engine::ring::PacketRing;

fn pattern(w: u32, h: u32, n: u32, pts_us: i64) -> RawVideoFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            data[i] = ((x + n * 4) % 256) as u8;
            data[i + 1] = ((y + n * 2) % 256) as u8;
            data[i + 2] = 128;
        }
    }
    RawVideoFrame::bgrx(w, h, (w * 4) as usize, data.into(), pts_us)
}

fn probe(path: &std::path::Path) -> (usize, f64, Vec<String>) {
    let ictx = ffmpeg::format::input(path).unwrap();
    let titles = ictx.streams().map(|s| s.metadata().get("title").unwrap_or("").to_string()).collect();
    (ictx.nb_streams() as usize, ictx.duration() as f64 / 1e6, titles)
}

#[test]
fn encode_buffer_save_and_remux() {
    media::init();
    let profile = EncoderProfile {
        width: 320,
        height: 180,
        fps: 30,
        codec: Codec::H264,
        backend: EncoderBackend::Software,
        rate_control: RateControl::Vbr,
        bitrate_kbps: 1500,
        max_bitrate_kbps: 2000,
        ..Preset::Balanced1080p60.profile()
    };
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software, false).expect("x264 available");
    let mut game = AudioEncoder::open(1, "Game", 128, false).unwrap();
    let mut mic = AudioEncoder::open(2, "Mic", 128, false).unwrap();

    let mut ring = PacketRing::new(3_000_000, u64::MAX);
    let fps = 30;
    for n in 0..(fps * 6) {
        let pts = n as i64 * 1_000_000 / fps as i64;
        for p in venc.encode(&pattern(640, 360, n, pts)).unwrap() {
            ring.push(p);
        }
        let samples: Vec<f32> = (0..1600)
            .flat_map(|i| {
                let t = (n as f32 * 1600.0 + i as f32) / 48_000.0;
                let v = (t * 440.0 * std::f32::consts::TAU).sin() * 0.2;
                [v, v]
            })
            .collect();
        for p in game.push(&samples, pts).unwrap() {
            ring.push(p);
        }
        for p in mic.push(&samples, pts).unwrap() {
            ring.push(p);
        }
    }
    assert!(ring.duration_us() >= 2_900_000, "ring holds ~3s, got {}", ring.duration_us());

    let streams = vec![(0, venc.stream_info()), (1, game.stream_info()), (2, mic.stream_info())];
    let clip = ring.snapshot(2_000_000);
    assert!(clip[0].keyframe && clip[0].stream == 0);

    let dir = std::env::temp_dir().join(format!("cinder-media-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let mkv = dir.join("clip.mkv");
    mux::write_clip(&mkv, Container::Mkv, &streams, &clip, 0).unwrap();
    let (n, dur, titles) = probe(&mkv);
    assert_eq!(n, 3);
    assert!((1.9..3.2).contains(&dur), "mkv duration {dur}");
    assert_eq!(titles, vec!["Video", "Game", "Mic"]);

    let mp4 = dir.join("clip.mp4");
    mux::write_clip(&mp4, Container::Mp4, &streams, &clip, 0).unwrap();
    assert_eq!(probe(&mp4).0, 3);

    // The converter: MKV -> MP4 by stream copy keeps every track.
    let converted = dir.join("converted.mp4");
    mux::remux(&mkv, &converted, Container::Mp4).unwrap();
    let (n, dur2, _) = probe(&converted);
    assert_eq!(n, 3);
    assert!((dur2 - dur).abs() < 0.2);

    // Share-ready MP4 keeps only video plus the first audio track.
    let share = dir.join("share.mp4");
    mux::convert(&mkv, &share, mux::ConvertTarget::Mp4Share).unwrap();
    assert_eq!(probe(&share).0, 2);
    let mov = dir.join("clip.mov");
    mux::convert(&mkv, &mov, mux::ConvertTarget::Mov).unwrap();
    assert_eq!(probe(&mov).0, 3);

    // Lossless trim: the start snaps back to the keyframe before it, the end
    // is cut where asked, and every track is kept.
    let full = dir.join("full.mkv");
    mux::write_clip(&full, Container::Mkv, &streams, &ring.snapshot(i64::MAX / 2), 0).unwrap();
    let full_dur = mux::duration_secs(&full).unwrap();
    let cut = dir.join("cut.mkv");
    mux::trim(&full, &cut, 0.7, full_dur - 0.6).unwrap();
    let (n, cut_dur, titles) = probe(&cut);
    assert_eq!(n, 3);
    assert_eq!(titles, vec!["Video", "Game", "Mic"]);
    assert!(cut_dur < full_dur - 0.4 && cut_dur > full_dur - 2.4, "cut {cut_dur} of {full_dur}");
    let cut_mp4 = dir.join("cut.mp4");
    mux::trim(&full, &cut_mp4, 0.0, 1.5).unwrap();
    let d = mux::duration_secs(&cut_mp4).unwrap();
    assert!((1.0..2.1).contains(&d), "mp4 cut {d}");

    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn probe_finds_software_encoder() {
    let results = cinder_engine::media::probe::probe_all();
    let x264 = results.iter().find(|r| r.ffmpeg_name == "libx264").unwrap();
    assert!(x264.ok, "{:?}", x264.error);
    // Hardware encoders must fail gracefully (no panic) on machines without them.
    assert!(results.iter().any(|r| r.backend == EncoderBackend::Vaapi));
}

#[test]
fn filmstrip_and_keyframes() {
    media::init();
    let profile = EncoderProfile {
        width: 320,
        height: 180,
        fps: 30,
        codec: Codec::H264,
        backend: EncoderBackend::Software,
        ..Preset::Balanced1080p60.profile()
    };
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software, false).unwrap();
    let mut packets = Vec::new();
    for n in 0..90 {
        packets.extend(venc.encode(&pattern(320, 180, n, n as i64 * 33_333)).unwrap());
    }
    packets.extend(venc.flush().unwrap());
    let dir = std::env::temp_dir().join(format!("cinder-thumbs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mkv");
    mux::write_clip(&path, Container::Mkv, &[(0, venc.stream_info())], &packets, 0).unwrap();

    let strip = cinder_engine::media::thumbs::filmstrip(&path, 6, 48).unwrap();
    assert!(strip.len() >= 3, "got {} stills", strip.len());
    for t in &strip {
        assert_eq!(t.height, 48);
        assert_eq!(t.width, 84); // 320x180 scaled to 48 tall, rounded to even
        assert_eq!(t.rgba.len(), (t.width * t.height * 4) as usize);
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn poster_and_info() {
    media::init();
    let profile = EncoderProfile { width: 320, height: 180, fps: 30, codec: Codec::H264, backend: EncoderBackend::Software, ..Preset::Balanced1080p60.profile() };
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software, false).unwrap();
    let mut packets = Vec::new();
    for n in 0..60 {
        packets.extend(venc.encode(&pattern(320, 180, n, n as i64 * 33_333)).unwrap());
    }
    packets.extend(venc.flush().unwrap());
    let dir = std::env::temp_dir().join(format!("cinder-poster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mkv");
    mux::write_clip(&path, Container::Mkv, &[(0, venc.stream_info())], &packets, 0).unwrap();
    let p = cinder_engine::media::thumbs::poster(&path, 90).unwrap();
    assert_eq!(p.height, 90);
    let i = cinder_engine::media::thumbs::info(&path).unwrap();
    assert_eq!((i.width, i.height, i.audio_tracks), (320, 180, 0));
    assert!((1.5..2.5).contains(&i.duration), "{}", i.duration);
    std::fs::remove_dir_all(dir).ok();
}

/// A 10-bit packed RGB frame (x:2 R:10 G:10 B:10), as some desktops share.
fn pattern10(w: u32, h: u32, n: u32, pts_us: i64, color: cinder_engine::media::color::SourceColor) -> RawVideoFrame {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = ((x * 3 + n) % 1024, (y * 5) % 1024, 600);
            data.extend_from_slice(&((r << 20) | (g << 10) | b).to_le_bytes());
        }
    }
    RawVideoFrame { width: w, height: h, stride: (w * 4) as usize, data: data.into(), pts_us, format: cinder_engine::media::color::FrameFormat::X2Rgb10, color, gpu: None }
}

fn encode_file(profile: &EncoderProfile, hdr: bool, frames: impl Fn(u32, i64) -> RawVideoFrame, name: &str) -> std::path::PathBuf {
    let mut venc = VideoEncoder::open(profile, EncoderBackend::Software, hdr).unwrap();
    assert_eq!(venc.is_hdr(), hdr);
    let mut packets = Vec::new();
    for n in 0..30 {
        let pts = n as i64 * 33_333;
        packets.extend(venc.encode(&frames(n, pts)).unwrap());
    }
    packets.extend(venc.flush().unwrap());
    let dir = std::env::temp_dir().join(format!("cinder-hdr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    mux::write_clip(&path, Container::Mkv, &[(0, venc.stream_info())], &packets, 0).unwrap();
    path
}

fn video_params(path: &std::path::Path) -> (ffmpeg::format::Pixel, ffmpeg::color::TransferCharacteristic, ffmpeg::color::Primaries) {
    let ictx = ffmpeg::format::input(path).unwrap();
    let st = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
    let dec = ffmpeg::codec::context::Context::from_parameters(st.parameters()).unwrap().decoder().video().unwrap();
    (dec.format(), dec.color_transfer_characteristic(), dec.color_primaries())
}

/// 10-bit HEVC HDR10 from SDR and from HDR screens, and SDR files from an
/// HDR screen (tone-mapped), all decode with the right tags.
#[test]
fn ten_bit_and_hdr_files() {
    use cinder_core::preset::HdrMode;
    use cinder_engine::media::color::SourceColor;
    media::init();
    if ffmpeg::encoder::find_by_name("libx265").is_none() {
        eprintln!("libx265 missing; skipping");
        return;
    }
    let hdr = EncoderProfile { width: 320, height: 180, fps: 30, codec: Codec::Hevc, bit_depth: 10, hdr: HdrMode::On, backend: EncoderBackend::Software, ..Preset::Balanced1080p60.profile() };
    // SDR screen, 8-bit, into HDR10.
    let p = encode_file(&hdr, true, |n, t| pattern(320, 180, n, t), "sdr-to-hdr.mkv");
    let (fmt, trc, prim) = video_params(&p);
    assert_eq!(fmt, ffmpeg::format::Pixel::YUV420P10LE);
    assert_eq!(trc, ffmpeg::color::TransferCharacteristic::SMPTE2084);
    assert_eq!(prim, ffmpeg::color::Primaries::BT2020);
    // HDR screen (10-bit PQ) into HDR10, scaled down on the way.
    let p = encode_file(&hdr, true, |n, t| pattern10(640, 360, n, t, SourceColor::Hdr10), "hdr-to-hdr.mkv");
    assert_eq!(video_params(&p).1, ffmpeg::color::TransferCharacteristic::SMPTE2084);
    // 10-bit SDR screen into 10-bit SDR.
    let ten = EncoderProfile { hdr: HdrMode::Off, ..hdr.clone() };
    let p = encode_file(&ten, false, |n, t| pattern10(320, 180, n, t, SourceColor::Sdr), "ten-bit-sdr.mkv");
    let (fmt, trc, _) = video_params(&p);
    assert_eq!(fmt, ffmpeg::format::Pixel::YUV420P10LE);
    assert_eq!(trc, ffmpeg::color::TransferCharacteristic::BT709);
    // HDR screen into an 8-bit H.264 SDR file: tone-mapped.
    let sdr = EncoderProfile { width: 320, height: 180, fps: 30, codec: Codec::H264, backend: EncoderBackend::Software, ..Preset::Balanced1080p60.profile() };
    let p = encode_file(&sdr, false, |n, t| pattern10(320, 180, n, t, SourceColor::Hdr10), "hdr-to-sdr.mkv");
    let (fmt, trc, prim) = video_params(&p);
    assert_eq!(fmt, ffmpeg::format::Pixel::YUV420P);
    assert_eq!((trc, prim), (ffmpeg::color::TransferCharacteristic::BT709, ffmpeg::color::Primaries::BT709));
    std::fs::remove_dir_all(p.parent().unwrap()).ok();
}

/// A keyframe is the largest frame there is: one an interval, never two
/// side by side, whatever the frame rate, on every encoder there is here.
#[test]
fn one_keyframe_an_interval() {
    media::init();
    let mut tried = Vec::new();
    for (backend, codec) in [(EncoderBackend::Software, Codec::H264), (EncoderBackend::Software, Codec::Hevc), (EncoderBackend::Vaapi, Codec::H264), (EncoderBackend::Vaapi, Codec::Hevc), (EncoderBackend::Nvenc, Codec::Hevc)] {
        for fps in [60, 120, 144] {
            // (As small as graphics cards take, and smaller on the CPU.)
            let (w, h) = if backend == EncoderBackend::Software { (160, 96) } else { (640, 384) };
            let profile = EncoderProfile { width: w, height: h, fps, codec, backend, ..Preset::Balanced1080p60.profile() };
            assert_eq!(profile.rate_control, RateControl::Quality);
            let mut enc = match VideoEncoder::open(&profile, backend, false) {
                Ok(e) => e,
                Err(e) if backend != EncoderBackend::Software => {
                    println!("no {backend:?} {codec:?}: {e}");
                    break;
                }
                Err(e) => panic!("{backend:?} {codec:?}: {e}"),
            };
            // As the capture loop counts: whole microseconds a frame.
            let step = 1_000_000 / fps as i64;
            let mut keys = Vec::new();
            for n in 0..fps * 7 / 2 {
                let at = n as i64 * step;
                keys.extend(enc.encode_tick(&pattern(w, h, n, at), at).unwrap().iter().filter(|p| p.keyframe).map(|p| p.pts_us));
            }
            keys.extend(enc.flush().unwrap().iter().filter(|p| p.keyframe).map(|p| p.pts_us));
            assert_eq!(keys, (0..4).map(|s| s * fps as i64 * step).collect::<Vec<_>>(), "{backend:?} {codec:?} at {fps}");
            tried.push((backend, codec, fps));
        }
    }
    println!("{tried:?}");
}
