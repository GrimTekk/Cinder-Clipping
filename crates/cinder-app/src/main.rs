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
    ipc::cleanup();
    result
}
