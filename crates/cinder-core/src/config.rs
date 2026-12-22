//! The single `config.toml` file. Every section has defaults, so a missing or
//! partial file always loads.

use crate::brand::APP_ID;
use crate::cleanup::CleanupRules;
use crate::ipc::Action;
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
    pub feedback: Feedback,
    pub updates: Updates,
    /// The keystroke overlay.
    pub overlay: crate::overlay::Overlay,
}

/// "2:00", "45s", "1:30" for a number of seconds.
pub fn fmt_secs(secs: u32) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs.is_multiple_of(60) && secs < 3600 {
        format!("{} min", secs / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// When a desktop notification is shown for a saved clip or recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NotifyWhen {
    /// Every time, so it shows over a game too.
    #[default]
    Always,
    /// Only while Cinder's window is closed (the in-app toast covers the rest).
    WhenHidden,
    Never,
}

impl NotifyWhen {
    pub const ALL: [NotifyWhen; 3] = [NotifyWhen::Always, NotifyWhen::WhenHidden, NotifyWhen::Never];
}

impl std::fmt::Display for NotifyWhen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotifyWhen::Always => "Always",
            NotifyWhen::WhenHidden => "Only when the window is closed",
            NotifyWhen::Never => "Never",
        })
    }
}

/// How a save is announced besides the in-app toast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Feedback {
    /// Play a sound when a clip is saved.
    pub sound: bool,
    /// A sound file to play instead of the built-in chime (its first few
    /// seconds). `None` plays the chime.
    pub sound_file: Option<PathBuf>,
    /// 0.0 to 1.0.
    pub sound_volume: f32,
    /// Desktop notifications for saved clips and recordings.
    pub notify: NotifyWhen,
}

impl Default for Feedback {
    fn default() -> Self {
        Self { sound: true, sound_file: None, sound_volume: 0.6, notify: NotifyWhen::Always }
    }
}

impl Feedback {
    /// Folder custom save sounds are copied into, so they keep working when
    /// the original file moves.
    pub fn sounds_dir() -> PathBuf {
        Config::config_dir().join("sounds")
    }
}

/// Checking GitHub for a newer release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    /// Check at most once a day, when Cinder starts.
    pub check: bool,
    /// Unix time of the last check, so restarts don't ask again.
    pub last_checked: i64,
    /// A release the user chose to skip; it is not announced again.
    pub skipped_version: String,
}

impl Default for Updates {
    fn default() -> Self {
        Self { check: true, last_checked: 0, skipped_version: String::new() }
    }
}

impl Updates {
    pub const INTERVAL_SECS: i64 = 24 * 60 * 60;

    /// Whether a start-up check is due at `now` (unix seconds).
    pub fn due(&self, now: i64) -> bool {
        self.check && (now - self.last_checked >= Self::INTERVAL_SECS || now < self.last_checked)
    }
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
    /// Kept so older settings files still load; `on_close` decides.
    pub close_to_tray: bool,
    /// What closing the window does.
    pub on_close: CloseAction,
    /// Start with the desktop session (an XDG autostart entry).
    pub start_on_login: bool,
    /// Quick actions shown at the top of the tray menu, in order. Actions
    /// this version no longer has (e.g. markers) are dropped on load.
    #[serde(deserialize_with = "lenient_actions")]
    pub tray_actions: Vec<Action>,
    /// The first-run setup has been completed or skipped. Settings files
    /// from before the setup existed count as done.
    #[serde(default = "yes")]
    pub setup_done: bool,
}

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    /// Ask each time (with a way to remember the answer).
    #[default]
    Ask,
    /// Keep running in the tray; the replay buffer keeps going.
    Tray,
    /// Quit completely.
    Quit,
}

fn yes() -> bool {
    true
}

/// A list of actions, skipping any this version doesn't know.
fn lenient_actions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Action>, D::Error> {
    let raw: Vec<toml::Value> = Deserialize::deserialize(d)?;
    Ok(raw.into_iter().filter_map(|v| v.try_into().ok()).collect())
}

