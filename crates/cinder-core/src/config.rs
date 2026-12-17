//! The single `config.toml` file. Every section has defaults, so a missing or
//! partial file always loads.

use crate::brand::APP_ID;
use crate::cleanup::CleanupRules;
use crate::preset::{EncoderProfile, Preset};
use crate::theme::Appearance;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub capture: Capture,
    pub audio: Audio,
    pub hotkeys: Hotkeys,
    pub storage: Storage,
    pub appearance: Appearance,
    pub games: Games,
    pub editor: EditorPrefs,
}

/// The Editor's own preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorPrefs {
    /// How loud the preview plays, 0 to 1. Exports are not affected.
    pub preview_volume: f32,
    pub preview_muted: bool,
}

impl Default for EditorPrefs {
    fn default() -> Self {
        Self { preview_volume: 0.8, preview_muted: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub notifications: bool,
    /// Quick actions shown at the top of the tray menu, in order.
    pub tray_actions: Vec<crate::ipc::Action>,
}

impl General {
    /// Actions that make sense as tray shortcuts.
    pub const TRAY_CHOICES: [crate::ipc::Action; 8] = [
        crate::ipc::Action::SaveClip,
        crate::ipc::Action::ToggleRecording,
        crate::ipc::Action::TogglePause,
        crate::ipc::Action::Screenshot,
        crate::ipc::Action::ScreenshotRegion,
        crate::ipc::Action::ScreenshotWindow,
        crate::ipc::Action::ToggleMic,
        crate::ipc::Action::ToggleReplay,
    ];
}

impl Default for General {
    fn default() -> Self {
        use crate::ipc::Action;
        Self {
            start_minimized: false,
            close_to_tray: true,
            notifications: true,
            tray_actions: vec![Action::SaveClip, Action::ToggleRecording, Action::Screenshot, Action::ScreenshotRegion],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Container {
    #[default]
    Mkv,
    Mp4,
}

impl std::fmt::Display for Container {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Container::Mkv => "MKV (recommended)",
            Container::Mp4 => "MP4",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    #[default]
    Png,
    Webp,
    Jpg,
}

impl std::fmt::Display for ImageFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Webp => "WebP",
            ImageFormat::Jpg => "JPG",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capture {
    pub preset: Preset,
    /// Used when `preset` is `Custom`.
    pub custom: EncoderProfile,
    pub replay_enabled: bool,
    pub replay_seconds: u32,
    /// Buffers larger than this spill to disk segments (or, with spilling
    /// off, drop their oldest footage).
    pub replay_ram_limit_mb: u32,
    /// Move footage past the memory limit to disk instead of dropping it.
    pub replay_spill_to_disk: bool,
    /// Most disk the spilled part of the buffer may use.
    pub replay_disk_limit_mb: u32,
    pub container: Container,
    pub auto_convert_mp4: bool,
    pub include_buffer_in_recordings: bool,
    pub screenshot_format: ImageFormat,
    pub screenshot_to_clipboard: bool,
    /// Portal restore token so the monitor picker only shows once.
    pub portal_restore_token: Option<String>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            preset: Preset::Balanced1080p60,
            custom: Preset::Balanced1080p60.profile(),
            replay_enabled: true,
            replay_seconds: 120,
            replay_ram_limit_mb: 1536,
            replay_spill_to_disk: true,
            replay_disk_limit_mb: 16384,
            container: Container::Mkv,
            auto_convert_mp4: false,
            include_buffer_in_recordings: false,
            screenshot_format: ImageFormat::Png,
            screenshot_to_clipboard: true,
            portal_restore_token: None,
        }
    }
}

impl Capture {
    pub const REPLAY_RANGE: std::ops::RangeInclusive<u32> = 15..=1800;

    /// The profile actually in use.
    pub fn profile(&self) -> EncoderProfile {
        match self.preset {
            Preset::Custom => self.custom.clone(),
            p => p.profile(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    #[default]
    AllSystem,
    AppIsolation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    pub mode: AudioMode,
    /// Binary or app names routed to the Game track in isolation mode.
    /// Empty means "the detected game".
    pub game_apps: Vec<String>,
    pub comms_enabled: bool,
    pub comms_apps: Vec<String>,
    pub mic_enabled: bool,
    pub mic_device: Option<String>,
    pub mic_gain_db: f32,
    pub mic_noise_suppression: bool,
    pub mic_noise_gate_db: Option<f32>,
    pub master_enabled: bool,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            mode: AudioMode::AllSystem,
            game_apps: Vec::new(),
            comms_enabled: false,
            comms_apps: vec!["discord".into(), "vesktop".into(), "spotify".into()],
            mic_enabled: false,
            mic_device: None,
            mic_gain_db: 0.0,
            mic_noise_suppression: true,
            mic_noise_gate_db: None,
            master_enabled: true,
        }
    }
}

/// How global shortcuts are caught.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyBackend {
    /// The desktop's Global Shortcuts portal first; X11 key grabs on X11
    /// sessions; reading keyboards directly (evdev) for anything the portal
    /// could not bind, when permitted.
    #[default]
    Auto,
    /// Only the Global Shortcuts portal.
    Portal,
    /// Only X11 key grabs (X11 sessions).
    X11,
    /// Only reading the keyboards directly (needs the `input` group).
    Evdev,
    /// No global shortcuts; `cinder-ctl` and in-app keys still work.
    Off,
}

impl HotkeyBackend {
    pub const ALL: [HotkeyBackend; 5] = [HotkeyBackend::Auto, HotkeyBackend::Portal, HotkeyBackend::X11, HotkeyBackend::Evdev, HotkeyBackend::Off];
}

impl std::fmt::Display for HotkeyBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            HotkeyBackend::Auto => "Automatic (recommended)",
            HotkeyBackend::Portal => "Desktop shortcuts portal",
            HotkeyBackend::X11 => "X11 key grabs",
            HotkeyBackend::Evdev => "Keyboard devices (evdev)",
            HotkeyBackend::Off => "Off",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub backend: HotkeyBackend,
    pub save_clip: String,
    pub toggle_recording: String,
    pub pause_recording: String,
    pub screenshot: String,
    pub screenshot_region: String,
    pub toggle_mic: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            backend: HotkeyBackend::Auto,
            save_clip: "Alt+F10".into(),
            toggle_recording: "Alt+F9".into(),
            pause_recording: "Alt+F8".into(),
            screenshot: "Alt+F12".into(),
            screenshot_region: "Alt+Shift+F12".into(),
            toggle_mic: "Alt+M".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    pub clips_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub screenshots_dir: PathBuf,
    pub projects_dir: PathBuf,
    pub filename_template: String,
    pub cleanup: CleanupRules,
}

impl Default for Storage {
    fn default() -> Self {
        let dirs = directories::UserDirs::new();
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let videos = dirs.as_ref().and_then(|d| d.video_dir().map(Path::to_path_buf)).unwrap_or_else(|| home.join("Videos"));
        let pictures =
            dirs.as_ref().and_then(|d| d.picture_dir().map(Path::to_path_buf)).unwrap_or_else(|| home.join("Pictures"));
        let root = videos.join(crate::brand::APP_NAME);
        Self {
            clips_dir: root.join("Clips"),
            sessions_dir: root.join("Sessions"),
            screenshots_dir: pictures.join(crate::brand::APP_NAME),
            projects_dir: root.join("Projects"),
            filename_template: "{game}_{date}_{time}_{mode}".into(),
            cleanup: CleanupRules::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GameAction {
    /// Record the whole session automatically.
    AutoRecord,
    /// Only keep the replay buffer running (the default).
    #[default]
    BufferOnly,
    /// Don't treat it as a game.
    Ignore,
}

impl std::fmt::Display for GameAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            GameAction::AutoRecord => "Record full session",
            GameAction::BufferOnly => "Replay buffer only",
            GameAction::Ignore => "Ignore",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameRule {
    /// Display name used for `{game}` and the library.
    pub name: String,
    /// Matched case-insensitively against the process name or window class.
    pub matcher: String,
    pub action: GameAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Games {
    pub detection_enabled: bool,
    /// Treat any Steam, Proton, Wine, Lutris, Heroic or Gamescope process as a game.
    pub detect_launchers: bool,
    pub default_action: GameAction,
    pub rules: Vec<GameRule>,
}

impl Default for Games {
    fn default() -> Self {
        Self { detection_enabled: true, detect_launchers: true, default_action: GameAction::BufferOnly, rules: Vec::new() }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("could not parse {0}: {1}")]
    Parse(PathBuf, toml::de::Error),
    #[error("could not write {0}: {1}")]
    Write(PathBuf, std::io::Error),
}

impl Config {
    pub fn config_dir() -> PathBuf {
        directories::ProjectDirs::from("", "", APP_ID)
            .map(|d| d.config_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".").join(APP_ID))
    }

    pub fn cache_dir() -> PathBuf {
        directories::ProjectDirs::from("", "", APP_ID)
            .map(|d| d.cache_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join(APP_ID))
    }

    /// Where the library database lives.
    pub fn data_dir() -> PathBuf {
        directories::ProjectDirs::from("", "", APP_ID)
            .map(|d| d.data_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".").join(APP_ID))
    }

    pub fn default_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn themes_dir() -> PathBuf {
        Self::config_dir().join("themes")
    }

    /// Load from `path`; a missing file gives defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).map_err(|e| ConfigError::Parse(path.into(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ConfigError::Read(path.into(), e)),
        }
    }

    /// Write atomically (temp file + rename) so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let err = |e| ConfigError::Write(path.into(), e);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        let text = toml::to_string_pretty(self).expect("config always serialises");
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(err)?;
        std::fs::rename(&tmp, path).map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let c = Config::default();
        assert_eq!(c.capture.container, Container::Mkv);
        assert!(!c.audio.mic_enabled, "mic defaults to off");
        assert_eq!(c.capture.replay_seconds, 120);
        assert_eq!(c.appearance.theme, "Cinder");
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        let c: Config = toml::from_str("[capture]\nreplay_seconds = 300\n").unwrap();
        assert_eq!(c.capture.replay_seconds, 300);
        assert_eq!(c.capture.container, Container::Mkv);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("cinder-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut c = Config::default();
        c.capture.preset = Preset::Custom;
        c.capture.custom.fps = 144;
        c.save(&path).unwrap();
        let back = Config::load(&path).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.capture.profile().fps, 144);
        std::fs::remove_dir_all(dir).ok();
    }
}
