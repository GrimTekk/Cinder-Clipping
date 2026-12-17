//! System-wide shortcuts through the xdg-desktop-portal GlobalShortcuts API
//! (KDE, GNOME 48+, Hyprland). The X11-only `global-hotkey` crate can't see
//! keys on Wayland, so this is the supported route; `cinder-ctl` covers
//! compositors without the portal.

use cinder_core::config::Hotkeys;
use cinder_core::ipc::Action;
use iced::futures::{SinkExt, Stream, StreamExt};

/// Shortcut ids double as `cinder-ctl` action names.
fn bindings(h: &Hotkeys) -> Vec<(Action, String)> {
    vec![
        (Action::SaveClip, h.save_clip.clone()),
        (Action::ToggleRecording, h.toggle_recording.clone()),
        (Action::TogglePause, h.pause_recording.clone()),
        (Action::Screenshot, h.screenshot.clone()),
        (Action::ScreenshotRegion, h.screenshot_region.clone()),
        (Action::ToggleMic, h.toggle_mic.clone()),
    ]
}

/// "Alt+Shift+F12" → "ALT+SHIFT+F12" (the shortcuts spec's trigger format).
pub fn portal_trigger(s: &str) -> Option<String> {
    let parts: Vec<String> = s
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "CTRL".into(),
            "alt" => "ALT".into(),
            "shift" => "SHIFT".into(),
            "super" | "meta" | "logo" | "win" => "LOGO".into(),
            _ => p.to_string(),
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("+"))
}

pub fn worker(hotkeys: &Hotkeys) -> impl Stream<Item = Action> + use<> {
    let hotkeys = hotkeys.clone();
    iced::stream::channel(16, async move |mut output| {
        use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
        let result: Result<(), ashpd::Error> = async {
            let portal = GlobalShortcuts::new().await?;
            let session = portal.create_session(Default::default()).await?;
            let shortcuts: Vec<NewShortcut> = bindings(&hotkeys)
                .into_iter()
                .map(|(a, key)| NewShortcut::new(a.name(), a.description()).preferred_trigger(portal_trigger(&key).as_deref()))
                .collect();
            portal.bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default()).await?.response()?;
            tracing::info!("global shortcuts registered through the portal");
            let mut activated = portal.receive_activated().await?;
            while let Some(a) = activated.next().await {
                if let Some(action) = Action::parse(a.shortcut_id())
                    && output.send(action).await.is_err() {
                        break;
                    }
            }
            drop(session);
            Ok(())
        }
        .await;
        if let Err(e) = result {
            tracing::warn!("global shortcuts portal unavailable ({e}); use cinder-ctl keybinds instead");
            std::future::pending::<()>().await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::portal_trigger;

    #[test]
    fn converts_to_portal_triggers() {
        assert_eq!(portal_trigger("Alt+Shift+F12").as_deref(), Some("ALT+SHIFT+F12"));
        assert_eq!(portal_trigger("Super+R").as_deref(), Some("LOGO+R"));
        assert_eq!(portal_trigger("").as_deref(), None);
    }
}
