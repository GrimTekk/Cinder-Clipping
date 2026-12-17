//! The engine with the simulated backend: real encoders, real files.

use cinder_core::Config;
use cinder_engine::media::ffmpeg;
use cinder_engine::{Backend, Command, Event, RecordingState, ScreenshotKind};
use std::time::{Duration, Instant};

fn config(tag: &str) -> (Config, std::path::PathBuf) {
    let mut c = Config::default();
    let root = std::env::temp_dir().join(format!("cinder-engine-{tag}-{}", std::process::id()));
    c.storage.clips_dir = root.join("clips");
    c.storage.sessions_dir = root.join("sessions");
    c.storage.screenshots_dir = root.join("shots");
    c.games.detection_enabled = false;
    c.capture.replay_seconds = 15;
    c.capture.screenshot_to_clipboard = false;
    (c, root)
}

fn wait_for(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Event>, secs: u64, f: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(Event::Error(e)) => panic!("engine error: {e}"),
            Ok(e) if f(&e) => return e,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    panic!("timed out waiting for event");
}

fn streams(path: &std::path::Path) -> Vec<String> {
    let ictx = ffmpeg::format::input(path).unwrap();
    ictx.streams().map(|s| s.metadata().get("title").unwrap_or("").to_string()).collect()
}

#[test]
fn clip_recording_and_screenshot() {
    let (cfg, root) = config("all");
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);

    // Let the buffer fill a little.
    wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(2)));

    h.send(Command::SaveClip);
    let Event::ClipSaved { path, duration, bytes } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert_eq!(path.extension().unwrap(), "mkv");
    assert!(bytes > 10_000, "clip has real data ({bytes} bytes)");
    assert!(duration >= Duration::from_millis(1500));
    // Video + Master + Game; mic and comms are off by default.
    assert_eq!(streams(&path), vec!["Video", "Master", "Game"]);

    h.send(Command::StartRecording);
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.recording == RecordingState::Recording));
    std::thread::sleep(Duration::from_millis(1500));
    h.send(Command::TogglePause);
    std::thread::sleep(Duration::from_millis(500));
    h.send(Command::TogglePause);
    std::thread::sleep(Duration::from_millis(1500));
    h.send(Command::StopRecording);
    let Event::RecordingSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::RecordingSaved { .. })) else { unreachable!() };
    let ictx = ffmpeg::format::input(&path).unwrap();
    let secs = ictx.duration() as f64 / 1e6;
    assert!((1.5..4.0).contains(&secs), "recording length {secs}s should exclude the pause");

    h.send(Command::Screenshot(ScreenshotKind::Monitor));
    let Event::ScreenshotSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ScreenshotSaved { .. })) else { unreachable!() };
    assert_eq!(path.extension().unwrap(), "png");
    assert!(std::fs::metadata(&path).unwrap().len() > 1000);

    // Region: the simulated picker selects 320x180 in the middle of the frame.
    h.send(Command::Screenshot(ScreenshotKind::Region));
    let Event::ScreenshotSaved { path: region, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ScreenshotSaved { .. })) else { unreachable!() };
    let dims = image::image_dimensions(&region).unwrap();
    assert_eq!(dims, (320, 180));
    assert_ne!(region, path);

    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn mic_track_when_enabled() {
    let (mut cfg, root) = config("mic");
    cfg.audio.mic_enabled = true;
    cfg.audio.comms_enabled = true;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);
    wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(2)));
    h.send(Command::SaveClip);
    let Event::ClipSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert_eq!(streams(&path), vec!["Video", "Master", "Game", "Mic", "Comms"]);
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn buffer_spills_to_disk_and_clips_read_it_back() {
    let (mut cfg, root) = config("spill");
    // No RAM to speak of: everything but the newest second goes to disk.
    cfg.capture.replay_ram_limit_mb = 0;
    cfg.capture.replay_spill_to_disk = true;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);
    let Event::Status(s) = wait_for(&mut rx, 15, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(4) && s.buffer_disk_bytes > 0)) else { unreachable!() };
    assert!(s.buffer_disk_bytes > s.buffer_bytes, "most of the buffer is on disk: {} RAM, {} disk", s.buffer_bytes, s.buffer_disk_bytes);

    h.send(Command::SaveClip);
    let Event::ClipSaved { path, duration, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(duration >= Duration::from_millis(3500), "clip covers the spilled footage: {duration:?}");
    let ictx = ffmpeg::format::input(&path).unwrap();
    assert!(ictx.duration() as f64 / 1e6 >= 3.5);

    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}
