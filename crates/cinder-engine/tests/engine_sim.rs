//! The engine with the simulated backend: real encoders, real files.

use cinder_core::Config;
use cinder_engine::media::ffmpeg;
use cinder_engine::{Backend, CaptureState, Command, Event, RecordingState, ScreenshotKind};
use std::time::{Duration, Instant};

fn config(tag: &str) -> (Config, std::path::PathBuf) {
    let mut c = Config::default();
    let root = std::env::temp_dir().join(format!("cinder-engine-{tag}-{}", std::process::id()));
    c.storage.clips_dir = root.join("clips");
    c.storage.sessions_dir = root.join("sessions");
    c.storage.screenshots_dir = root.join("shots");
    c.games.detection_enabled = false;
    // Three apps with a track each, as someone may have added.
    c.audio.app_tracks = vec!["discord".into(), "vesktop".into(), "spotify".into()];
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

    let pressed = Instant::now();
    h.send(Command::SaveClip);
    let Event::ClipSaving { path: saving } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaving { .. } | Event::ClipSaved { .. })) else { panic!("says so before it is saved") };
    println!("saving after {:?}", pressed.elapsed());
    let Event::ClipSaved { path, duration, bytes, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    println!("saved after {:?}", pressed.elapsed());
    assert_eq!(saving, path);
    assert_eq!(path.extension().unwrap(), "mkv");
    assert!(bytes > 10_000, "clip has real data ({bytes} bytes)");
    assert!(duration >= Duration::from_millis(1500));
    // Video + Master + Game + External; the mic is off by default.
    assert_eq!(streams(&path), vec!["Video", "Master", "Game", "Discord", "Vesktop", "Spotify"]);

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
    // Finished in place: nothing left as `.part`.
    assert!(!cinder_engine::media::mux::part_path(&path).exists(), "the .part is renamed into place");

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
    cfg.audio.app_tracks_enabled = true;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);
    wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(2)));
    h.send(Command::SaveClip);
    let Event::ClipSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert_eq!(streams(&path), vec!["Video", "Master", "Game", "Mic", "Discord", "Vesktop", "Spotify"]);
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

/// Changing which apps get a track during a recording changes nothing in
/// that file: the routing and the track layout switch together once it
/// stops, so an app's sound never lands on a track labelled for another.
#[test]
fn app_track_changes_wait_for_the_recording() {
    let (cfg, root) = config("apptracks");
    let (h, mut rx) = cinder_engine::spawn(cfg.clone(), Backend::Simulated);
    wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.capture == CaptureState::Live && s.buffered >= Duration::from_secs(1)));
    h.send(Command::StartRecording);
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.recording == RecordingState::Recording));

    let mut c = cfg.clone();
    c.audio.app_tracks = vec!["spotify".into()];
    h.send(Command::ApplyConfig(Box::new(c)));
    wait_for(&mut rx, 5, |e| matches!(e, Event::Deferred(_)));
    let Event::Status(s) = wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.audio_pending)) else { unreachable!() };
    assert_eq!(s.audio_tracks, ["Master", "Game", "Discord", "Vesktop", "Spotify"], "the running layout is unchanged");

    std::thread::sleep(Duration::from_millis(1200));
    h.send(Command::StopRecording);
    let Event::RecordingSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::RecordingSaved { .. })) else { unreachable!() };
    assert_eq!(streams(&path), vec!["Video", "Master", "Game", "Discord", "Vesktop", "Spotify"]);
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if !s.audio_pending && s.audio_tracks.len() == 3)) else { unreachable!() };
    assert_eq!(s.audio_tracks, ["Master", "Game", "Spotify"]);

    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// Settings changes restart only what they affect: the screen-share session