impl General {
    /// Actions that make sense as tray shortcuts.
    pub const TRAY_CHOICES: [crate::ipc::Action; 8] = [
        Action::SaveClip,
        Action::ToggleRecording,
        Action::TogglePause,
        Action::Screenshot,
        Action::ScreenshotRegion,
        Action::ScreenshotWindow,
        Action::ToggleMic,
        Action::ToggleReplay,
    ];
}

impl Default for General {
    fn default() -> Self {
        use crate::ipc::Action;
        Self {
            start_minimized: false,
            close_to_tray: true,
            on_close: CloseAction::Ask,
            start_on_login: false,
            setup_done: false,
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
    /// Whether `custom` has been looked at since presets go by quality.
    /// (Not there, so false, in files from before.)
    #[serde(default)]
    pub by_quality: bool,
    pub replay_enabled: bool,
    /// How much the buffer holds (its maximum length).
    pub replay_seconds: u32,
    /// How much the Save clip key saves by default. `None` saves the whole
    /// buffer. Extra clip keys save their own lengths.
    // TOML leaves `None` out, so a missing value must read back as `None`
    // (the whole buffer), not as the new-install default.
    #[serde(default)]
    pub clip_seconds: Option<u32>,
    /// Empty the buffer once a clip is saved, so the next clip starts after
    /// this one instead of overlapping it.
    pub clear_after_save: bool,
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
    /// Take frames on the graphics card when the desktop and encoder allow
    /// it (smoothest); off copies every frame to memory, for drivers that
    /// misbehave.
    pub gpu_capture: bool,
    /// The graphics card to encode on (a `/dev/dri/renderD*` node); `None`
    /// takes the first. For systems with more than one.
    pub gpu_device: Option<String>,
    pub screenshot_format: ImageFormat,
    pub screenshot_to_clipboard: bool,
    /// Portal restore token so the monitor picker only shows once.
    pub portal_restore_token: Option<String>,
    /// Only buffer and record while a detected game is in front (focused or
    /// fullscreen). Capture pauses on the desktop and in other apps, and the
    /// buffer picks up where it left off when you return to the game.
    pub games_only: bool,
    /// Apps that are never recorded: while one is in front, capture pauses
    /// (video and audio), and its own sound is kept off every audio track at
    /// all times. Matched case-insensitively against process names, Flatpak
    /// ids, window classes and window titles.
    pub blocked_apps: Vec<String>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            preset: Preset::Balanced1080p60,
            custom: Preset::Balanced1080p60.profile(),
            by_quality: true,
            replay_enabled: true,
            replay_seconds: 120,
            // A minute per clip from a two-minute buffer, and a fresh start
            // after each save, so clips never repeat each other.
            clip_seconds: Some(60),
            clear_after_save: true,
            replay_ram_limit_mb: 1536,
            replay_spill_to_disk: true,
            replay_disk_limit_mb: 16384,
            container: Container::Mkv,
            auto_convert_mp4: false,
            include_buffer_in_recordings: false,
            gpu_capture: true,
            gpu_device: None,
            screenshot_format: ImageFormat::Png,
            screenshot_to_clipboard: true,
            portal_restore_token: None,
            games_only: false,
            blocked_apps: Vec::new(),
        }
    }
}

impl Capture {
    pub const REPLAY_RANGE: std::ops::RangeInclusive<u32> = 15..=1800;
    /// Shortest clip a key may save.
    pub const MIN_CLIP_SECS: u32 = 5;

    /// What Save clip saves, in seconds: the clip length, never more than
    /// the buffer holds.
    pub fn clip_length(&self) -> u32 {
        self.clip_seconds.map(|s| s.clamp(Self::MIN_CLIP_SECS, self.replay_seconds.max(Self::MIN_CLIP_SECS))).unwrap_or(self.replay_seconds)
    }

