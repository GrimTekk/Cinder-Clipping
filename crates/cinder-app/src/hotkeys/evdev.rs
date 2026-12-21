//! Global shortcuts by reading keyboards directly (`/dev/input/event*`).
//!
//! This works the same on every desktop, compositor and display server, and
//! keeps working while a fullscreen game has focus, because it reads the
//! kernel's input events rather than asking the compositor. Keys are only
//! observed, never grabbed: the game still gets every keypress.
//!
//! Reading input devices needs permission, normally membership of the
//! `input` group. Without it this backend reports exactly that, so the UI
//! can tell the user what to do.

use super::keys::{Combo, EV_ALT, EV_CTRL, EV_LOGO, EV_SHIFT};
use super::{BackendState, Raw, Source};
use cinder_core::ipc::Action;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::Sender;

const EV_KEY: u16 = 1;
/// The 26 letter keys: QWERTYUIOP, ASDFGHJKL and ZXCVBNM rows (evdev codes
/// follow the physical rows, so they are not one range).
const LETTERS: [std::ops::RangeInclusive<usize>; 3] = [16..=25, 30..=38, 44..=50];

/// Whether a device's key bitmap has (nearly) all the letters: a keyboard.
pub(crate) fn has_letters(bits: &[u8]) -> bool {
    let has = |code: usize| bits.get(code / 8).is_some_and(|b| b & (1 << (code % 8)) != 0);
    LETTERS.iter().cloned().flatten().filter(|&c| has(c)).count() >= 20
}
/// How often to look for keyboards plugged in (or permissions granted).
const RESCAN: Duration = Duration::from_secs(3);

/// `EVIOCGBIT(EV_KEY, len)`: which key codes a device can send.
pub(crate) fn eviocgbit_key(len: usize) -> libc::c_ulong {
    const IOC_READ: libc::c_ulong = 2;
    (IOC_READ << 30) | ((len as libc::c_ulong) << 16) | ((b'E' as libc::c_ulong) << 8) | (0x20 + EV_KEY as libc::c_ulong)
}

struct Device {
    path: PathBuf,
    fd: OwnedFd,
}

enum OpenResult {
    Keyboard(Device),
    NotKeyboard,
    Denied,
    Gone,
}

fn open(path: &Path, wanted: &[u16]) -> OpenResult {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else { return OpenResult::Gone };
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if fd < 0 {
        return match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => OpenResult::Denied,
            _ => OpenResult::Gone,
        };
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut bits = [0u8; 96]; // 768 key codes
    let n = unsafe { libc::ioctl(fd.as_raw_fd(), eviocgbit_key(bits.len()) as _, bits.as_mut_ptr()) };
    if n < 0 {
        return OpenResult::NotKeyboard;
    }
    let has = |code: usize| bits.get(code / 8).is_some_and(|b| b & (1 << (code % 8)) != 0);
    // A keyboard has the letter keys; also accept anything that can send one
    // of our bound keys (macro pads, keyboards split into several devices).
    let letters = has_letters(&bits);
    if letters || wanted.iter().any(|&c| has(c as usize)) {
        OpenResult::Keyboard(Device { path: path.to_path_buf(), fd })
    } else {
        OpenResult::NotKeyboard
    }
}

/// Whether input devices exist but none can be opened (missing permission).
pub fn probe_permission() -> BackendState {
    let mut any = false;
    let mut denied = false;
    if let Ok(dir) = std::fs::read_dir("/dev/input") {
        for e in dir.flatten() {
            if !e.file_name().to_string_lossy().starts_with("event") {
                continue;
            }
            any = true;
            match open(&e.path(), &[]) {
                OpenResult::Keyboard(_) => return BackendState::Active("Keyboards readable".into()),
                OpenResult::Denied => denied = true,
                _ => {}
            }
        }
    }
    if denied {
        BackendState::NeedsPermission(permission_hint())
    } else if any {
        BackendState::Unavailable("No keyboards found".into())
    } else {
        BackendState::Unavailable("No input devices are visible to Cinder".into())
    }
}

/// What to tell the user when keyboards can't be read.
pub fn permission_hint() -> String {
    let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
    format!(
        "Cinder can't read your keyboards. Add yourself to the input group with `sudo usermod -aG input {user}`, then log out and back in. (In a Flatpak, the app also needs device access.)"
    )
}