/// (and with it the desktop's share prompt) is never reopened.
#[test]
fn settings_changes_keep_the_capture_session() {
    let (cfg, root) = config("session");
    let (h, mut rx) = cinder_engine::spawn(cfg.clone(), Backend::Simulated);
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.capture == CaptureState::Live && s.buffered >= Duration::from_secs(2)))
    else {
        unreachable!()
    };
    let session = s.capture_session;
    assert_eq!(session, 1);

    // Microphone on: the mixer and audio capture restart, the buffer stays.
    let mut c = cfg.clone();
    c.audio.mic_enabled = true;
    h.send(Command::ApplyConfig(Box::new(c.clone())));
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(3))) else { unreachable!() };
    assert_eq!(s.capture_session, session, "turning the mic on must not reopen the share");
    h.send(Command::SaveClip);
    let Event::ClipSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert_eq!(streams(&path), vec!["Video", "Master", "Game", "Mic", "Discord", "Vesktop", "Spotify"]);

    // Mic processing and gain are live: nothing restarts at all.
    c.audio.mic_noise_suppression = !c.audio.mic_noise_suppression;
    c.audio.mic_gain_db = 6.0;
    h.send(Command::ApplyConfig(Box::new(c.clone())));

    // A new video bitrate restarts the encoder, which clears the buffer
    // (old packets can't join the new stream), but keeps the share.
    c.capture.preset = cinder_core::preset::Preset::Custom;
    c.capture.custom.bitrate_kbps = 1_500;
    h.send(Command::ApplyConfig(Box::new(c.clone())));
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.buffered < Duration::from_millis(900)));
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(1))) else { unreachable!() };
    assert_eq!(s.capture_session, session, "encoder changes must not reopen the share");

    // Replay off pauses the share; on again resumes the same one.
    h.send(Command::SetReplayEnabled(false));
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.capture == CaptureState::Paused));
    h.send(Command::SetReplayEnabled(true));
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.capture == CaptureState::Live && s.buffered >= Duration::from_secs(1)))
    else {
        unreachable!()
    };
    assert_eq!(s.capture_session, session, "resuming must not reopen the share");

    // Choosing a different screen is the one thing that does.
    h.send(Command::ReselectSource);
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.capture == CaptureState::Live && s.capture_session > session))
    else {
        unreachable!()
    };
    assert_eq!(s.capture_session, session + 1);

    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// The buffer is never longer than its limit, even with a long keyframe
/// interval in the profile.
#[test]
fn replay_buffer_never_overshoots_its_limit() {
    let (mut cfg, root) = config("window");
    cfg.capture.replay_seconds = 3;
    cfg.capture.preset = cinder_core::preset::Preset::Custom;
    cfg.capture.custom.keyframe_interval_s = 0.5;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);
    let deadline = Instant::now() + Duration::from_secs(7);
    let mut longest = Duration::ZERO;
    let (mut full_since, mut flips, mut memory) = (None, 0, 0);
    while Instant::now() < deadline {
        match rx.try_recv() {
            Ok(Event::Status(s)) => {
                longest = longest.max(s.buffered);
                memory = memory.max(s.app_memory);
                // Once full, it stays full: the window slides, it doesn't
                // empty and refill.
                match (full_since, s.buffer_full) {
                    (None, true) => full_since = Some(Instant::now()),
                    (Some(_), false) => flips += 1,
                    _ => {}
                }
            }
            Ok(Event::Error(e)) => panic!("engine error: {e}"),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(longest <= Duration::from_secs(3), "buffer reached {longest:?}");
    assert!(longest >= Duration::from_millis(2400), "buffer filled to {longest:?}");
    assert!(full_since.is_some(), "the buffer never reported full");
    assert_eq!(flips, 0, "full flipped back to filling");
    assert!(memory > 1 << 20, "memory reported as {memory}");
    h.send(Command::SaveClip);
    let Event::ClipSaved { duration, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(duration <= Duration::from_secs(3), "clip is {duration:?}");
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// Games-only capture keeps nothing while no game is running, and picks up
/// as soon as it is switched off (or a game shows up).
#[test]
fn games_only_waits_for_a_game() {
    let (mut cfg, root) = config("games-only");
    cfg.capture.games_only = true;
    let (h, mut rx) = cinder_engine::spawn(cfg.clone(), Backend::Simulated);
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.capture_paused.is_some())) else { unreachable!() };
    assert!(s.capture_paused.unwrap().contains("waiting for a game"));
    std::thread::sleep(Duration::from_millis(1500));
    let Event::Status(s) = wait_for(&mut rx, 5, |e| matches!(e, Event::Status(_))) else { unreachable!() };
    assert_eq!(s.buffered, Duration::ZERO, "nothing is buffered without a game");
    assert_eq!(s.capture, CaptureState::Paused, "the share sends no frames while paused");

    let mut c = cfg.clone();
    c.capture.games_only = false;
    h.send(Command::ApplyConfig(Box::new(c)));
    let Event::Status(s) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(1))) else { unreachable!() };
    assert!(s.capture_paused.is_none());
    assert_eq!(s.capture_session, 1, "pausing never reopens the share");
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// The audio sync offset moves the audio tracks against the picture in
/// saved files.
#[test]
fn sync_offset_moves_audio() {
    let (mut cfg, root) = config("sync");
    cfg.audio.sync_offset_ms = 300;
    let (h, mut rx) = cinder_engine::spawn(cfg, Backend::Simulated);
    wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(2)));
    h.send(Command::SaveClip);
    let Event::ClipSaved { path, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    let ictx = ffmpeg::format::input(&path).unwrap();
    let starts: Vec<f64> = ictx.streams().map(|s| s.start_time() as f64 * f64::from(s.time_base())).collect();
    assert!(starts[0].abs() < 0.05, "video starts the file: {starts:?}");
    for a in &starts[1..] {
        // Sound from just before the first frame now lands just after it.
        assert!((0.2..0.35).contains(a), "audio starts about 300 ms later: {starts:?}");
    }
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// A pause (games-only, or a blocked app in front) leaves no gap: the buffer
/// keeps what it had and continues from there, and the never-record delay
/// still lets a clip include everything up to the moment it is saved.
#[test]
fn paused_time_leaves_no_gap() {
    let (mut cfg, root) = config("gap");
    cfg.capture.replay_seconds = 30;
    cfg.capture.blocked_apps = vec!["some-private-app".into()];
    let (h, mut rx) = cinder_engine::spawn(cfg.clone(), Backend::Simulated);
    let Event::Status(before) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(2))) else { unreachable!() };

    let mut c = cfg.clone();
    c.capture.games_only = true;
    h.send(Command::ApplyConfig(Box::new(c.clone())));
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.capture_paused.is_some()));
    std::thread::sleep(Duration::from_secs(3));

    c.capture.games_only = false;
    h.send(Command::ApplyConfig(Box::new(c)));
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.capture_paused.is_none()));
    let Event::Status(after) = wait_for(&mut rx, 10, |e| matches!(e, Event::Status(s) if s.buffered >= before.buffered + Duration::from_secs(1))) else { unreachable!() };
    assert!(after.buffered < before.buffered + Duration::from_secs(3), "the 3 s pause is not in the buffer: {:?} -> {:?}", before.buffered, after.buffered);

    h.send(Command::SaveClip);
    let Event::ClipSaved { path, duration, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(duration >= after.buffered, "the clip includes the packets still waiting out the delay");
    let secs = ffmpeg::format::input(&path).unwrap().duration() as f64 / 1e6;
    assert!(secs < duration.as_secs_f64() + 1.0, "file is {secs}s for {duration:?}");
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}

