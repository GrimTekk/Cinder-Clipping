//! Cinder Capture: instant replays, recordings, screenshots and quick edits.

mod advice;
mod app;
mod autostart;
mod cache_sweep;
mod chat_copy;
mod doctor;
mod drag_out;
mod editor;
mod find;
mod hotkeys;
mod icons;
mod ipc;
mod keylog;
mod library;
mod links;
mod notify;
mod pictures;
#[cfg(test)]
mod qa_screens;
mod style;
mod titles;
mod transitions;
mod tray;
mod update;
mod video;
mod viewer;
mod views;
mod widgets;

use app::Cinder;

/// How long quitting waits for a recording or clip still being written.
const FINISH_WRITES: std::time::Duration = std::time::Duration::from_secs(20);

/// The write end of the pipe that wakes the signal thread.
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Logging out, shutting down or Ctrl C in a terminal finish the recording
/// in progress properly instead of cutting it off. A handler wakes a thread
/// that does it. (Blocking the signals and waiting for them would be
/// simpler, but every program Cinder starts would inherit the block.)
fn finish_on_signals() {
    extern "C" fn wake(sig: libc::c_int) {
        let byte = sig as u8;
        // Only async-signal-safe calls here.
        unsafe { libc::write(SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed), (&raw const byte).cast(), 1) };
    }
    let mut ends = [0; 2];
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    SIGNAL_PIPE.store(ends[1], std::sync::atomic::Ordering::Relaxed);
    let waiting = std::thread::Builder::new().name("cinder-signals".into()).spawn(move || {
        let mut sig = 0u8;
        while unsafe { libc::read(ends[0], (&raw mut sig).cast(), 1) } != 1 {
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return;
            }
        }
        tracing::info!("signal {sig}: finishing files and quitting");
        // Session managers give a few seconds before forcing; a recording
        // cut off even so is recovered at the next start.
        cinder_engine::shutdown_and_wait(std::time::Duration::from_secs(8));
        ipc::cleanup();
        std::process::exit(0);
    });
    if waiting.is_err() {
        return;
    }
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = wake as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaction(sig, &action, std::ptr::null_mut());
        }
    }
}

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,wgpu=warn,naga=warn".into()))
        .init();

    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("doctor") => std::process::exit(doctor::run(&args)),
        Some("--help" | "-h") => {
            println!("Usage: cinder [doctor [--record SECONDS]]\n\nWith no arguments, starts the app (or shows the running one).\nSet CINDER_SIM=1 to use the simulated capture backend.");
            return Ok(());
        }
        _ => {}
    }

    finish_on_signals();

    // Single instance: a second launch just brings the first one forward.
    if ipc::hand_off_to_running_instance() {
        tracing::info!("already running; asked the running instance to show its window");
        return Ok(());
    }

    cinder_engine::link::clean_up();
    chat_copy::keep_tidy();

    let mut daemon = iced::daemon(Cinder::boot, Cinder::update, Cinder::view);
    for font in style::FONT_FILES {
        daemon = daemon.font(font);
    }
    let result = daemon
        .default_font(style::SANS)
        .title(Cinder::title)
        .theme(Cinder::theme)
        .subscription(Cinder::subscription)
        .antialiasing(true)
        .run();
    // The window is gone; the recording in progress and any clip still
    // being written are finished before the process ends.
    if !cinder_engine::shutdown_and_wait(FINISH_WRITES) {
        tracing::warn!("quit before every file was finished; the next start recovers them");
    }
    ipc::cleanup();
    result
}

#[cfg(test)]
mod signal_tests {
    use cinder_core::Config;
    use cinder_engine::{Backend, Command, Event, RecordingState};
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    /// Not a test: records in a process of its own, for the one below.
    #[test]
    #[ignore = "run by logging_out_finishes_the_recording"]
    fn signal_helper() {
        let Some(root) = std::env::var_os("CINDER_SIGNAL_TEST").map(std::path::PathBuf::from) else { return };
        super::finish_on_signals();
        let mut c = Config::default();
        c.storage.sessions_dir = root.join("sessions");
        c.storage.clips_dir = root.join("clips");
        c.games.detection_enabled = false;
        let (h, mut rx) = cinder_engine::spawn(c, Backend::Simulated);
        h.send(Command::StartRecording);
        loop {
            if let Ok(Event::Status(s)) = rx.try_recv()
                && s.recording == RecordingState::Recording
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(1200));
        // What Cinder starts must still end on an ordinary quit signal.
        let mask = std::process::Command::new("grep").args(["-E", "Sig(Blk|Ign)", "/proc/self/status"]).output().unwrap();
        for line in String::from_utf8_lossy(&mask.stdout).lines() {
            let bits = u64::from_str_radix(line.split_whitespace().last().unwrap(), 16).unwrap();
            assert_eq!(bits & (1 << (libc::SIGTERM - 1) | 1 << (libc::SIGINT - 1)), 0, "{line}");
        }
        println!("\nrecording");
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn logging_out_finishes_the_recording() {
        let root = std::env::temp_dir().join(format!("cinder-signal-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // Everything it might write, its control socket included, in `root`.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "--exact", "signal_tests::signal_helper"])
            .envs(["CINDER_SIGNAL_TEST", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"].map(|k| (k, &root)))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.any(|l| l.unwrap() == "recording"), "the helper never recorded");
        let t = Instant::now();
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        let status = child.wait().unwrap();
        assert!(status.success(), "{status}");
        assert!(t.elapsed() < Duration::from_secs(8));
        let mut files = Vec::new();
        let mut dirs = vec![root.join("sessions")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() { dirs.push(e.path()) } else { files.push(e.path()) }
            }
        }
        assert_eq!(files.len(), 1, "{files:?}");
        assert!(files[0].extension().is_some_and(|e| e == "mkv"), "{files:?}");
        assert!(cinder_engine::media::mux::duration_secs(&files[0]).unwrap() > 0.8);
        let _ = std::fs::remove_dir_all(&root);
    }
}
