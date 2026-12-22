//! Messages between the UI and the engine.

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotKind {
    Monitor,
    Window,
    Region,
}

#[derive(Debug, Clone)]
pub enum Command {
    /// Save the clip length set in Capture settings.
    SaveClip,
    /// Save only the last this many seconds (extra clip keys).
    SaveClipFor(u32),
    StartRecording,
    StopRecording,
    ToggleRecording,
    PauseRecording,
    ResumeRecording,
    TogglePause,
    Screenshot(ScreenshotKind),
    SetReplayEnabled(bool),
    ToggleMic,
    /// Send audio levels (only while the window is visible).
    SetMetering(bool),
    /// Send live preview frames no larger than this (only while the preview
    /// is on screen), or stop sending them with `None`.
    SetPreview(Option<PreviewSize>),
    /// Close the current screen share and ask the desktop which screen to
    /// share again (the only time the picker is shown on purpose).
    ReselectSource,
    ApplyConfig(Box<cinder_core::Config>),
    Shutdown,
}

/// The largest preview the UI can show, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewSize {
    pub max_width: u32,
    pub max_height: u32,
    pub fps: u32,
}

/// The screen-share session, which outlives encoder and audio restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureState {
    /// No session (capture not needed, or the share was ended).
    #[default]
    Off,
    /// Waiting for the desktop (the share prompt may be on screen).
    Starting,
    /// Frames are flowing.
    Live,
    /// The session is open but paused because nothing needs frames.
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingState {
    #[default]
    Idle,
    Recording,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineStatus {
    pub backend: &'static str,
    pub replay_enabled: bool,
    /// How much footage is in the buffer right now.
    pub buffered: Duration,
    pub buffer_target: Duration,
    /// The buffer has reached its length and now slides: old footage
    /// leaves as new arrives. Steady once set (cleared with the buffer).
    pub buffer_full: bool,
    /// In RAM.
    pub buffer_bytes: u64,
    /// Spilled to disk.
    pub buffer_disk_bytes: u64,
    pub recording: RecordingState,
    pub recording_elapsed: Duration,
    /// True when the current recording was started by game detection.
    pub auto_session: bool,
    pub mic_muted: bool,
    /// Why nothing is being buffered or recorded right now (games-only
    /// capture, or an app on the never-record list in front), if so.
    pub capture_paused: Option<String>,
    pub game: Option<String>,
    pub capture: CaptureState,
    /// Counts screen-share sessions opened since start. It only goes up when
    /// the desktop's share prompt could appear, never on settings changes.
    pub capture_session: u64,
    pub encoder: String,
    pub resolution: (u32, u32),
    pub fps: u32,
    /// All memory the app is using (resident set), for the UI.
    pub app_memory: u64,
    /// The audio tracks being written, by title, in file order (the meters
    /// follow this order).
    pub audio_tracks: Vec<String>,
    /// Audio settings were changed during a recording: the track layout and
    /// which app goes where switch together when it stops.
    pub audio_pending: bool,
    /// The shared screen's short name, as the system calls it.
    pub screen: Option<String>,
    /// The shared screen's own size, as the desktop sends it (the file's
    /// size is `resolution`).
    pub screen_size: Option<(u32, u32)>,
}

/// An app playing sound right now, and where its sound goes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayingApp {
    /// The PipeWire node of the stream (an app can have several).
    pub node: u32,
    /// What to show: the app's own name, else its program name.
    pub name: String,
    /// What to put on a list to match it (program name or app id).
    pub matcher: String,
    /// The track it is recorded on ("Game", or its own track's title);
    /// `None` when it is not recorded.
    pub track: Option<String>,
    /// The running game it belongs to, if any.
    pub game: Option<String>,
    /// On the never-record list.
    pub blocked: bool,
    /// What identifies its stream, for telling games apart.
    pub pid: Option<u32>,
    pub binary: String,
    pub app_id: String,
}

/// Resident memory of this process, from `/proc/self/statm`.
pub fn process_memory() -> u64 {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()))
        .map(|pages| pages * page)
        .unwrap_or(0)
}

/// One meter reading over the last ~30 ms, linear 0.0 to 1.0.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Level {
    /// Highest sample.
    pub peak: f32,
    /// Root mean square: how loud it sounds, steadier than the peak.
    pub rms: f32,
}

/// Levels for the meters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackLevels {
    /// What each track records, in the order of
    /// [`EngineStatus::audio_tracks`]. The mic track is after gain,
    /// suppression, the gate and mute, so it reads silent when gated or
    /// muted, exactly like the file.
    pub tracks: Vec<Level>,
    /// The microphone as it comes in (after gain, before suppression, the
    /// gate and mute), for setting the gate threshold.
    pub mic_input: Level,
}

#[derive(Debug, Clone)]
pub enum Event {
    Status(EngineStatus),
    Levels(TrackLevels),
    /// The apps playing sound changed.
    Playing(Vec<PlayingApp>),
    /// A clip is being written to `path`. [`Event::ClipSaved`] or
    /// [`Event::ClipFailed`] follows.
    ClipSaving { path: PathBuf },
    ClipFailed { path: PathBuf, error: String },
    /// A copy of a clip in another format was made beside it.
    CopyMade { path: PathBuf },
    ClipSaved {
        path: PathBuf,
        duration: Duration,
        bytes: u64,
        /// The game it was saved for (and whose folder it went in).
        game: Option<String>,
        /// The buffer was emptied after this save.
        buffer_cleared: bool,
        /// The wall-clock moment the clip's first frame shows (for lining up
        /// the keystroke overlay).
        started: std::time::SystemTime,
    },
    RecordingSaved { path: PathBuf, duration: Duration, bytes: u64, auto_session: bool, game: Option<String>, started: std::time::SystemTime },
    ScreenshotSaved { path: PathBuf, copied_to_clipboard: bool },
    /// A capture left unfinished by a crash was saved at the next start.
    Recovered { path: PathBuf, duration: Duration, bytes: u64, session: bool, clip: bool, game: Option<String>, started: std::time::SystemTime },
    GameDetected(Option<String>),
    /// The screen-share portal issued a token; save it so the picker is
    /// skipped next time. `None` forgets it (the user chose a new screen).
    PortalToken(Option<String>),
    /// The live preview: a scaled copy of the screen, sent up to `fps`
    /// times a second while the preview is on screen. Uploaded to the GPU
    /// as is (BGRx), so the UI does no per-pixel work.
    Preview(std::sync::Arc<crate::media::frame::VideoFrame>),
    /// A settings change will apply when the current recording stops.
    Deferred(String),
    Error(String),
}
