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
    SaveClip,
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
    ApplyConfig(Box<cinder_core::Config>),
    Shutdown,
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
    /// In RAM.
    pub buffer_bytes: u64,
    /// Spilled to disk.
    pub buffer_disk_bytes: u64,
    pub recording: RecordingState,
    pub recording_elapsed: Duration,
    /// True when the current recording was started by game detection.
    pub auto_session: bool,
    pub mic_muted: bool,
    pub game: Option<String>,
    pub encoder: String,
    pub resolution: (u32, u32),
    pub fps: u32,
}

/// Peak levels per track, 0.0 to 1.0: master, game, mic, comms.
pub type TrackLevels = [f32; 4];

#[derive(Debug, Clone)]
pub enum Event {
    Status(EngineStatus),
    Levels(TrackLevels),
    ClipSaved { path: PathBuf, duration: Duration, bytes: u64 },
    RecordingSaved { path: PathBuf, duration: Duration, bytes: u64, auto_session: bool },
    ScreenshotSaved { path: PathBuf, copied_to_clipboard: bool },
    GameDetected(Option<String>),
    /// The screen-share portal issued a token; save it so the picker is skipped next time.
    PortalToken(String),
    /// A small RGBA copy of the screen for the live preview, sent a few
    /// times a second while the window is open.
    Preview(Preview),
    Error(String),
}

#[derive(Clone)]
pub struct Preview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Preview({}x{})", self.width, self.height)
    }
}

/// Shrink a BGRx frame to at most `max_w` wide, averaging 2x2 samples.
pub fn downscale_preview(frame: &crate::media::RawVideoFrame, max_w: u32) -> Preview {
    let (sw, sh) = (frame.width.max(1), frame.height.max(1));
    let w = sw.min(max_w).max(1);
    let h = ((sh as u64 * w as u64 / sw as u64) as u32).max(1);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let px = |x: u32, y: u32| {
        let i = y.min(sh - 1) as usize * frame.stride + x.min(sw - 1) as usize * 4;
        [frame.data[i] as u32, frame.data[i + 1] as u32, frame.data[i + 2] as u32]
    };
    for y in 0..h {
        let sy = (y as u64 * sh as u64 / h as u64) as u32;
        let sy2 = sy + (sh / h).max(1) / 2;
        for x in 0..w {
            let sx = (x as u64 * sw as u64 / w as u64) as u32;
            let sx2 = sx + (sw / w).max(1) / 2;
            let (a, b, c, d) = (px(sx, sy), px(sx2, sy), px(sx, sy2), px(sx2, sy2));
            // Source is BGRx; output RGBA.
            rgba.push(((a[2] + b[2] + c[2] + d[2]) / 4) as u8);
            rgba.push(((a[1] + b[1] + c[1] + d[1]) / 4) as u8);
            rgba.push(((a[0] + b[0] + c[0] + d[0]) / 4) as u8);
            rgba.push(255);
        }
    }
    Preview { width: w, height: h, rgba }
}
