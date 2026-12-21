//! Notes keys and mouse buttons for the keystroke overlay.
//!
//! Only while the overlay is switched on: input devices are read directly
//! (like the "reads the keyboard directly" shortcut method, with the same
//! permission), events are kept in memory for as long as the replay buffer
//! reaches back, and only the part inside a saved clip is written, next to
//! it. Nothing is noted while capture is paused (games-only, or an app on
//! the never-record list in front).

use cinder_core::overlay::{KeyEvent, KeyTrack};
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

const EV_KEY: u16 = 1;
const RESCAN: Duration = Duration::from_secs(3);

/// What has been noted: (when, code, down).
static LOG: LazyLock<Mutex<VecDeque<(SystemTime, u16, bool)>>> = LazyLock::new(Default::default);
/// How far back to keep, in seconds.
static KEEP: AtomicU32 = AtomicU32::new(600);
/// Capture is paused: note nothing.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// The running reader, if any.
pub struct Logger {
    stop: Arc<AtomicBool>,
}

impl Drop for Logger {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        LOG.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Start noting keys; stops (and forgets everything) when dropped.
pub fn start() -> Logger {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::Builder::new().name("cinder-keylog".into()).spawn(move || run(s)).expect("spawn key logger");
    Logger { stop }
}

pub fn set_keep(secs: u32) {
    KEEP.store(secs.clamp(30, 4 * 3600), Ordering::Relaxed);
}

pub fn set_paused(p: bool) {
    PAUSED.store(p, Ordering::Relaxed);
}

/// The keys between `start` and `start + len`, timed from `start`.
pub fn track(start: SystemTime, len: Duration) -> KeyTrack {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let secs = |t: SystemTime| match t.duration_since(start) {
        Ok(d) => d.as_secs_f32(),
        Err(e) => -e.duration().as_secs_f32(),
    };
    let all = KeyTrack { events: log.iter().map(|&(t, code, down)| KeyEvent { t: secs(t), code, down }).collect() };
    all.slice(0.0, len.as_secs_f32())
}

/// Write a saved file's keys next to it (nothing when there are none).
pub fn save_for(path: &std::path::Path, start: SystemTime, len: Duration) {
    let t = track(start, len);
    if !t.events.is_empty()
        && let Err(e) = t.save(path)
    {
        tracing::warn!("could not save keys for {}: {e}", path.display());
    }
}

fn note(code: u16, down: bool) {
    if PAUSED.load(Ordering::Relaxed) {
        return;
    }
    let now = SystemTime::now();
    let keep = Duration::from_secs(KEEP.load(Ordering::Relaxed) as u64 + 30);
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    log.push_back((now, code, down));
    while log.front().is_some_and(|(t, ..)| now.duration_since(*t).unwrap_or_default() > keep) || log.len() > 500_000 {
        log.pop_front();
    }
}

/// Keyboards (they have the letters) and mice (they have a left button).
fn open(path: &std::path::Path) -> Option<OwnedFd> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut bits = [0u8; 96];
    let n = unsafe { libc::ioctl(fd.as_raw_fd(), crate::hotkeys::evdev::eviocgbit_key(bits.len()) as _, bits.as_mut_ptr()) };
    if n < 0 {
        return None;
    }
    let has = |code: usize| bits.get(code / 8).is_some_and(|b| b & (1 << (code % 8)) != 0);
    let letters = crate::hotkeys::evdev::has_letters(&bits);
    (letters || has(0x110)).then_some(fd)
}

fn run(stop: Arc<AtomicBool>) {
    let mut devices: Vec<(PathBuf, OwnedFd)> = Vec::new();
    let mut last_scan = Instant::now() - RESCAN;
    let size = std::mem::size_of::<libc::input_event>();
    let mut buf = vec![0u8; size * 64];
    while !stop.load(Ordering::Relaxed) {
        if last_scan.elapsed() >= RESCAN {
            last_scan = Instant::now();
            if let Ok(dir) = std::fs::read_dir("/dev/input") {
                for p in dir.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event"))) {
                    if !devices.iter().any(|(d, _)| *d == p)
                        && let Some(fd) = open(&p)
                    {
                        devices.push((p, fd));
                    }
                }
            }
        }
        if devices.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        let mut fds: Vec<libc::pollfd> = devices.iter().map(|(_, f)| libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 250) } <= 0 {
            continue;
        }
        let mut dead = Vec::new();
        for (i, p) in fds.iter().enumerate() {
            if p.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                dead.push(i);
                continue;
            }
            if p.revents & libc::POLLIN == 0 {
                continue;
            }
            loop {
                let r = unsafe { libc::read(p.fd, buf.as_mut_ptr().cast(), buf.len()) };
                if r <= 0 {
                    break;
                }
                for chunk in buf[..r as usize].chunks_exact(size) {
                    let ev: libc::input_event = unsafe { std::ptr::read_unaligned(chunk.as_ptr().cast()) };
                    // 0 up, 1 down; auto-repeat (2) is not a new press.
                    if ev.type_ == EV_KEY && ev.value != 2 {
                        note(ev.code, ev.value == 1);
                    }
                }
                if (r as usize) < buf.len() {
                    break;
                }
            }
        }
        for i in dead.into_iter().rev() {
            devices.remove(i);
        }
    }
}
