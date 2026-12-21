//! Quitting (or logging out) mid-recording finishes the file. On its own:
//! `shutdown_and_wait` works on the process's one engine.

use cinder_core::config::Container;
use cinder_core::Config;
use cinder_engine::{Backend, Command, Event, RecordingState};
use std::time::{Duration, Instant};

#[test]
fn quitting_mid_recording_finishes_the_file() {
    let mut c = Config::default();
    let root = std::env::temp_dir().join(format!("cinder-quit-{}", std::process::id()));
    c.storage.clips_dir = root.join("clips");
    c.storage.sessions_dir = root.join("sessions");
    c.storage.screenshots_dir = root.join("shots");
    c.games.detection_enabled = false;
    // MP4 is finished off the engine thread: quitting must wait for that too.
    c.capture.container = Container::Mp4;
    let (h, mut rx) = cinder_engine::spawn(c, Backend::Simulated);

    let deadline = Instant::now() + Duration::from_secs(10);
    h.send(Command::StartRecording);
    loop {
        assert!(Instant::now() < deadline, "recording never started");
        if let Ok(Event::Status(s)) = rx.try_recv()
            && s.recording == RecordingState::Recording
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(2000));

    // What the app does on quit, and on SIGTERM.
    assert!(cinder_engine::shutdown_and_wait(Duration::from_secs(20)), "files still being written after quitting");

    let mut saved = None;
    while let Ok(e) = rx.try_recv() {
        if let Event::RecordingSaved { path, .. } = e {
            saved = Some(path);
        }
    }
    let path = saved.expect("the recording was saved before quitting returned");
    assert_eq!(path.extension().unwrap(), "mp4");
    assert!(!cinder_engine::media::mux::part_path(&path).exists(), "no .part left");
    let secs = cinder_engine::media::mux::duration_secs(&path).unwrap();
    assert!(secs > 1.0, "{secs} s");
    let _ = std::fs::remove_dir_all(&root);
}