    /// What the replay buffer will cost with these settings.
    pub fn buffer_estimate(&self) -> BufferEstimate {
        use crate::preset::{EncoderBackend, HdrMode};
        const AUDIO_TRACKS: u64 = 4;
        // AAC and Opus send about 47 packets a second per track at 48 kHz.
        const AUDIO_PACKETS_PER_S: u64 = 47;
        // Bookkeeping per packet in the ring (see `PACKET_OVERHEAD`).
        const PACKET_COST: u64 = 64;
        let p = self.profile();
        let mut media = p.estimated_bytes_per_second(AUDIO_TRACKS as u32) as f64;
        // A fixed quantiser spends more bits on 10-bit and HDR footage; the
        // other modes are held to their bitrate either way.
        if p.rate_control == crate::preset::RateControl::Cqp {
            if p.bit_depth >= 10 {
                media *= 1.15;
            }
            if p.hdr != HdrMode::Off {
                media *= 1.10;
            }
        }
        let packets = (p.fps as u64 + AUDIO_TRACKS * AUDIO_PACKETS_PER_S) * PACKET_COST;
        let per_second = media as u64 + packets;
        let total = per_second * self.replay_seconds as u64;
        let ram_limit = self.replay_ram_limit_mb as u64 * 1_000_000;
        let ram = total.min(ram_limit);
        let disk = if self.replay_spill_to_disk { (total - ram).min(self.replay_disk_limit_mb as u64 * 1_000_000) } else { 0 };
        // Frames in flight: a few captured frames (4 bytes a pixel, 8- or
        // 10-bit) plus the encoder's surfaces (NV12, or P010 for 10-bit).
        let px = p.width as u64 * p.height as u64;
        let enc_bytes_per_px_x2: u64 = if p.bit_depth >= 10 { 6 } else { 3 };
        let surfaces = 8 + p.b_frames as u64;
        let frames = px * 4 * 4 + px * enc_bytes_per_px_x2 * surfaces / 2;
        BufferEstimate { per_second, total, ram, disk, frames, frames_on_gpu: p.backend != EncoderBackend::Software, holds_secs: (ram + disk).checked_div(per_second).unwrap_or(0) as u32 }
    }

    /// The blocklist without blank entries, lower-cased.
    pub fn blocked(&self) -> Vec<String> {
        self.blocked_apps.iter().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect()
    }

    /// The profile actually in use.
    pub fn profile(&self) -> EncoderProfile {
        match self.preset {
            Preset::Custom => self.custom.clone(),
            p => p.profile(),
        }
    }
}

/// A rough forecast of the replay buffer's memory use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BufferEstimate {
    /// Encoded footage per second, packet bookkeeping included.
    pub per_second: u64,
    /// The whole buffer at its full length.
    pub total: u64,
    /// Of that, in RAM (never more than the memory limit).
    pub ram: u64,
    /// Of that, spilled to disk.
    pub disk: u64,
    /// Frames being captured and encoded at any moment.
    pub frames: u64,
    /// Those frames live in video memory (hardware encoders) rather than RAM.
    pub frames_on_gpu: bool,
    /// How many seconds actually fit within the RAM and disk limits.
    pub holds_secs: u32,
}


#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    /// Give each app in `app_tracks` its own track, kept off the Game track.
    /// (Before 2.0 these all shared one "External" track.)
    #[serde(alias = "external_enabled", alias = "comms_enabled")]
    pub app_tracks_enabled: bool,
    /// One track each, in this order, after Game and Mic. An app on the list
    /// that never plays still gets a (silent) track, so a file's layout
    /// never depends on what happened to be running.
    #[serde(alias = "external_apps", alias = "comms_apps")]
    pub app_tracks: Vec<String>,
    /// Games whose sound is left out of the Game track (by name), live.
    pub muted_games: Vec<String>,
    /// Names the user gave app tracks, by the app they record (as in
    /// `app_tracks`). Only the name shown and written changes: the app is
    /// still found by what it really is.
    pub track_names: std::collections::BTreeMap<String, String>,
    pub mic_enabled: bool,
    /// PipeWire `node.name` of the microphone; `None` follows the system's
    /// default input.
    pub mic_device: Option<String>,
    pub mic_gain_db: f32,
    /// Fold the microphone to mono (both channels carry the average), for
    /// mics that only fill one side.
    pub mic_mono: bool,
    pub mic_noise_suppression: bool,
    pub mic_noise_gate_db: Option<f32>,
    pub master_enabled: bool,
    /// Desktop against microphone in the Master mix, -1.0 to 1.0. Negative
    /// turns the microphone down, positive turns the desktop (Game and the
    /// app tracks) down; 0 leaves both at full level. The separate tracks are
    /// not affected.
    pub mix_balance: f32,
    /// Moves every audio track against the video when files are written,
    /// in milliseconds. Positive delays the audio, negative makes it earlier.
    pub sync_offset_ms: i32,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            // No app is recorded until it is picked; one that is gets a track
            // of its own straight away.
            app_tracks_enabled: true,
            app_tracks: Vec::new(),
            muted_games: Vec::new(),
            track_names: Default::default(),
            mic_enabled: false,
            mic_device: None,
            mic_gain_db: 0.0,
            mic_mono: false,
            mic_noise_suppression: false,
            mic_noise_gate_db: None,
            master_enabled: true,
            mix_balance: 0.0,
            sync_offset_ms: 0,
        }
    }
}

