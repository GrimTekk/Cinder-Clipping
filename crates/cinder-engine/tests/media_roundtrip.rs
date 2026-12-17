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
    RawVideoFrame { width: w, height: h, stride: (w * 4) as usize, data: data.into(), pts_us }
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
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software).expect("x264 available");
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
    mux::write_clip(&mkv, Container::Mkv, &streams, &clip).unwrap();
    let (n, dur, titles) = probe(&mkv);
    assert_eq!(n, 3);
    assert!((1.9..3.2).contains(&dur), "mkv duration {dur}");
    assert_eq!(titles, vec!["Video", "Game", "Mic"]);

    let mp4 = dir.join("clip.mp4");
    mux::write_clip(&mp4, Container::Mp4, &streams, &clip).unwrap();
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
    mux::write_clip(&full, Container::Mkv, &streams, &ring.snapshot(i64::MAX / 2)).unwrap();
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
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software).unwrap();
    let mut packets = Vec::new();
    for n in 0..90 {
        packets.extend(venc.encode(&pattern(320, 180, n, n as i64 * 33_333)).unwrap());
    }
    packets.extend(venc.flush().unwrap());
    let dir = std::env::temp_dir().join(format!("cinder-thumbs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mkv");
    mux::write_clip(&path, Container::Mkv, &[(0, venc.stream_info())], &packets).unwrap();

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
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software).unwrap();
    let mut packets = Vec::new();
    for n in 0..60 {
        packets.extend(venc.encode(&pattern(320, 180, n, n as i64 * 33_333)).unwrap());
    }
    packets.extend(venc.flush().unwrap());
    let dir = std::env::temp_dir().join(format!("cinder-poster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.mkv");
    mux::write_clip(&path, Container::Mkv, &[(0, venc.stream_info())], &packets).unwrap();
    let p = cinder_engine::media::thumbs::poster(&path, 90).unwrap();
    assert_eq!(p.height, 90);
    let i = cinder_engine::media::thumbs::info(&path).unwrap();
    assert_eq!((i.width, i.height, i.audio_tracks), (320, 180, 0));
    assert!((1.5..2.5).contains(&i.duration), "{}", i.duration);
    std::fs::remove_dir_all(dir).ok();
}
