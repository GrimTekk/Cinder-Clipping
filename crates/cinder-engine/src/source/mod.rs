//! Video sources. Each runs on its own thread and hands frames to the encode
//! thread through a small bounded channel; if the encoder falls behind,
//! frames are dropped instead of queueing up latency.

pub mod pattern;
#[cfg(target_os = "linux")]
pub mod portal;

use crate::media::RawVideoFrame;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::Arc;

/// Events from a source that the engine cares about besides frames.
#[derive(Debug, Clone)]
pub enum SourceEvent {
    /// The portal gave us a token to skip the picker next time.
    RestoreToken(String),
    /// The source failed or the user cancelled the picker.
    Failed(String),
    /// The user stopped sharing from the desktop.
    Ended,
}

/// Shared by sources: where to put frames and whether to stop.
#[derive(Clone)]
pub struct FrameSink {
    pub frames: SyncSender<RawVideoFrame>,
    pub events: std::sync::mpsc::Sender<crate::engine::EngineMsg>,
    pub stop: Arc<AtomicBool>,
}

impl FrameSink {
    pub fn push(&self, frame: RawVideoFrame) {
        match self.frames.try_send(frame) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => self.stop.store(true, Ordering::Relaxed),
        }
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn event(&self, e: SourceEvent) {
        let _ = self.events.send(crate::engine::EngineMsg::Source(e));
    }
}
