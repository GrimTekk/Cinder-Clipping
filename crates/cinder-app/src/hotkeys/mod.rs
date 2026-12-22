//! Global shortcuts that work on every Linux desktop.
//!
//! Three backends, layered (Settings > Hotkeys can force one):
//!
//! 1. **Global Shortcuts portal** (Wayland's sanctioned route: KDE, GNOME
//!    48+, Hyprland and others). The desktop owns the keys and tells us when
//!    one is pressed.
//! 2. **X11 key grabs** on X11 sessions, the standard mechanism there.
//! 3. **Keyboard devices (evdev)**: reads `/dev/input` directly, so it works
//!    under any compositor and inside fullscreen games. Used automatically
//!    when the portal is missing or bound no keys, if the user can read
//!    their keyboards (the `input` group); otherwise the UI says how to
//!    allow it.
//!
//! Every backend reports the same [`Action`]s the in-app buttons send, and
//! the app drops duplicates when two backends see the same keypress.

pub mod evdev;
pub mod keys;
pub mod portal;
pub mod x11;

use cinder_core::config::{HotkeyBackend, Hotkeys};
use cinder_core::ipc::Action;
use iced::futures::{SinkExt, Stream};
use keys::Combo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Which backend saw a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Portal,
    X11,
    Evdev,
}

/// How one backend is doing, for Settings > Hotkeys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BackendState {
    #[default]
    Off,
    Starting(String),
    Active(String),
    /// Working, but not for every shortcut.
    Partial(String),
    Unavailable(String),
    /// Would work with permission the user can grant.
    NeedsPermission(String),
}

impl BackendState {
    pub fn is_active(&self) -> bool {
        matches!(self, BackendState::Active(_))
    }

    pub fn detail(&self) -> &str {
        match self {
            BackendState::Off => "Not in use",
            BackendState::Starting(s) | BackendState::Active(s) | BackendState::Partial(s) | BackendState::Unavailable(s) | BackendState::NeedsPermission(s) => s,
        }
    }
}

/// From backends to the worker.
#[derive(Debug)]
pub enum Raw {
    Fired(Action, Source),
    State(Source, BackendState),
    /// What the portal bound, with the desktop's description of each key.
    Bound(Vec<(Action, String)>),
    Note(String),
}

/// Everything Settings > Hotkeys shows about global shortcuts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HotkeyStatus {
    pub portal: BackendState,
    pub x11: BackendState,
    pub evdev: BackendState,
    /// Shortcuts as the desktop's portal bound them.
    pub bound: Vec<(Action, String)>,
    /// Shortcut texts that could not be understood.
    pub invalid: Vec<String>,
    pub note: Option<String>,
}

impl HotkeyStatus {
    /// True when at least one backend is catching keys system-wide.
    pub fn working(&self) -> bool {
        [&self.portal, &self.x11, &self.evdev].iter().any(|s| matches!(s, BackendState::Active(_) | BackendState::Partial(_)))
    }
}

/// Lets the UI talk to the running backends.
#[derive(Clone, Default)]
pub struct HotkeyControl {
    portal: Option<tokio::sync::mpsc::Sender<portal::PortalCmd>>,
}

impl std::fmt::Debug for HotkeyControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HotkeyControl")
    }
}

impl HotkeyControl {
    pub fn can_configure(&self) -> bool {
        self.portal.is_some()
    }

    /// Open the desktop's shortcut settings for Cinder (portal v2).
    pub fn configure(&self) {
        if let Some(p) = &self.portal {
            let _ = p.try_send(portal::PortalCmd::Configure);
        }
    }
}

#[derive(Debug, Clone)]
pub enum HotkeyMsg {
    Ready(HotkeyControl),
    Fired(Action),
    Status(HotkeyStatus),
}

/// The shortcut each action is bound to, from the config. Extra clip keys
/// come last; two with the same length are one action, so only the first
/// of them counts. Those turned off are left out.
pub fn bindings(h: &Hotkeys) -> Vec<(Action, String)> {
    let mut list = vec![
        (Action::SaveClip, h.save_clip.clone()),
        (Action::ToggleRecording, h.toggle_recording.clone()),
        (Action::TogglePause, h.pause_recording.clone()),
        (Action::Screenshot, h.screenshot.clone()),
        (Action::ScreenshotRegion, h.screenshot_region.clone()),
        (Action::ToggleMic, h.toggle_mic.clone()),
    ];
    // Not even registered: a desktop could have its own key for it.
    list.retain(|(a, _)| h.is_on(*a));
    for k in h.extra_clips.iter().filter(|k| !k.off) {
        let a = Action::SaveClipFor(k.seconds.max(1));
        if !list.iter().any(|(b, _)| *b == a) {
            list.push((a, k.keys.clone()));
        }
    }
    list
}

