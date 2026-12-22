//! The capture engine. It runs on its own threads, owns capture and encoding,
//! and talks to the UI only through [`Command`]s and [`Event`]s, so it keeps
//! working when the window is closed.
//!
//! Backends ([`Backend`]):
//! - `Portal`: xdg-desktop-portal + PipeWire screen capture, PipeWire audio,
//!   VAAPI / NVENC / software encoding.
//! - `Simulated`: test pattern and tones through the same encoders, muxers
//!   and files. Used for development and tests without a GPU or desktop.

// `as_chunks` is newer than the Rust version Cinder supports.
#![allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]

pub mod area;
pub mod audio;
pub mod dbus;
pub mod displays;
pub mod engine;
pub mod games;
pub mod link;
pub mod live_preview;
pub mod gpu;
pub mod media;
pub mod protocol;
pub mod recovery;
pub mod ring;
pub mod screenshot;
pub mod source;
pub mod windows;

pub use engine::Backend;
pub use protocol::{CaptureState, Command, EngineStatus, Event, Level, PlayingApp, PreviewSize, RecordingState, ScreenshotKind, TrackLevels};

use tokio::sync::mpsc;

/// Cheap, cloneable handle the UI uses to send commands.
#[derive(Clone)]
pub struct EngineHandle {
    tx: std::sync::mpsc::Sender<engine::EngineMsg>,
}

impl std::fmt::Debug for EngineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EngineHandle")
    }
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) {
        // The engine only goes away on shutdown, so a failed send is harmless.
        let _ = self.tx.send(engine::EngineMsg::Cmd(cmd));
    }
}

/// Start the engine. Events arrive on the returned receiver. Files left
/// unfinished by a crash are recovered in the background first (see
/// [`recovery`]).
pub fn spawn(config: cinder_core::Config, backend: Backend) -> (EngineHandle, mpsc::UnboundedReceiver<Event>) {
    let (evt_tx, evt_rx) = mpsc::unbounded_channel();
    recovery::recover_all_in_background(evt_tx.clone());
    let tx = engine::start(config, backend, evt_tx);
    let _ = ENGINE_TX.set(std::sync::Mutex::new(tx.clone()));
    (EngineHandle { tx }, evt_rx)
}

static ENGINE_TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<engine::EngineMsg>>> = std::sync::OnceLock::new();

/// Stop the engine and wait (up to `timeout`) until the recording in
/// progress and every file being written are finished, so quitting, logging
/// out or shutting down never cuts a file short. True if all finished.
pub fn shutdown_and_wait(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    media::share::abandon_all();
    link::close_all();
    if let Some(tx) = ENGINE_TX.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(engine::EngineMsg::Cmd(Command::Shutdown));
    }
    let engine_done = engine::wait_until_stopped(deadline.saturating_duration_since(std::time::Instant::now()));
    let writes_done = media::mux::wait_for_writes(deadline.saturating_duration_since(std::time::Instant::now()));
    engine_done && writes_done
}
pub use games::audio_aliases;

/// Run the calling thread at a lower priority than the game, so capture
/// work never takes the CPU from it when both want it (it still gets all
/// the idle time it needs). Linux applies nice values per thread.
pub fn yield_to_games() {
    #[cfg(target_os = "linux")]
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        if libc::setpriority(libc::PRIO_PROCESS, tid, 6) != 0 {
            tracing::debug!("could not lower {:?}'s priority", std::thread::current().name());
        }
    }
}
