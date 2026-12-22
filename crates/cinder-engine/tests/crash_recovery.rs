//! A recording cut off by a crash is recovered at the next start.
//!
//! A child process (this test binary, running the ignored `crash_helper`)
//! records in real time the way the engine does, and is killed with
//! SIGKILL partway through: no trailer, no index, no clean-up. Recovery
//! then has to turn the `.part` it left into a proper file holding all but
//! the last moments.

#![allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]

use cinder_core::config::Container;
use cinder_core::preset::{Codec, EncoderBackend, EncoderProfile, Preset, RateControl};
use cinder_engine::media::audio_enc::AudioEncoder;
use cinder_engine::media::mux::{self, Muxer};
use cinder_engine::media::video_enc::VideoEncoder;
use cinder_engine::media::{self, ffmpeg, RawVideoFrame};
use cinder_engine::recovery::{self, Kind, Outcome, Unfinished};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

fn frame(w: u32, h: u32, n: u32, pts_us: i64) -> RawVideoFrame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for (i, px) in data.chunks_exact_mut(4).enumerate() {
        px[0] = ((i as u32 % w + n * 4) % 256) as u8;
        px[1] = ((i as u32 / w + n * 2) % 256) as u8;
        px[2] = 128;
    }
    RawVideoFrame::bgrx(w, h, (w * 4) as usize, data.into(), pts_us)
}

/// Record to `CINDER_CRASH_OUT` in real time until killed.
#[test]
#[ignore]
fn crash_helper() {
    let Some(out) = std::env::var_os("CINDER_CRASH_OUT") else { return };
    let container = if std::env::var("CINDER_CRASH_MP4").is_ok() { Container::Mp4 } else { Container::Mkv };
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
        keyframe_interval_s: 1.0,
        ..Preset::Balanced1080p60.profile()
    };
    let mut venc = VideoEncoder::open(&profile, EncoderBackend::Software, false).expect("x264");
    let mut game = AudioEncoder::open(1, "Game", 128, false).unwrap();
    let streams = vec![(0, venc.stream_info()), (1, game.stream_info())];
    let mut m = Muxer::create_recording(Path::new(&out), container, &streams).unwrap();
    let t0 = Instant::now();
    // Runs until the parent kills it.
    let mut n = 0u32;
    loop {
        let pts = n as i64 * 1_000_000 / 30;
        for p in venc.encode(&frame(320, 180, n, pts)).unwrap() {
            m.write(&p).unwrap();
            // Tell the parent how far the muxer has been given video.
            use std::io::Write;
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "handed {}", p.pts_us);
            let _ = out.flush();
        }
        let samples: Vec<f32> = (0..1600).flat_map(|i| {
            let v = (((n * 1600 + i) as f32 / 48_000.0) * 440.0 * std::f32::consts::TAU).sin() * 0.2;
            [v, v]
        }).collect();
        for p in game.push(&samples, pts).unwrap() {
            m.write(&p).unwrap();
        }
        // Real time, as from a screen.
        std::thread::sleep((t0 + Duration::from_micros(pts as u64 + 33_333)).saturating_duration_since(Instant::now()));
        n += 1;
    }
}

fn seconds_of_video(path: &Path) -> f64 {
    let mut ictx = ffmpeg::format::input(path).unwrap();
    let v = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
    let (index, tb) = (v.index(), f64::from(v.time_base()));
    let mut last = 0.0f64;
    for (s, p) in ictx.packets() {
        if s.index() == index {
            last = last.max(p.pts().unwrap_or(0) as f64 * tb);
        }
    }
    last
}

fn crash_and_recover(container: Container, ext: &str) {
    let dir = std::env::temp_dir().join(format!("cinder-crash-{}-{ext}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join(format!("Session.{ext}"));
    let part = mux::part_path(&path);

    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "crash_helper", "--ignored", "--nocapture"]).env("CINDER_CRASH_OUT", &part);
    if container == Container::Mp4 {
        cmd.env("CINDER_CRASH_MP4", "1");
    }
    let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().unwrap();
    let handed = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
    let h = handed.clone();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(v) = line.strip_prefix("handed ").and_then(|v| v.parse::<i64>().ok()) {
                h.fetch_max(v, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    // From the moment the file exists (the child's start-up is not
    // recording time), record for a while, then kill.
    let t = Instant::now();
    while !part.exists() {
        assert!(t.elapsed() < Duration::from_secs(20), "the child never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    let recorded = Duration::from_millis(4000);
    std::thread::sleep(recorded);
    child.kill().unwrap(); // SIGKILL: no trailer, no clean-up
    child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let handed = handed.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6;
    assert!(part.exists(), "the child wrote nothing");

    let in_part = seconds_of_video(&part);
    eprintln!("{ext}: the .part holds video to {in_part:.2} s");
    let u = Unfinished { note: dir.join("note.json"), path: path.clone(), container, kind: Kind::Session, game: None, started: SystemTime::now() };
    let Outcome::Recovered { path: saved, duration, .. } = recovery::recover(&u) else { panic!("not recovered") };
    assert_eq!(saved, path);
    assert!(!part.exists(), "the .part is removed once recovered");
    let video = seconds_of_video(&saved);
    eprintln!("{ext}: killed after {:.1} s; the muxer had video to {handed:.2} s; recovered {video:.2} s ({:.2} s by its index)", recorded.as_secs_f64(), duration.as_secs_f64());
    // At most about half a second of what reached the muxer is lost.
    assert!(video >= handed - 0.7, "only {video:.2} of {handed:.2} s recovered");
    assert!((duration.as_secs_f64() - video).abs() < 0.5, "the length is known again: {duration:?} vs {video}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn killed_mkv_recording_is_recovered() {
    crash_and_recover(Container::Mkv, "mkv");
}

#[test]
fn killed_mp4_recording_is_recovered() {
    crash_and_recover(Container::Mp4, "mp4");
}
