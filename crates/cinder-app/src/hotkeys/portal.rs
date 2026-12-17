//! Global shortcuts through the xdg-desktop-portal GlobalShortcuts API, the
//! sanctioned Wayland route (KDE Plasma, GNOME 48+, Hyprland, and any other
//! desktop whose portal backend implements it).
//!
//! The app registers itself with the host Registry first (see
//! `cinder_engine::dbus`), so the desktop can show "Cinder Capture" in its
//! shortcut dialog and remember the user's choices. Everything runs on the
//! process-wide D-Bus runtime.

use super::keys::Combo;
use super::{BackendState, Raw, Source};
use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut};
use cinder_core::ipc::Action;
use iced::futures::StreamExt;
use tokio::sync::mpsc::{Receiver, Sender};

/// Requests the UI can make of a running portal session.
#[derive(Debug, Clone, Copy)]
pub enum PortalCmd {
    /// Open the desktop's own dialog for these shortcuts (portal v2).
    Configure,
}

/// Describe what the desktop bound, for the status line.
fn describe(shortcuts: &[Shortcut], wanted: usize) -> (BackendState, Vec<(Action, String)>) {
    let bound: Vec<(Action, String)> = shortcuts
        .iter()
        .filter_map(|s| Some((Action::parse(s.id())?, s.trigger_description().trim().to_string())))
        .collect();
    let with_keys = bound.iter().filter(|(_, t)| !t.is_empty()).count();
    let state = if with_keys >= wanted && wanted > 0 {
        BackendState::Active(format!("All {wanted} shortcuts registered with your desktop"))
    } else if bound.is_empty() {
        BackendState::Unavailable("Your desktop accepted no shortcuts".into())
    } else if with_keys == 0 {
        // Some portals (Hyprland's, for one) register shortcuts but leave
        // assigning keys to the user.
        BackendState::Partial(format!(
            "Registered {} shortcut{} but your desktop did not assign keys to them. Assign them in your desktop's shortcut settings, or let Cinder read the keyboard directly.",
            bound.len(),
            if bound.len() == 1 { "" } else { "s" }
        ))
    } else {
        BackendState::Partial(format!("{with_keys} of {wanted} shortcuts have keys assigned by your desktop"))
    };
    (state, bound)
}

/// Run the portal session until `tx` closes (the subscription ended).
pub async fn run(bindings: Vec<(Action, Combo)>, tx: Sender<Raw>, mut cmds: Receiver<PortalCmd>) {
    cinder_engine::dbus::ensure_registered().await;
    let wanted = bindings.len();
    let fail = |e: ashpd::Error| BackendState::Unavailable(format!("Global Shortcuts portal not available ({e})"));

    let portal = match GlobalShortcuts::new().await {
        Ok(p) => p,
        Err(e) => {
            let _ = tx.send(Raw::State(Source::Portal, fail(e))).await;
            return;
        }
    };
    let session = match portal.create_session(Default::default()).await {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Raw::State(Source::Portal, fail(e))).await;
            return;
        }
    };
    // Subscribe before binding so no early activation is missed.
    let (mut activated, mut changed) = match (portal.receive_activated().await, portal.receive_shortcuts_changed().await) {
        (Ok(a), Ok(c)) => (a, c),
        (Err(e), _) | (_, Err(e)) => {
            let _ = tx.send(Raw::State(Source::Portal, fail(e))).await;
            return;
        }
    };
    let shortcuts: Vec<NewShortcut> = bindings
        .iter()
        .map(|(a, combo)| NewShortcut::new(a.name(), a.description()).preferred_trigger(Some(combo.portal_trigger().as_str())))
        .collect();
    let _ = tx
        .send(Raw::State(Source::Portal, BackendState::Starting("Waiting for your desktop (it may ask you to confirm the shortcuts)".into())))
        .await;
    let bound = portal.bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default()).await.and_then(|r| r.response());
    match bound {
        Ok(b) => {
            let (state, list) = describe(b.shortcuts(), wanted);
            tracing::info!("global shortcuts portal: {state:?}");
            let _ = tx.send(Raw::Bound(list)).await;
            let _ = tx.send(Raw::State(Source::Portal, state)).await;
        }
        Err(e) => {
            let _ = tx.send(Raw::State(Source::Portal, BackendState::Unavailable(format!("The desktop refused the shortcuts ({e})")))).await;
            let _ = session.close().await;
            return;
        }
    }

    // Our process holds one shortcuts session at a time (the previous one is
    // closed before a new one is made), so every activation is ours.
    loop {
        tokio::select! {
            a = activated.next() => {
                let Some(a) = a else { break };
                if let Some(action) = Action::parse(a.shortcut_id())
                    && tx.send(Raw::Fired(action, Source::Portal)).await.is_err() {
                        break;
                    }
            }
            c = changed.next() => {
                let Some(c) = c else { break };
                let (state, list) = describe(c.shortcuts(), wanted);
                let _ = tx.send(Raw::Bound(list)).await;
                let _ = tx.send(Raw::State(Source::Portal, state)).await;
            }
            cmd = cmds.recv() => match cmd {
                Some(PortalCmd::Configure) => {
                    if let Err(e) = portal.configure_shortcuts(&session, None, ConfigureShortcutsOptions::default()).await {
                        tracing::warn!("could not open the desktop's shortcut settings: {e}");
                        let _ = tx.send(Raw::Note(format!("Your desktop can't open its shortcut settings from here ({e}).") )).await;
                    }
                }
                // The worker that owns the sender is gone.
                None => break,
            },
            _ = tx.closed() => break,
        }
    }
    let _ = session.close().await;
}