/// Parsed bindings plus the texts that didn't parse.
pub fn parsed(h: &Hotkeys) -> (Vec<(Action, Combo)>, Vec<String>) {
    let mut ok = Vec::new();
    let mut bad = Vec::new();
    for (a, text) in bindings(h) {
        if text.trim().is_empty() {
            continue;
        }
        match Combo::parse(&text) {
            Some(c) => ok.push((a, c)),
            None => bad.push(text),
        }
    }
    (ok, bad)
}

/// Which action, if any, an in-window key press is bound to.
pub fn match_in_window(h: &Hotkeys, key: &iced::keyboard::Key, mods: iced::keyboard::Modifiers) -> Option<Action> {
    let name = keys::iced_key_name(key)?;
    let (combos, _) = parsed(h);
    combos.into_iter().find_map(|(a, c)| {
        let m = c.mods;
        (c.key.name == name && m.ctrl == mods.control() && m.alt == mods.alt() && m.shift == mods.shift() && m.logo == mods.logo()).then_some(a)
    })
}

/// Stops the backend threads when the subscription is dropped.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How long the portal may take (e.g. a confirmation dialog) before the
/// keyboard-device fallback starts covering in the meantime.
const PORTAL_GRACE: Duration = Duration::from_secs(4);

pub fn worker(hotkeys: &Hotkeys) -> impl Stream<Item = HotkeyMsg> + use<> {
    let hotkeys = hotkeys.clone();
    iced::stream::channel(32, async move |mut out| {
        let (combos, invalid) = parsed(&hotkeys);
        let mut status = HotkeyStatus { invalid, ..Default::default() };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Raw>(64);
        let mut control = HotkeyControl::default();
        let x11_session = x11::is_x11_session();
        let mode = hotkeys.backend;

        if mode == HotkeyBackend::Off || combos.is_empty() {
            status.note = Some(if mode == HotkeyBackend::Off {
                "Global shortcuts are off. The buttons, the tray and cinder-ctl still work.".into()
            } else {
                "No shortcuts are set.".into()
            });
            let _ = out.send(HotkeyMsg::Ready(control)).await;
            let _ = out.send(HotkeyMsg::Status(status)).await;
            std::future::pending::<()>().await;
            return;
        }

        if matches!(mode, HotkeyBackend::Auto | HotkeyBackend::Portal) {
            let (ctx, crx) = tokio::sync::mpsc::channel(4);
            control.portal = Some(ctx);
            status.portal = BackendState::Starting("Connecting to your desktop".into());
            cinder_engine::dbus::spawn_detached(portal::run(combos.clone(), tx.clone(), crx));
        }
        let x11_stop = Arc::new(AtomicBool::new(false));
        let _x11_guard = StopOnDrop(x11_stop.clone());
        if mode == HotkeyBackend::X11 || (mode == HotkeyBackend::Auto && x11_session) {
            status.x11 = BackendState::Starting("Grabbing keys".into());
            x11::run(combos.clone(), tx.clone(), x11_stop.clone());
        }
        // evdev runs as a fallback in Auto mode, so it can be started and
        // stopped as the other backends come and go.
        let mut evdev_stop: Option<StopOnDrop> = None;
        let start_evdev = |status: &mut HotkeyStatus, slot: &mut Option<StopOnDrop>| {
            if slot.is_some() {
                return;
            }
            let stop = Arc::new(AtomicBool::new(false));
            evdev::run(combos.clone(), tx.clone(), stop.clone());
            status.evdev = BackendState::Starting("Looking for keyboards".into());
            *slot = Some(StopOnDrop(stop));
        };
        if mode == HotkeyBackend::Evdev {
            start_evdev(&mut status, &mut evdev_stop);
        } else if mode == HotkeyBackend::Auto {
            // Report up front whether the fallback could work at all.
            status.evdev = match evdev::probe_permission() {
                BackendState::Active(_) => BackendState::Off,
                other => other,
            };
        }

        let _ = out.send(HotkeyMsg::Ready(control)).await;
        let _ = out.send(HotkeyMsg::Status(status.clone())).await;

        let grace = tokio::time::sleep(PORTAL_GRACE);
        tokio::pin!(grace);
        let mut grace_done = false;
        loop {
            tokio::select! {
                raw = rx.recv() => {
                    let Some(raw) = raw else { break };
                    match raw {
                        Raw::Fired(action, source) => {
                            tracing::debug!("hotkey {} from {source:?}", action.name());
                            if out.send(HotkeyMsg::Fired(action)).await.is_err() {
                                break;
                            }
                            continue;
                        }
                        Raw::State(Source::Portal, s) => status.portal = s,
                        Raw::State(Source::X11, s) => status.x11 = s,
                        Raw::State(Source::Evdev, s) => status.evdev = s,
                        Raw::Bound(list) => status.bound = list,
                        Raw::Note(n) => status.note = Some(n),
                    }
                }
                _ = &mut grace, if !grace_done => grace_done = true,
            }
            if mode == HotkeyBackend::Auto {
                // Use the keyboards directly only when nothing better covers
                // every shortcut, and stop again once something does.
                let covered = status.portal.is_active() || status.x11.is_active();
                let portal_settled = !matches!(status.portal, BackendState::Starting(_)) || grace_done;
                if !covered && portal_settled && !matches!(status.evdev, BackendState::NeedsPermission(_)) {
                    start_evdev(&mut status, &mut evdev_stop);
                } else if covered && evdev_stop.is_some() {
                    evdev_stop = None;
                    status.evdev = BackendState::Off;
                }
            }
            if out.send(HotkeyMsg::Status(status.clone())).await.is_err() {
                break;
            }
        }
        std::future::pending::<()>().await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::{key::Named, Key, Modifiers};

    #[test]
    fn default_bindings_all_parse() {
        let (ok, bad) = parsed(&Hotkeys::default());
        assert_eq!(ok.len(), 6);
        assert!(bad.is_empty());
    }

    #[test]
    fn reports_unparsable_bindings() {
        let h = Hotkeys { save_clip: "Alt+Nope".into(), toggle_mic: String::new(), ..Hotkeys::default() };
        let (ok, bad) = parsed(&h);
        assert_eq!(ok.len(), 4);
        assert_eq!(bad, vec!["Alt+Nope".to_string()]);
    }

    #[test]
    fn in_window_keys_match_exact_modifiers() {
        let h = Hotkeys::default();
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::ALT), Some(Action::SaveClip));
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::ALT | Modifiers::SHIFT), None);
        assert_eq!(match_in_window(&h, &Key::Named(Named::F12), Modifiers::ALT | Modifiers::SHIFT), Some(Action::ScreenshotRegion));
        assert_eq!(match_in_window(&h, &Key::Character("m".into()), Modifiers::ALT), Some(Action::ToggleMic));
        assert_eq!(match_in_window(&h, &Key::Character("m".into()), Modifiers::empty()), None);
        assert_eq!(match_in_window(&h, &Key::Named(Named::F11), Modifiers::ALT), None);
    }

    #[test]
    fn extra_clip_keys_have_their_own_lengths() {
        use cinder_core::config::ClipKey;
        let h = Hotkeys {
            extra_clips: vec![
                ClipKey { keys: "Ctrl+F10".into(), seconds: 30, off: false },
                ClipKey { keys: "Shift+F10".into(), seconds: 15, off: false },
                // Same length again: ignored rather than registered twice.
                ClipKey { keys: "Ctrl+Shift+F10".into(), seconds: 30, off: false },
            ],
            ..Hotkeys::default()
        };
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::CTRL), Some(Action::SaveClipFor(30)));
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::SHIFT), Some(Action::SaveClipFor(15)));
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::CTRL | Modifiers::SHIFT), None);
        // Portal ids are unique.
        let names: std::collections::BTreeSet<String> = bindings(&h).iter().map(|(a, _)| a.name()).collect();
        assert_eq!(names.len(), bindings(&h).len());
    }

    #[test]
    fn a_shortcut_turned_off_does_nothing_and_keeps_its_keys() {
        let mut h = Hotkeys { extra_clips: vec![cinder_core::config::ClipKey { keys: "Ctrl+F10".into(), seconds: 30, off: true }], ..Hotkeys::default() };
        h.set_on(Action::ToggleRecording, false);
        assert_eq!(match_in_window(&h, &Key::Named(Named::F9), Modifiers::ALT), None);
        assert_eq!(match_in_window(&h, &Key::Named(Named::F10), Modifiers::CTRL), None);
        assert!(bindings(&h).iter().all(|(a, _)| *a != Action::ToggleRecording && *a != Action::SaveClipFor(30)));
        h.set_on(Action::ToggleRecording, true);
        assert_eq!(match_in_window(&h, &Key::Named(Named::F9), Modifiers::ALT), Some(Action::ToggleRecording));
    }
}
