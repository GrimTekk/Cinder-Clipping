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
    /// The screen is being shared and frames are on their way, with the
    /// shared stream's size in logical pixels when the portal says.
    Started(Option<(i32, i32)>),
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
    /// Ask the desktop for 10-bit frames when it can provide them (10-bit
    /// encoding is on). The source renegotiates when this changes.
    pub prefer_10bit: Arc<AtomicBool>,
    /// The frame rate being recorded (0: any). Frames past it are skipped
    /// before they are copied, and the desktop is asked for no more.
    pub max_fps: Arc<std::sync::atomic::AtomicU32>,
    /// Take the screen as a DMA-BUF and convert it on the GPU to this, when
    /// set (the VAAPI encoder is in use and the file is 8-bit SDR).
    pub gpu: Arc<Mutex<Option<GpuTarget>>>,
    /// Someone needs the next frame's pixels on the CPU (a screenshot).
    pub want_cpu: Arc<AtomicBool>,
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
    prefer_10bit: Arc<AtomicBool>,
    max_fps: Arc<std::sync::atomic::AtomicU32>,
    gpu: Arc<Mutex<Option<GpuTarget>>>,
    want_cpu: Arc<AtomicBool>,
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
        let prefer_10bit = Arc::new(AtomicBool::new(false));
        let max_fps = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let gpu = Arc::new(Mutex::new(None));
        let want_cpu = Arc::new(AtomicBool::new(false));
        let sink = FrameSink {
            gpu: gpu.clone(),
            want_cpu: want_cpu.clone(),
            mailbox: mailbox.clone(),
            events,
            stop: stop.clone(),
            active: active.clone(),
            pool,
            generation,
            prefer_10bit: prefer_10bit.clone(),
            max_fps: max_fps.clone(),
        };
        (Self { mailbox, stop, active, prefer_10bit, max_fps, gpu, want_cpu, idle_since: None }, sink)
    }

    /// Convert on the GPU to `target` (or stop doing so with `None`). The
    /// source renegotiates when this changes.
    pub fn set_gpu(&self, target: Option<GpuTarget>) {
        *self.gpu.lock().expect("gpu target poisoned") = target;
    }

    /// Ask for (or stop asking for) frames with their pixels on the CPU.
    pub fn want_cpu(&self, on: bool) {
        self.want_cpu.store(on, Ordering::Relaxed);
    }

    /// Record at most this many frames a second (0: no limit).
    pub fn set_max_fps(&self, fps: u32) {
        self.max_fps.store(fps, Ordering::Relaxed);
    }

    /// Prefer 10-bit frames from now on (the share stays open; the stream
    /// renegotiates its format).
    pub fn set_prefer_10bit(&self, on: bool) {
        self.prefer_10bit.store(on, Ordering::Relaxed);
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
        RawVideoFrame::bgrx(1, 1, 4, vec![v; 4].into(), 0)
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

/// What frames converted on the GPU are made into: the encoder's size and
/// range (always NV12, BT.709).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuTarget {
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
}

/// Decides which incoming frames are worth copying when the desktop sends
/// more than are recorded (a 144 Hz screen, recorded at 60): each kept frame
/// books the next slot one period on, so the average is the target rate and
/// none of the work is spent on frames that would be thrown away.
#[derive(Debug, Default)]
pub struct FrameGate {
    due: Option<std::time::Duration>,
}

impl FrameGate {
    /// Whether the frame arriving at `now` (since any fixed start) is kept.
    pub fn keep(&mut self, now: std::time::Duration, fps: u32) -> bool {
        if fps == 0 {
            return true;
        }
        let period = std::time::Duration::from_secs_f64(1.0 / fps as f64);
        // A little early still counts: frames jitter around their slot.
        let slack = std::time::Duration::from_micros(1500);
        match self.due {
            Some(due) if now + slack < due => false,
            Some(due) => {
                // Never let the schedule fall far behind (after a pause).
                self.due = Some((due + period).max(now.saturating_sub(period) + period));
                true
            }
            None => {
                self.due = Some(now + period);
                true
            }
        }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::FrameGate;
    use std::time::Duration;

    fn kept(hz: f64, fps: u32) -> usize {
        let mut g = FrameGate::default();
        (0..(hz as usize)).filter(|&i| g.keep(Duration::from_secs_f64(i as f64 / hz), fps)).count()
    }

    #[test]
    fn keeps_the_recorded_rate_from_faster_screens() {
        for (hz, fps) in [(144.0, 60), (165.0, 60), (240.0, 60), (120.0, 60), (144.0, 30)] {
            let n = kept(hz, fps) as i64;
            assert!((n - fps as i64).abs() <= 2, "{hz} Hz at {fps}: kept {n}");
        }
        // A screen at or below the target keeps every frame.
        assert_eq!(kept(60.0, 60), 60);
        assert_eq!(kept(30.0, 60), 30);
        assert_eq!(kept(144.0, 0), 144);
    }
}