/// Extra clip keys save their own length, and clearing after a save starts
/// the buffer over.
#[test]
fn clip_lengths_and_clearing() {
    let (mut cfg, root) = config("cliplen");
    cfg.capture.clip_seconds = Some(5);
    // Clearing is on by default; start without it to see both behaviours.
    cfg.capture.clear_after_save = false;
    let (h, mut rx) = cinder_engine::spawn(cfg.clone(), Backend::Simulated);
    wait_for(&mut rx, 20, |e| matches!(e, Event::Status(s) if s.buffered >= Duration::from_secs(11)));

    // The default clip length (5 s, plus up to one keyframe interval), not
    // the whole buffer.
    h.send(Command::SaveClip);
    let Event::ClipSaved { duration, buffer_cleared, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(duration <= Duration::from_millis(7600), "clip is {duration:?}");
    assert!(!buffer_cleared);

    // An extra clip key reaching further back.
    h.send(Command::SaveClipFor(15));
    let Event::ClipSaved { duration, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(duration >= Duration::from_secs(10), "clip is {duration:?}");

    // Clear after saving: the next status shows an (almost) empty buffer.
    cfg.capture.clear_after_save = true;
    h.send(Command::ApplyConfig(Box::new(cfg)));
    h.send(Command::SaveClip);
    let Event::ClipSaved { buffer_cleared, .. } = wait_for(&mut rx, 10, |e| matches!(e, Event::ClipSaved { .. })) else { unreachable!() };
    assert!(buffer_cleared);
    wait_for(&mut rx, 5, |e| matches!(e, Event::Status(s) if s.buffered < Duration::from_millis(1500) && !s.buffer_full));
    h.send(Command::Shutdown);
    std::fs::remove_dir_all(root).ok();
}