impl Audio {
    /// The sync offset is kept within this many milliseconds either way.
    pub const SYNC_RANGE_MS: i32 = 1000;
    /// More apps than this would fill every file with mostly empty tracks.
    pub const MAX_APP_TRACKS: usize = 16;

    /// The apps that get a track of their own, in track order: trimmed,
    /// lower-cased, without repeats, capped at [`Self::MAX_APP_TRACKS`].
    /// Empty while app tracks are switched off.
    /// The name the user gave an app's track, if any.
    pub fn track_name(&self, entry: &str) -> Option<&str> {
        self.track_names.get(&entry.trim().to_ascii_lowercase()).map(|s| s.trim()).filter(|s| !s.is_empty())
    }

    pub fn app_track_list(&self) -> Vec<String> {
        if !self.app_tracks_enabled {
            return Vec::new();
        }
        let mut out: Vec<String> = Vec::new();
        for a in &self.app_tracks {
            let a = a.trim().to_ascii_lowercase();
            if !a.is_empty() && !out.contains(&a) && out.len() < Self::MAX_APP_TRACKS {
                out.push(a);
            }
        }
        out
    }

    /// Linear gains for (desktop, microphone) in the Master mix. The side
    /// the balance leans away from fades on a squared curve, which sounds
    /// even across the slider; the other side stays at full level.
    pub fn balance_gains(&self) -> (f32, f32) {
        let b = if self.mix_balance.is_finite() { self.mix_balance.clamp(-1.0, 1.0) } else { 0.0 };
        let fade = |x: f32| (1.0 - x).powi(2);
        if b >= 0.0 { (fade(b), 1.0) } else { (1.0, fade(-b)) }
    }

    pub fn sync_offset_us(&self) -> i64 {
        self.sync_offset_ms.clamp(-Self::SYNC_RANGE_MS, Self::SYNC_RANGE_MS) as i64 * 1000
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

/// An extra clip key: saves only the last `seconds` of the buffer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClipKey {
    pub keys: String,
    pub seconds: u32,
    /// Turned off: kept, but does nothing.
    #[serde(default)]
    pub off: bool,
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
    /// More clip keys, each with its own length.
    pub extra_clips: Vec<ClipKey>,
    /// Shortcuts turned off. They keep their keys, but aren't listened for,
    /// and what they are for is greyed out.
    pub off: Vec<Action>,
}

impl Hotkeys {
    /// Whether `action` is on. Only actions with a shortcut can be off.
    pub fn is_on(&self, action: Action) -> bool {
        let of = match action {
            Action::StartRecording | Action::StopRecording => Action::ToggleRecording,
            Action::ScreenshotWindow => Action::Screenshot,
            a => a,
        };
        !self.off.contains(&of)
    }

    pub fn set_on(&mut self, action: Action, on: bool) {
        self.off.retain(|a| *a != action);
        if !on {
            self.off.push(action);
        }
    }

    /// The keys that save a clip, if they are set and on.
    pub fn clip_key(&self) -> Option<&str> {
        Some(self.save_clip.trim()).filter(|k| !k.is_empty() && self.is_on(Action::SaveClip))
    }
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
            extra_clips: Vec::new(),
            off: Vec::new(),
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
    /// Put clips and recordings in a folder per game (inside the Clips and
    /// Sessions folders). Captures with no game stay at the top.
    pub per_game_folders: bool,
    /// The size limit for chat copies, in MB: 20 (Discord free), 50 (Nitro
    /// Basic) or 500 (Nitro).
    pub share_limit_mb: u32,
    pub cleanup: CleanupRules,
}

impl Storage {
    /// The size limit for chat copies, in bytes.
    pub fn share_limit_bytes(&self) -> u64 {
        self.share_limit_mb.max(1) as u64 * 1024 * 1024
    }

