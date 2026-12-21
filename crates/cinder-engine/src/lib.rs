//! The capture engine. It runs on its own threads, owns capture and encoding,
//! and talks to the UI only through [`Command`]s and [`Event`]s, so it keeps
//! working when the window is closed.
//!
//! Backends ([`Backend`]):
//! - `Portal`: xdg-desktop-portal + PipeWire screen capture, PipeWire audio,
//!   VAAPI / NVENC / software encoding.
//! - `Simulated`: test pattern and tones through the same encoders, muxers
//!   and files. Used for development and tests without a GPU or desktop.

pub mod area;
pub mod audio;
pub mod dbus;
pub mod displays;
pub mod engine;
pub mod games;
pub mod live_preview;
pub mod gpu;
pub mod media;
pub mod protocol;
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

/// Start the engine. Events arrive on the returned receiver.
pub fn spawn(config: cinder_core::Config, backend: Backend) -> (EngineHandle, mpsc::UnboundedReceiver<Event>) {
    let (evt_tx, evt_rx) = mpsc::unbounded_channel();
    let tx = engine::start(config, backend, evt_tx);
    (EngineHandle { tx }, evt_rx)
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
