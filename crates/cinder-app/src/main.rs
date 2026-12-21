//! Cinder Capture: instant replays, recordings, screenshots and quick edits.

mod app;
mod autostart;
mod doctor;
mod editor;
mod hotkeys;
mod icons;
mod ipc;
mod keylog;
mod library;
mod notify;
mod style;
mod tray;
mod update;
mod video;
mod viewer;
mod views;
mod widgets;

use app::Cinder;

/// How long quitting waits for a recording or clip still being written.
const FINISH_WRITES: std::time::Duration = std::time::Duration::from_secs(20);

/// Logging out, shutting down or Ctrl C in a terminal finish the recording
/// in progress properly instead of cutting it off. The signals are blocked
/// on every thread (threads inherit the mask, so this runs before any is
/// started) and taken by one that waits for them.
fn finish_on_signals() {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        if libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
            return;
        }
        let _ = std::thread::Builder::new().name("cinder-signals".into()).spawn(move || {
            let mut sig: libc::c_int = 0;
            if libc::sigwait(&set, &mut sig) == 0 {
                tracing::info!("signal {sig}: finishing files and quitting");
                // Session managers give a few seconds before forcing; a
                // recording cut off even so is recovered at the next start.
                cinder_engine::shutdown_and_wait(std::time::Duration::from_secs(8));
                ipc::cleanup();
                std::process::exit(0);
            }
        });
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