    /// The folder a capture of `game` goes in, under `root`.
    pub fn folder_for(&self, root: &Path, game: Option<&str>) -> PathBuf {
        match game.map(crate::template::sanitize).filter(|g| !g.is_empty() && self.per_game_folders) {
            Some(g) => root.join(g),
            None => root.to_path_buf(),
        }
    }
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
            filename_template: crate::template::DEFAULT_TEMPLATE.into(),
            per_game_folders: true,
            share_limit_mb: 20,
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
    /// Never taken for a game, whatever else says so: the exact name of a
    /// game, or of its program, Flatpak or window class.
    pub excluded: Vec<String>,
}

impl Games {
    /// Whether an app known by `name` is on the exclusion list.
    pub fn excludes(&self, name: &str) -> bool {
        let name = name.trim();
        !name.is_empty() && self.excluded.iter().any(|e| e.trim().to_lowercase() == name.to_lowercase())
    }
}

impl Default for Games {
    fn default() -> Self {
        Self { detection_enabled: true, detect_launchers: true, default_action: GameAction::BufferOnly, rules: Vec::new(), excluded: Vec::new() }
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
            Ok(s) => {
                let mut c: Self = toml::from_str(&s).map_err(|e| ConfigError::Parse(path.into(), e))?;
                // The old long default becomes the new short one; a
                // template the user wrote themselves is kept.
                if c.storage.filename_template == crate::template::OLD_DEFAULT_TEMPLATE {
                    c.storage.filename_template = crate::template::DEFAULT_TEMPLATE.into();
                }
                // Discord's free limit went from 10 MB to 20 MB; 10 was only
                // ever the free choice, so it follows.
                if c.storage.share_limit_mb == 10 {
                    c.storage.share_limit_mb = 20;
                }
                // Presets now record to a quality, within their bitrate. Own
                // values whose bitrate came with a preset follow, once; a
                // bitrate the user chose is kept, and so is going back.
                if !c.capture.by_quality {
                    if c.capture.custom.is_old_preset_rate() {
                        c.capture.custom.rate_control = crate::preset::RateControl::Quality;
                    }
                    c.capture.by_quality = true;
                }
                Ok(c)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ConfigError::Read(path.into(), e)),
        }
    }

