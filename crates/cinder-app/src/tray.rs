//! The tray: a compact control centre over StatusNotifierItem (Waybar,
//! Noctalia, KDE, GNOME with the AppIndicator extension).
//!
//! The app publishes a `TrayView` whenever anything visible changes; the tray
//! redraws its tooltip, icon and menu from it. The quick actions at the top
//! are chosen in Settings > General.

use cinder_core::brand::{APP_DISPLAY_NAME, APP_ID};
use cinder_core::ipc::Action;
use iced::futures::{SinkExt, Stream};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{MenuItem, ToolTip, Tray, TrayMethods};
use std::sync::LazyLock;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayState {
    #[default]
    Idle,
    Buffering,
    Recording,
    Paused,
}

/// Everything the tray shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrayView {
    pub state: TrayState,
    /// e.g. "Recording 02:13" or "Replay ready · 2:00".
    pub headline: String,
    pub game: Option<String>,
    pub replay_on: bool,
    pub mic_on: bool,
    pub actions: Vec<Action>,
    /// Turned off in Settings › Hotkeys: greyed out.
    pub off: Vec<Action>,
}

static VIEW: LazyLock<watch::Sender<TrayView>> = LazyLock::new(|| watch::channel(TrayView::default()).0);

/// Update the tray. Cheap when nothing changed.
pub fn publish(view: TrayView) {
    VIEW.send_if_modified(|v| {
        if *v == view {
            false
        } else {
            *v = view;
            true
        }
    });
}

struct CinderTray {
    tx: UnboundedSender<Action>,
    view: TrayView,
}

fn label(a: Action, v: &TrayView) -> &'static str {
    let recording = matches!(v.state, TrayState::Recording | TrayState::Paused);
    match a {
        Action::SaveClip => "Save clip",
        Action::SaveClipFor(_) => "Save a shorter clip",
        Action::ToggleRecording if recording => "Stop recording",
        Action::ToggleRecording => "Start recording",
        Action::StartRecording => "Start recording",
        Action::StopRecording => "Stop recording",
        Action::TogglePause if v.state == TrayState::Paused => "Resume recording",
        Action::TogglePause => "Pause recording",
        Action::Screenshot => "Screenshot",
        Action::ScreenshotRegion => "Screenshot a region",
        Action::ScreenshotWindow => "Screenshot a window",
        Action::ToggleMic if v.mic_on => "Mute microphone",
        Action::ToggleMic => "Unmute microphone",
        Action::ToggleReplay if v.replay_on => "Pause replay buffer",
        Action::ToggleReplay => "Start replay buffer",
        Action::Show => "Open",
        Action::Quit => "Quit",
    }
}

/// Freedesktop icon names, so the menu matches the desktop's icon theme.
fn icon_name(a: Action) -> &'static str {
    match a {
        Action::SaveClip | Action::SaveClipFor(_) => "document-save",
        Action::ToggleRecording | Action::StartRecording => "media-record",
        Action::StopRecording => "media-playback-stop",
        Action::TogglePause => "media-playback-pause",
        Action::Screenshot | Action::ScreenshotRegion | Action::ScreenshotWindow => "camera-photo",
        Action::ToggleMic => "audio-input-microphone",
        Action::ToggleReplay => "view-refresh",
        Action::Show => "window-new",
        Action::Quit => "application-exit",
    }
}

impl CinderTray {
    fn item(&self, action: Action) -> MenuItem<Self> {
        let recording = matches!(self.view.state, TrayState::Recording | TrayState::Paused);
        let off = |a: Action| self.view.off.contains(&a);
        let enabled = match action {
            Action::SaveClip => self.view.replay_on && !off(action),
            Action::TogglePause => recording && !off(action),
            // What is running can always be stopped.
            Action::ToggleRecording | Action::StartRecording => recording || !off(Action::ToggleRecording),
            Action::Screenshot | Action::ScreenshotWindow => !off(Action::Screenshot),
            Action::ScreenshotRegion => !off(action),
            Action::ToggleMic => !self.view.mic_on || !off(action),
            _ => true,
        };
        StandardItem {
            label: label(action, &self.view).into(),
            icon_name: icon_name(action).into(),
            enabled,
            activate: Box::new(move |t: &mut Self| {
                let _ = t.tx.send(action);
            }),
            ..Default::default()
        }
        .into()
    }

