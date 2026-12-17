//! Global shortcuts on X11 sessions: passive key grabs on the root window.
//!
//! This is the standard X11 mechanism (what every X11 desktop's own shortcut
//! daemon uses) and works while any X11 window, a fullscreen game included,
//! has focus. A grab fails if another program already owns that shortcut;
//! that is reported per shortcut so the user can pick another key.

use super::keys::Combo;
use super::{BackendState, Raw, Source};
use cinder_core::ipc::Action;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask};
use x11rb::protocol::Event;

/// True when this is an X11 session (not Wayland with XWayland).
pub fn is_x11_session() -> bool {
    match std::env::var("XDG_SESSION_TYPE").as_deref() {
        Ok("x11") => true,
        Ok("wayland") => false,
        _ => std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_some(),
    }
}

fn mod_mask(c: &Combo) -> u16 {
    let mut m = 0u16;
    if c.mods.shift {
        m |= u16::from(ModMask::SHIFT);
    }
    if c.mods.ctrl {
        m |= u16::from(ModMask::CONTROL);
    }
    if c.mods.alt {
        m |= u16::from(ModMask::M1);
    }
    if c.mods.logo {
        m |= u16::from(ModMask::M4);
    }
    m
}

/// Caps Lock and Num Lock must not stop a shortcut from firing.
const IGNORED: [u16; 4] = [0, 0x0002, 0x0010, 0x0012]; // none, Lock, Mod2 (Num Lock), both

pub fn run(bindings: Vec<(Action, Combo)>, tx: Sender<Raw>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-hotkeys-x11".into())
        .spawn(move || {
            let state = match main(&bindings, &tx, &stop) {
                Ok(()) => return,
                Err(e) => BackendState::Unavailable(e),
            };
            let _ = tx.blocking_send(Raw::State(Source::X11, state));
        })
        .expect("spawn X11 hotkey thread");
}

fn main(bindings: &[(Action, Combo)], tx: &Sender<Raw>, stop: &AtomicBool) -> Result<(), String> {
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("Cannot connect to the X server: {e}"))?;
    let root = conn.setup().roots.get(screen).ok_or("The X server reported no screen")?.root;
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?;
    let per = map.keysyms_per_keycode.max(1) as usize;
    let keycode_for = |sym: u32| -> Option<u8> {
        map.keysyms.chunks(per).position(|syms| syms.contains(&sym)).map(|i| min + i as u8)
    };

    let mut grabs: Vec<(u8, u16, Action)> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for (action, combo) in bindings {
        let Some(code) = keycode_for(combo.key.keysym) else {
            failed.push(format!("{} (no such key on this keyboard)", combo.display()));
            continue;
        };
        let mods = mod_mask(combo);
        let mut ok = true;
        for extra in IGNORED {
            let res = conn
                .grab_key(true, root, ModMask::from(mods | extra), code, GrabMode::ASYNC, GrabMode::ASYNC)
                .map_err(|e| e.to_string())
                .and_then(|c| c.check().map_err(|e| e.to_string()));
            if res.is_err() {
                ok = false;
            }
        }
        if ok {
            grabs.push((code, mods, *action));
        } else {
            failed.push(format!("{} (already taken by another program)", combo.display()));
        }
    }
    conn.flush().map_err(|e| e.to_string())?;
    let state = if grabs.is_empty() {
        BackendState::Unavailable(if failed.is_empty() { "No shortcuts to grab".into() } else { format!("Could not grab: {}", failed.join(", ")) })
    } else if failed.is_empty() {
        BackendState::Active(format!("Grabbed {} shortcut{}", grabs.len(), if grabs.len() == 1 { "" } else { "s" }))
    } else {
        BackendState::Active(format!("Grabbed {}; could not grab {}", grabs.len(), failed.join(", ")))
    };
    let _ = tx.blocking_send(Raw::State(Source::X11, state));
    if grabs.is_empty() {
        return Ok(());
    }

    let relevant = u16::from(ModMask::SHIFT) | u16::from(ModMask::CONTROL) | u16::from(ModMask::M1) | u16::from(ModMask::M4);
    // X11 auto-repeat sends press after press; only the first one counts.
    let mut down: Option<u8> = None;
    while !stop.load(Ordering::Relaxed) {
        match conn.poll_for_event() {
            Ok(Some(Event::KeyPress(e))) => {
                if down == Some(e.detail) {
                    continue;
                }
                down = Some(e.detail);
                let mods = u16::from(e.state) & relevant;
                for (code, m, action) in &grabs {
                    if *code == e.detail && *m == mods {
                        let _ = tx.blocking_send(Raw::Fired(*action, Source::X11));
                    }
                }
            }
            Ok(Some(Event::KeyRelease(e))) => {
                // A release immediately followed by a press of the same key is
                // auto-repeat; peek before treating it as a real release.
                std::thread::sleep(Duration::from_millis(2));
                match conn.poll_for_event() {
                    Ok(Some(Event::KeyPress(p))) if p.detail == e.detail && p.time == e.time => {}
                    Ok(Some(other)) => {
                        if down == Some(e.detail) {
                            down = None;
                        }
                        if let Event::KeyPress(p) = other {
                            down = Some(p.detail);
                            let mods = u16::from(p.state) & relevant;
                            for (code, m, action) in &grabs {
                                if *code == p.detail && *m == mods {
                                    let _ = tx.blocking_send(Raw::Fired(*action, Source::X11));
                                }
                            }
                        }
                    }
                    _ => {
                        if down == Some(e.detail) {
                            down = None;
                        }
                    }
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(format!("Lost the X server connection: {e}")),
        }
    }
    // Dropping the connection releases every grab.
    Ok(())
}