    /// Copy a settings file that could not be read to one beside it, so
    /// saving can't lose what is in it. Returns the copy; the same contents
    /// are only ever kept once.
    pub fn keep_unreadable(path: &Path) -> std::io::Result<PathBuf> {
        let was = std::fs::read(path)?;
        let mut n = 1;
        loop {
            let to = path.with_extension(if n == 1 { "broken.toml".to_string() } else { format!("broken-{n}.toml") });
            match std::fs::read(&to) {
                Ok(kept) if kept == was => return Ok(to),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // (Never over a file made in the meantime.)
                    let mut f = std::fs::File::create_new(&to)?;
                    std::io::Write::write_all(&mut f, &was).and_then(|()| f.sync_all()).inspect_err(|_| _ = std::fs::remove_file(&to))?;
                    return Ok(to);
                }
                _ => n += 1,
            }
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
    fn unreadable_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("cinder-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[capture\nreplay_seconds = 300").unwrap();
        assert!(Config::load(&path).is_err());
        let kept = Config::keep_unreadable(&path).unwrap();
        assert_eq!(Config::keep_unreadable(&path).unwrap(), kept, "started twice, kept once");
        Config::default().save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "[capture\nreplay_seconds = 300");
        std::fs::write(&path, "another = [").unwrap();
        let second = Config::keep_unreadable(&path).unwrap();
        assert_ne!(second, kept, "an earlier copy is never written over");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "[capture\nreplay_seconds = 300");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        let c: Config = toml::from_str("[capture]\nreplay_seconds = 300\n").unwrap();
        assert_eq!(c.capture.replay_seconds, 300);
        assert_eq!(c.capture.container, Container::Mkv);
    }

    #[test]
    fn old_discord_free_limit_moves_to_20_mb() {
        let dir = std::env::temp_dir().join(format!("cinder-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[storage]\nshare_limit_mb = 10\n").unwrap();
        assert_eq!(Config::load(&path).unwrap().storage.share_limit_mb, 20);
        std::fs::write(&path, "[storage]\nshare_limit_mb = 50\n").unwrap();
        assert_eq!(Config::load(&path).unwrap().storage.share_limit_mb, 50, "Nitro choices are kept");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Config::default().storage.share_limit_mb, 20);
    }

    #[test]
    fn app_tracks_list_and_old_external_keys() {
        let c: Config = toml::from_str("[audio]\nexternal_enabled = true\nexternal_apps = [\" Discord\", \"discord\", \"\", \"spotify\"]\n").unwrap();
        assert_eq!(c.audio.app_track_list(), vec!["discord".to_string(), "spotify".to_string()], "trimmed, lower-cased, no repeats");
        let mut a = c.audio.clone();
        a.app_tracks = (0..40).map(|i| format!("app{i}")).collect();
        assert_eq!(a.app_track_list().len(), Audio::MAX_APP_TRACKS);
        a.app_tracks_enabled = false;
        assert!(a.app_track_list().is_empty());
    }

    #[test]
    fn old_comms_keys_still_load() {
        let c: Config = toml::from_str("[audio]\ncomms_enabled = true\ncomms_apps = [\"discord\"]\n").unwrap();
        assert!(c.audio.app_tracks_enabled);
        assert_eq!(c.audio.app_tracks, vec!["discord".to_string()]);
    }

    #[test]
    fn a_new_setup_adds_nothing_unasked() {
        let c = Config::default();
        assert!(c.audio.app_track_list().is_empty() && !c.audio.mic_mono && !c.audio.mic_noise_suppression);
        assert_eq!(c.feedback.notify, NotifyWhen::Always);
        // What was saved before stays as it was.
        let old: Config = toml::from_str("[audio]\napp_tracks = [\"discord\"]\nmic_mono = true\n[feedback]\nnotify = \"when_hidden\"\n").unwrap();
        assert!(old.audio.mic_mono && old.audio.app_track_list() == ["discord"] && old.feedback.notify == NotifyWhen::WhenHidden);
    }

    #[test]
    fn balance_fades_only_one_side() {
        let mut a = Audio::default();
        assert_eq!(a.balance_gains(), (1.0, 1.0));
        a.mix_balance = 0.5;
        assert_eq!(a.balance_gains(), (0.25, 1.0));
        a.mix_balance = -1.0;
        assert_eq!(a.balance_gains(), (1.0, 0.0));
        a.mix_balance = f32::NAN;
        assert_eq!(a.balance_gains(), (1.0, 1.0));
        a.sync_offset_ms = -5000;
        assert_eq!(a.sync_offset_us(), -1_000_000);
    }

    #[test]
    fn clip_length_is_independent_but_bounded() {
        let mut c = Capture::default();
        assert_eq!(c.clip_length(), 60, "a minute of a two-minute buffer by default");
        c.clip_seconds = None;
        assert_eq!(c.clip_length(), 120, "or the whole buffer");
        // Whole buffer survives a save and load (TOML drops `None`).
        let cfg = Config { capture: c.clone(), ..Default::default() };
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.capture.clip_seconds, None);
        c.clip_seconds = Some(30);
        assert_eq!(c.clip_length(), 30);
        c.clip_seconds = Some(600);
        assert_eq!(c.clip_length(), 120, "never longer than the buffer");
        c.clip_seconds = Some(1);
        assert_eq!(c.clip_length(), Capture::MIN_CLIP_SECS);
    }

    #[test]
    fn estimate_grows_with_quality_and_splits_ram_and_disk() {
        let mut c = Capture { replay_seconds: 600, ..Default::default() };
        let base = c.buffer_estimate();
        assert!(base.total > 0 && base.ram <= c.replay_ram_limit_mb as u64 * 1_000_000);
        assert_eq!(base.ram + base.disk, base.total.min(base.ram + c.replay_disk_limit_mb as u64 * 1_000_000));
        c.preset = Preset::Quality4k60;
        let big = c.buffer_estimate();
        assert!(big.total > base.total && big.frames > base.frames);
        // 10-bit costs more in constant-quality mode, and more frame memory.
        c.preset = Preset::Custom;
        c.custom = Preset::Balanced1080p60.profile();
        c.custom.rate_control = crate::preset::RateControl::Cqp;
        let eight = c.buffer_estimate();
        c.custom.bit_depth = 10;
        let ten = c.buffer_estimate();
        assert!(ten.per_second > eight.per_second && ten.frames > eight.frames);
        c.replay_spill_to_disk = false;
        assert_eq!(c.buffer_estimate().disk, 0);
    }

    #[test]
    fn per_game_folders() {
        let mut s = Storage::default();
        let root = Path::new("/v");
        assert_eq!(s.folder_for(root, Some("Deep Rock: Galactic")), Path::new("/v/Deep Rock_ Galactic"));
        assert_eq!(s.folder_for(root, None), root);
        assert_eq!(s.folder_for(root, Some("  ")), root);
        s.per_game_folders = false;
        assert_eq!(s.folder_for(root, Some("Doom")), root);
    }

    #[test]
    fn settings_from_before_thread_two_still_load() {
        let c: Config = toml::from_str("[general]\nnotifications = false\n[capture]\nreplay_seconds = 300\n").unwrap();
        assert_eq!(c.capture.replay_seconds, 300);
        assert_eq!(c.capture.clip_seconds, None);
        assert!(c.storage.per_game_folders && c.feedback.sound && c.updates.check);
        assert!(c.hotkeys.extra_clips.is_empty());
    }

    #[test]
    fn old_files_skip_setup_and_new_ones_do_not() {
        assert!(!Config::default().general.setup_done);
        let c: Config = toml::from_str("[general]\nclose_to_tray = true\n").unwrap();
        assert!(c.general.setup_done);
    }

    #[test]
    fn update_checks_are_daily() {
        let u = Updates { last_checked: 1_000_000, ..Default::default() };
        assert!(!u.due(1_000_000 + 3600));
        assert!(u.due(1_000_000 + Updates::INTERVAL_SECS));
        assert!(u.due(10), "clock went backwards");
        assert!(!Updates { check: false, ..u }.due(i64::MAX));
    }

    #[test]
    fn blocklist_is_normalised() {
        let c = Capture { blocked_apps: vec![" KeePassXC ".into(), "".into(), "Signal".into()], ..Default::default() };
        assert_eq!(c.blocked(), vec!["keepassxc".to_string(), "signal".to_string()]);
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

    #[test]
    fn own_values_from_a_preset_go_by_quality_once() {
        use crate::preset::RateControl;
        let dir = std::env::temp_dir().join(format!("cinder-quality-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let old = |kbps: u32, max: u32| format!("[capture]\npreset = \"custom\"\n[capture.custom]\nwidth = 2560\nheight = 1440\nfps = 120\nrate_control = \"vbr\"\nbitrate_kbps = {kbps}\nmax_bitrate_kbps = {max}\nqp = 24\n");
        std::fs::write(&path, old(45_000, 60_000)).unwrap();
        let mut c = Config::load(&path).unwrap();
        assert_eq!((c.capture.custom.rate_control, c.capture.custom.fps), (RateControl::Quality, 120));
        // Going back to a bitrate is the user's to do, and stays.
        c.capture.custom.rate_control = RateControl::Vbr;
        std::fs::write(&path, toml::to_string(&c).unwrap()).unwrap();
        assert_eq!(Config::load(&path).unwrap().capture.custom.rate_control, RateControl::Vbr);
        // So does a bitrate of one's own.
        std::fs::write(&path, old(33_000, 50_000)).unwrap();
        assert_eq!(Config::load(&path).unwrap().capture.custom.rate_control, RateControl::Vbr);
        std::fs::remove_dir_all(dir).ok();
    }
}