    fn status_text(&self) -> String {
        match &self.view.game {
            Some(g) => format!("{}  ·  {g}", self.view.headline),
            None => self.view.headline.clone(),
        }
    }
}

impl Tray for CinderTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        APP_DISPLAY_NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let dot = match self.view.state {
            TrayState::Recording => Some([0xFF, 0x4D, 0x5E]),
            TrayState::Paused => Some([0xF5, 0xB8, 0x41]),
            _ => None,
        };
        [22, 32, 48, 64].into_iter().filter_map(|s| tray_icon(s, dot)).collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: APP_DISPLAY_NAME.into(), description: self.status_text(), icon_name: String::new(), icon_pixmap: Vec::new() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(Action::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem { label: self.status_text(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
        ];
        for &a in &self.view.actions {
            items.push(self.item(a));
        }
        items.push(MenuItem::Separator);
        items.push(
            CheckmarkItem {
                label: "Replay buffer".into(),
                checked: self.view.replay_on,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Action::ToggleReplay);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "Microphone".into(),
                checked: self.view.mic_on,
                enabled: !self.view.mic_on || !self.view.off.contains(&Action::ToggleMic),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Action::ToggleMic);
                }),
                ..Default::default()
            }
            .into(),
        );
        let quick: Vec<Action> = self.view.actions.clone();
        let more: Vec<MenuItem<Self>> = [Action::Screenshot, Action::ScreenshotRegion, Action::ScreenshotWindow]
            .into_iter()
            .filter(|a| !quick.contains(a))
            .map(|a| self.item(a))
            .collect();
        if !more.is_empty() {
            items.push(SubMenu { label: "More screenshots".into(), icon_name: "camera-photo".into(), submenu: more, ..Default::default() }.into());
        }
        items.push(MenuItem::Separator);
        items.push(self.item(Action::Show));
        items.push(self.item(Action::Quit));
        items
    }
}

/// The in-app flame logo as ARGB32 (network byte order), with an optional
/// status dot. Each size is rendered from the logo's vector source ahead of
/// time, so it is sharp at every size the tray asks for.
fn tray_icon(size: u32, dot: Option<[u8; 3]>) -> Option<ksni::Icon> {
    let bytes: &[u8] = match size {
        22 => include_bytes!("../../../assets/brand/tray/tray-22.png"),
        32 => include_bytes!("../../../assets/brand/tray/tray-32.png"),
        48 => include_bytes!("../../../assets/brand/tray/tray-48.png"),
        _ => include_bytes!("../../../assets/brand/tray/tray-64.png"),
    };
    let src = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.to_rgba8();
    let img = if src.width() == size { src } else { image::imageops::resize(&src, size, size, image::imageops::FilterType::Lanczos3) };
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    let (cx, cy, r) = (size as f32 * 0.78, size as f32 * 0.78, size as f32 * 0.2);
    for (x, y, p) in img.enumerate_pixels() {
        let mut px = [p[3], p[0], p[1], p[2]];
        if let Some(c) = dot {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d <= r {
                px = [255, c[0], c[1], c[2]];
            } else if d <= r + 1.5 {
                px = [255, 0x12, 0x0B, 0x10];
            }
        }
        data.extend_from_slice(&px);
    }
    Some(ksni::Icon { width: size as i32, height: size as i32, data })
}

pub fn worker() -> impl Stream<Item = Action> {
    iced::stream::channel(16, async |mut output| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut sub = VIEW.subscribe();
        let view = sub.borrow_and_update().clone();
        let handle = match (CinderTray { tx, view }).spawn().await {
            Ok(h) => h,
            Err(e) => {
                // No tray host (e.g. a bar without SNI support): the app still works.
                tracing::warn!("system tray unavailable: {e}");
                std::future::pending::<()>().await;
                return;
            }
        };
        loop {
            tokio::select! {
                action = rx.recv() => {
                    let Some(action) = action else { break };
                    if output.send(action).await.is_err() {
                        break;
                    }
                }
                changed = sub.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let view = sub.borrow_and_update().clone();
                    handle.update(move |t| t.view = view).await;
                }
            }
        }
        drop(handle);
    })
}