/// Watch every keyboard until `stop` is set.
pub fn run(bindings: Vec<(Action, Combo)>, tx: Sender<Raw>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-hotkeys-evdev".into())
        .spawn(move || main(bindings, tx, stop))
        .expect("spawn evdev hotkey thread");
}

fn main(bindings: Vec<(Action, Combo)>, tx: Sender<Raw>, stop: Arc<AtomicBool>) {
    let wanted: Vec<u16> = bindings.iter().map(|(_, c)| c.key.evdev).collect();
    let by_code: HashMap<u16, Vec<(Action, Combo)>> = bindings.iter().fold(HashMap::new(), |mut m, (a, c)| {
        m.entry(c.key.evdev).or_default().push((*a, *c));
        m
    });
    let mut devices: Vec<Device> = Vec::new();
    let mut last_scan = Instant::now() - RESCAN;
    let mut last_state: Option<String> = None;
    // Modifier keys held right now, by code (left and right counted apart).
    let mut held: std::collections::HashSet<u16> = Default::default();
    let ev_size = std::mem::size_of::<libc::input_event>();
    let mut buf = vec![0u8; ev_size * 64];

    while !stop.load(Ordering::Relaxed) {
        if last_scan.elapsed() >= RESCAN {
            last_scan = Instant::now();
            let mut denied = 0;
            if let Ok(dir) = std::fs::read_dir("/dev/input") {
                let mut paths: Vec<PathBuf> =
                    dir.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("event"))).collect();
                paths.sort();
                for p in paths {
                    if devices.iter().any(|d| d.path == p) {
                        continue;
                    }
                    match open(&p, &wanted) {
                        OpenResult::Keyboard(d) => {
                            tracing::info!("hotkeys: watching {}", p.display());
                            devices.push(d);
                        }
                        OpenResult::Denied => denied += 1,
                        _ => {}
                    }
                }
            }
            let state = if !devices.is_empty() {
                BackendState::Active(format!("Watching {} keyboard device{}", devices.len(), if devices.len() == 1 { "" } else { "s" }))
            } else if denied > 0 {
                BackendState::NeedsPermission(permission_hint())
            } else {
                BackendState::Unavailable("No keyboards found".into())
            };
            let key = format!("{state:?}");
            if last_state.as_deref() != Some(key.as_str()) {
                last_state = Some(key);
                if tx.blocking_send(Raw::State(Source::Evdev, state)).is_err() {
                    return;
                }
            }
        }

        if devices.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        let mut fds: Vec<libc::pollfd> = devices.iter().map(|d| libc::pollfd { fd: d.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 250) };
        if n <= 0 {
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
                    if r < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENODEV) {
                        dead.push(i);
                    }
                    break;
                }
                for chunk in buf[..r as usize].chunks_exact(ev_size) {
                    let ev: libc::input_event = unsafe { std::ptr::read_unaligned(chunk.as_ptr().cast()) };
                    if ev.type_ != EV_KEY {
                        continue;
                    }
                    let is_mod = [EV_CTRL, EV_ALT, EV_SHIFT, EV_LOGO].iter().any(|m| m.contains(&ev.code));
                    match ev.value {
                        0 => {
                            held.remove(&ev.code);
                        }
                        1 if is_mod => {
                            held.insert(ev.code);
                        }
                        // 1 = press; 2 (auto-repeat) is ignored so holding a key fires once.
                        1 => {
                            let down = |m: [u16; 2]| m.iter().any(|c| held.contains(c));
                            let (ctrl, alt, shift, logo) = (down(EV_CTRL), down(EV_ALT), down(EV_SHIFT), down(EV_LOGO));
                            for (action, combo) in by_code.get(&ev.code).into_iter().flatten() {
                                let m = combo.mods;
                                if m.ctrl == ctrl && m.alt == alt && m.shift == shift && m.logo == logo {
                                    let _ = tx.blocking_send(Raw::Fired(*action, Source::Evdev));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if (r as usize) < buf.len() {
                    break;
                }
            }
        }
        if !dead.is_empty() {
            dead.sort_unstable();
            dead.dedup();
            for i in dead.into_iter().rev() {
                tracing::info!("hotkeys: {} went away", devices[i].path.display());
                devices.remove(i);
            }
            // Keys held on a vanished device must not stay "down".
            held.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ioctl_number_matches_the_kernel_macro() {
        // EVIOCGBIT(EV_KEY, 96) on x86_64 Linux.
        assert_eq!(super::eviocgbit_key(96), 0x8060_4521);
    }
}
