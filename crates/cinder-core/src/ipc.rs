//! The local control socket protocol shared by the app and `cinder-ctl`.
//! One action name per line, e.g. `save-clip\n`. The app replies `ok\n` or
//! `error: <reason>\n`.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    SaveClip,
    ToggleRecording,
    StartRecording,
    StopRecording,
    TogglePause,
    Screenshot,
    ScreenshotWindow,
    ScreenshotRegion,
    ToggleMic,
    ToggleReplay,
    Show,
    Quit,
}

impl Action {
    pub const ALL: [Action; 12] = [
        Action::SaveClip,
        Action::ToggleRecording,
        Action::StartRecording,
        Action::StopRecording,
        Action::TogglePause,
        Action::Screenshot,
        Action::ScreenshotWindow,
        Action::ScreenshotRegion,
        Action::ToggleMic,
        Action::ToggleReplay,
        Action::Show,
        Action::Quit,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Action::SaveClip => "save-clip",
            Action::ToggleRecording => "toggle-recording",
            Action::StartRecording => "start-recording",
            Action::StopRecording => "stop-recording",
            Action::TogglePause => "toggle-pause",
            Action::Screenshot => "screenshot",
            Action::ScreenshotWindow => "screenshot-window",
            Action::ScreenshotRegion => "screenshot-region",
            Action::ToggleMic => "toggle-mic",
            Action::ToggleReplay => "toggle-replay",
            Action::Show => "show",
            Action::Quit => "quit",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Action::SaveClip => "Save the replay buffer as a clip",
            Action::ToggleRecording => "Start or stop a manual recording",
            Action::StartRecording => "Start a manual recording",
            Action::StopRecording => "Stop the current recording",
            Action::TogglePause => "Pause or resume the current recording",
            Action::Screenshot => "Screenshot the whole monitor",
            Action::ScreenshotWindow => "Screenshot the active window",
            Action::ScreenshotRegion => "Screenshot a region you drag out",
            Action::ToggleMic => "Mute or unmute the microphone track",
            Action::ToggleReplay => "Turn the replay buffer on or off",
            Action::Show => "Open the main window",
            Action::Quit => "Quit the app (stops capture)",
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        Self::ALL.into_iter().find(|a| a.name() == s.trim())
    }
}

/// `$XDG_RUNTIME_DIR/cinder.sock`, falling back to the temp dir.
pub fn socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("{}.sock", crate::brand::APP_ID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for a in Action::ALL {
            assert_eq!(Action::parse(a.name()), Some(a));
        }
        assert_eq!(Action::parse(" save-clip\n"), Some(Action::SaveClip));
        assert_eq!(Action::parse("nope"), None);
    }
}
