//! Video sources and the capture session.
//!
//! A source (the screen-share portal, or the test pattern) runs on its own
//! thread for as long as its [`CaptureSession`] lives, and drops each new
//! frame into a one-slot [`Mailbox`]. Consumers (the encoder, the live
//! preview, screenshots) read the newest frame from the mailbox whenever
//! they are ready. They never hold up the source, and they can be stopped
//! and restarted (say, when the encoder settings change) without touching
//! the session, so the desktop's screen-share prompt is not shown again.

pub mod pattern;
#[cfg(target_os = "linux")]
pub mod portal;

use crate::media::frame::BufPool;
use crate::media::RawVideoFrame;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Events from a source that the engine cares about besides frames.
#[derive(Debug, Clone)]
pub enum SourceEvent {
    /// The portal gave us a token to skip the picker next time.
    RestoreToken(String),
    /// The screen is being shared and frames are on their way.
    Started,
    /// The source failed or the user cancelled the picker.
    Failed(String),
    /// The user stopped sharing from the desktop.
    Ended,
}

/// The newest captured frame, shared by every consumer.
#[derive(Default)]
pub struct Mailbox {
    slot: Mutex<Option<Arc<RawVideoFrame>>>,
    /// Bumped on every new frame, so readers can tell new from repeated.
    seq: AtomicU64,
}

impl Mailbox {
    pub fn put(&self, frame: RawVideoFrame) {
        *self.slot.lock().expect("mailbox poisoned") = Some(Arc::new(frame));
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// The newest frame and its sequence number.
    pub fn latest(&self) -> Option<(u64, Arc<RawVideoFrame>)> {
        let seq = self.seq.load(Ordering::Acquire);
        self.slot.lock().expect("mailbox poisoned").clone().map(|f| (seq, f))
    }

    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Forget the held frame (frees its memory while capture is paused).
    pub fn clear(&self) {
        *self.slot.lock().expect("mailbox poisoned") = None;
    }
}

/// What a source thread gets: where frames go, where events go, and the
/// flags that pause or stop it.
#[derive(Clone)]
pub struct FrameSink {
    pub mailbox: Arc<Mailbox>,
    pub events: std::sync::mpsc::Sender<crate::engine::EngineMsg>,
    pub stop: Arc<AtomicBool>,
    /// False while nobody needs frames: the source idles (the portal pauses
    /// its PipeWire stream) but the session stays open.
    pub active: Arc<AtomicBool>,
    /// Recycled frame memory, so capture does not allocate per frame.
    pub pool: Arc<BufPool>,
    /// Which session this is, so late events from a replaced one are ignored.
    pub generation: u64,
}

impl FrameSink {
    pub fn push(&self, frame: RawVideoFrame) {
        self.mailbox.put(frame);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn event(&self, e: SourceEvent) {
        let _ = self.events.send(crate::engine::EngineMsg::Source(self.generation, e));
    }
}

/// An open screen-share session. Dropping it ends the share.
pub struct CaptureSession {
    pub mailbox: Arc<Mailbox>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    /// When the session last stopped being needed (for idle release).
    idle_since: Option<Instant>,
}

impl CaptureSession {
    /// A session and the sink its source thread fills.
    pub fn new(events: std::sync::mpsc::Sender<crate::engine::EngineMsg>, generation: u64) -> (Self, FrameSink) {
        let mailbox = Arc::new(Mailbox::default());
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(true));
        // Three buffers cover: the one in the mailbox, one being read by a
        // consumer, and the one the source is filling.
        let pool = BufPool::new(4);
        let sink = FrameSink { mailbox: mailbox.clone(), events, stop: stop.clone(), active: active.clone(), pool, generation };
        (Self { mailbox, stop, active, idle_since: None }, sink)
    }

    /// Resume or pause frame delivery without closing the session.
    pub fn set_active(&mut self, on: bool) {
        let was = self.active.swap(on, Ordering::Relaxed);
        if on {
            self.idle_since = None;
        } else {
            if was {
                self.idle_since = Some(Instant::now());
            }
            self.mailbox.clear();
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// How long the session has been paused, if it is.
    pub fn idle_for(&self) -> Option<std::time::Duration> {
        self.idle_since.map(|t| t.elapsed())
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: u8) -> RawVideoFrame {
        RawVideoFrame { width: 1, height: 1, stride: 4, data: vec![v; 4].into(), pts_us: 0 }
    }

    #[test]
    fn mailbox_keeps_only_the_newest_frame() {
        let m = Mailbox::default();
        assert!(m.latest().is_none());
        m.put(frame(1));
        m.put(frame(2));
        let (seq, f) = m.latest().unwrap();
        assert_eq!(seq, 2);
        assert_eq!(f.data[0], 2);
        m.clear();
        assert!(m.latest().is_none());
    }

    #[test]
    fn pausing_keeps_the_session() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let (mut s, sink) = CaptureSession::new(tx, 1);
        sink.push(frame(9));
        s.set_active(false);
        assert!(!sink.active() && !sink.stopped());
        assert!(s.mailbox.latest().is_none(), "paused sessions hold no frame");
        assert!(s.idle_for().is_some());
        s.set_active(true);
        assert!(sink.active() && s.idle_for().is_none());
        drop(s);
        assert!(sink.stopped());
    }
}
