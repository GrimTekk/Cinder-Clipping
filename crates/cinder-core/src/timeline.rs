//! The Editor's timeline: a video lane of clips played back to back, the
//! audio lanes those clips carry, and a music lane of imported audio placed
//! at any time.
//!
//! This is only the document and its edits. Rendering lives in
//! `cinder_engine::media::render`, which turns a [`Timeline`] into one
//! FFmpeg filter graph.

use crate::config::Container;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Slowest and fastest playback speeds a clip can have.
pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;
/// Shortest piece of source a clip may keep, in seconds.
pub const MIN_CLIP: f64 = 0.1;
/// Speeds offered as one-tap choices.
pub const SPEED_STEPS: [f64; 7] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0];

/// One piece of a video file on the video lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub source: PathBuf,
    /// Length of the whole source file, in seconds.
    pub source_duration: f64,
    /// The kept range of the source, in source seconds.
    pub in_s: f64,
    pub out_s: f64,
    /// Playback speed, 0.25 to 4.
    pub speed: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// How many audio streams the source has. Lane `k` plays stream `k`.
    pub audio_tracks: u32,
    /// The titles of those streams ("Master", "Game", "Discord"…), when
    /// the file has them.
    #[serde(default)]
    pub audio_names: Vec<String>,
}

impl Clip {
    /// Length on the timeline, after speed.
    pub fn duration(&self) -> f64 {
        (self.out_s - self.in_s).max(0.0) / self.speed
    }

    pub fn name(&self) -> String {
        file_label(&self.source)
    }

    /// Source time shown at `offset` seconds into the clip on the timeline.
    pub fn source_at(&self, offset: f64) -> f64 {
        (self.in_s + offset.clamp(0.0, self.duration()) * self.speed).min(self.out_s)
    }
}

/// Imported audio on the music lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub id: u64,
    pub source: PathBuf,
    pub source_duration: f64,
    pub in_s: f64,
    pub out_s: f64,
    /// Where it starts on the timeline.
    pub at: f64,
    pub gain_db: f32,
}

impl AudioClip {
    pub fn duration(&self) -> f64 {
        (self.out_s - self.in_s).max(0.0)
    }
    pub fn end(&self) -> f64 {
        self.at + self.duration()
    }
    pub fn name(&self) -> String {
        file_label(&self.source)
    }
}

/// How heavy a text's letters are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextWeight {
    Regular,
    SemiBold,
    #[default]
    Bold,
}

/// What keeps a text readable over the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextBacking {
    None,
    Shadow,
    #[default]
    Outline,
    Box,
}

/// Words shown over the picture for a while. Sizes and places are shares of
/// the picture, so they hold at any output resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextItem {
    pub id: u64,
    pub text: String,
    /// Timeline start and length, in seconds.
    pub at: f64,
    pub len: f64,
    /// The middle of the text, 0 to 1 across and down the picture.
    pub x: f32,
    pub y: f32,
    /// Letter size, as a share of the picture's height.
    pub size: f32,
    /// 0xRRGGBB
    pub color: u32,
    pub weight: TextWeight,
    pub backing: TextBacking,
}

impl Default for TextItem {
    fn default() -> Self {
        Self { id: 0, text: String::new(), at: 0.0, len: 3.0, x: 0.5, y: 0.82, size: 0.08, color: 0xFFFFFF, weight: TextWeight::default(), backing: TextBacking::default() }
    }
}

impl TextItem {
    /// Line height, outline, shadow and box padding, in letter sizes.
    pub const LINE: f32 = 1.2;
    pub const OUTLINE: f32 = 0.07;
    pub const SHADOW: f32 = 0.05;
    pub const PAD_X: f32 = 0.35;
    pub const PAD_Y: f32 = 0.12;
    /// How see-through the shadow and box are.
    pub const SHADE: f32 = 0.6;

    pub fn end(&self) -> f64 {
        self.at + self.len
    }
    pub fn shows_at(&self, t: f64) -> bool {
        t >= self.at && t < self.end()
    }
    /// The lines to draw. (A box or selection needs one even when empty.)
    pub fn lines(&self) -> Vec<&str> {
        self.text.split('\n').map(|l| l.trim_end_matches('\r')).collect()
    }
    /// One line, for lists and the timeline.
    pub fn label(&self) -> String {
        let s = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if s.is_empty() { "Empty text".into() } else { s }
    }
}

/// Sizes a text can have, as a share of the picture's height.
pub const TEXT_SIZES: std::ops::RangeInclusive<f32> = 0.02..=0.5;
/// The shortest a text can be shown for.
const MIN_TEXT: f64 = 0.1;

/// Mixer settings of one audio lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lane {
    pub name: String,
    pub muted: bool,
    pub gain_db: f32,
    /// Left/right balance, -1 (left only) to 1 (right only).
    pub pan: f32,
    /// Moves the lane's sound against the picture, in milliseconds.
    /// Positive plays it later.
    pub offset_ms: i32,
    /// Listen to this lane alone in the preview (exports ignore solo).
    pub solo: bool,
    /// An app track that is silent in every clip: not shown, mixed or
    /// exported (Cinder gives each listed app a track whether it played or
    /// not).
    pub silent: bool,
    /// The name the user gave the lane; `name` stays the file's own, so the
    /// lane still matches its track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Lanes can be moved this far against the picture, either way.
pub const MAX_LANE_OFFSET_MS: i32 = 1000;

impl Lane {
    /// The name to show and to write into exports.
    pub fn title(&self) -> &str {
        self.label.as_deref().map(str::trim).filter(|l| !l.is_empty()).unwrap_or(&self.name)
    }

    /// Left and right gains for the lane's balance (1 at the centre).
    pub fn balance_gains(&self) -> (f32, f32) {
        let p = self.pan.clamp(-1.0, 1.0);
        ((1.0 - p).min(1.0), (1.0 + p).min(1.0))
    }

    /// Whether the mix is touched at all: no gain, balance or offset change.
    pub fn is_neutral(&self) -> bool {
        self.gain_db.abs() < 0.01 && self.pan.abs() < 0.01 && self.offset_ms == 0
    }
}

/// Output resolution of an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Resolution {
    #[default]
    Source,
    P720,
    P1080,
    P1440,
    P2160,
}

impl Resolution {
    pub const ALL: [Resolution; 5] = [Resolution::Source, Resolution::P720, Resolution::P1080, Resolution::P1440, Resolution::P2160];
    pub fn height(self) -> Option<u32> {
        match self {
            Resolution::Source => None,
            Resolution::P720 => Some(720),
            Resolution::P1080 => Some(1080),
            Resolution::P1440 => Some(1440),
            Resolution::P2160 => Some(2160),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Resolution::Source => "Source",
            Resolution::P720 => "720p",
            Resolution::P1080 => "1080p",
            Resolution::P1440 => "1440p",
            Resolution::P2160 => "4K",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportCodec {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl ExportCodec {
    pub const ALL: [ExportCodec; 3] = [ExportCodec::H264, ExportCodec::Hevc, ExportCodec::Av1];
    pub fn label(self) -> &'static str {
        match self {
            ExportCodec::H264 => "H.264",
            ExportCodec::Hevc => "HEVC",
            ExportCodec::Av1 => "AV1",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportQuality {
    Draft,
    #[default]
    Good,
    High,
}

impl ExportQuality {
    pub const ALL: [ExportQuality; 3] = [ExportQuality::Draft, ExportQuality::Good, ExportQuality::High];
    pub fn label(self) -> &'static str {
        match self {
            ExportQuality::Draft => "Draft",
            ExportQuality::Good => "Good",
            ExportQuality::High => "High",
        }
    }
}

/// What happens to the audio lanes on export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioMode {
    /// Every unmuted lane becomes its own track. Music joins the first one.
    #[default]
    Tracks,
    /// Everything unmuted is mixed into one track, for sharing.
    Mix,
    /// One mix first (what players play), then every lane on its own (for
    /// editing elsewhere).
    MixAndTracks,
}

impl AudioMode {
    pub const ALL: [AudioMode; 3] = [AudioMode::Mix, AudioMode::MixAndTracks, AudioMode::Tracks];
    pub fn label(self) -> &'static str {
        match self {
            AudioMode::Mix => "One mix",
            AudioMode::MixAndTracks => "Mix + tracks",
            AudioMode::Tracks => "Separate",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            AudioMode::Mix => "Every unmuted lane downmixed into one track. Plays the same everywhere.",
            AudioMode::MixAndTracks => "A downmix first, so any player sounds right, then each lane as its own track for editing later.",
            AudioMode::Tracks => "Each unmuted lane stays its own track, for DaVinci Resolve, Premiere and the like.",
        }
    }
}

/// One-tap export setups. Changing a setting by hand makes it `Custom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportPreset {
    #[default]
    Custom,
    /// No re-encode when the edit allows it (cuts only): instant and
    /// lossless, though cuts land on the nearest earlier keyframe.
    Original,
    /// Re-encoded at high quality with frame-exact cuts.
    High,
    /// 1080p, good quality: a sensible size for keeping.
    Balanced,
    /// 720p, small: quick to upload or send.
    Small,
    /// Sound only, as an M4A file.
    AudioOnly,
}

impl ExportPreset {
    pub const ALL: [ExportPreset; 5] = [ExportPreset::Original, ExportPreset::High, ExportPreset::Balanced, ExportPreset::Small, ExportPreset::AudioOnly];
    pub fn label(self) -> &'static str {
        match self {
            ExportPreset::Custom => "Custom",
            ExportPreset::Original => "Original",
            ExportPreset::High => "High",
            ExportPreset::Balanced => "Balanced",
            ExportPreset::Small => "Small",
            ExportPreset::AudioOnly => "Audio",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            ExportPreset::Custom => "Your own settings below.",
            ExportPreset::Original => "Copies the footage untouched when the edit is only cuts: instant and lossless, but each cut snaps to the keyframe before it. Speed, mixing or music changes fall back to a high quality encode.",
            ExportPreset::High => "Frame-exact cuts at near-original quality.",
            ExportPreset::Balanced => "1080p at good quality: a sensible size to keep.",
            ExportPreset::Small => "720p, 60 fps at most, compact: quick to upload or send.",
            ExportPreset::AudioOnly => "Just the sound, as an M4A file.",
        }
    }

    /// Set the export up for this preset.
    pub fn apply(self, x: &mut ExportSettings) {
        x.preset = self;
        match self {
            ExportPreset::Custom | ExportPreset::AudioOnly => {}
            ExportPreset::Original => {
                x.resolution = Resolution::Source;
                x.fps = None;
                x.codec = ExportCodec::H264;
                x.quality = ExportQuality::High;
                x.motion_blur.enabled = false;
            }
            ExportPreset::High => {
                x.resolution = Resolution::Source;
                x.fps = None;
                x.codec = ExportCodec::H264;
                x.quality = ExportQuality::High;
            }
            ExportPreset::Balanced => {
                x.resolution = Resolution::P1080;
                x.fps = None;
                x.codec = ExportCodec::H264;
                x.quality = ExportQuality::Good;
            }
            ExportPreset::Small => {
                x.resolution = Resolution::P720;
                x.fps = Some(60);
                x.codec = ExportCodec::H264;
                x.quality = ExportQuality::Draft;
                x.audio = AudioMode::Mix;
                x.motion_blur.enabled = false;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlurQuality {
    /// Blend the real frames. Needs high frame rate footage to look smooth.
    #[default]
    Blend,
    /// Synthesise in-between frames with motion estimation first. Smooth from
    /// any frame rate, but several times slower.
    Interpolated,
}

/// Cinematic motion blur, made by averaging the frames inside each output
/// frame's shutter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionBlur {
    pub enabled: bool,
    /// Shutter angle in degrees: 180 is the film look, 360 is the most blur.
    pub shutter: f32,
    pub quality: BlurQuality,
}

impl Default for MotionBlur {
    fn default() -> Self {
        Self { enabled: false, shutter: 180.0, quality: BlurQuality::Blend }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    pub resolution: Resolution,
    /// Output frame rate. `None` follows the first clip.
    pub fps: Option<u32>,
    pub codec: ExportCodec,
    pub quality: ExportQuality,
    pub container: Container,
    pub audio: AudioMode,
    pub motion_blur: MotionBlur,
    /// The preset these settings came from, or `Custom`.
    pub preset: ExportPreset,
    /// Burn in the keystroke overlay (for clips that have keys).
    #[serde(default)]
    pub keys: bool,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            resolution: Resolution::Source,
            fps: None,
            codec: ExportCodec::H264,
            quality: ExportQuality::Good,
            container: Container::Mp4,
            audio: AudioMode::MixAndTracks,
            motion_blur: MotionBlur::default(),
            preset: ExportPreset::High,
            keys: false,
        }
    }
}

/// The track that is everything mixed; first in Cinder's own recordings.
pub const MASTER: &str = "Master";
/// Tracks that are never hidden for being silent.
const CORE_LANES: [&str; 4] = ["Master", "Game", "Mic", "Audio"];

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Timeline {
    pub clips: Vec<Clip>,
    pub music: Vec<AudioClip>,
    pub texts: Vec<TextItem>,
    pub lanes: Vec<Lane>,
    pub music_lane: Lane,
    pub export: ExportSettings,
    next_id: u64,
}

impl Default for Lane {
    fn default() -> Self {
        Self { name: "Music".into(), muted: false, gain_db: 0.0, pan: 0.0, offset_ms: 0, solo: false, silent: false, label: None }
    }
}

/// Which lanes of `lanes` make up a single mixed track (see
/// [`Timeline::mix_lanes`]). With `monitor`, solo applies as it does while
/// listening in the Editor; exports leave it out.
pub fn mix_lanes_of(lanes: &[Lane], monitor: bool) -> Vec<usize> {
    let any_solo = monitor && lanes.iter().any(|l| l.solo);
    let live = |i: usize| if any_solo { lanes[i].solo } else { !lanes[i].muted };
    // Master is a copy of the other tracks mixed: it is never mixed in on
    // top of them, so muting a track always takes its sound out.
    shown_lanes_of(lanes).into_iter().filter(|&i| live(i)).collect()
}

/// Whether lane `i` is the Master track (everything mixed) of a file that
/// also has the separate tracks.
pub fn is_master(lanes: &[Lane], i: usize) -> bool {
    i == 0 && lanes.len() > 1 && lanes[0].name == MASTER
}

/// The lanes the Editor shows and mixes: every lane but Master (a copy of
/// the rest) and silent app tracks.
pub fn shown_lanes_of(lanes: &[Lane]) -> Vec<usize> {
    (0..lanes.len()).filter(|&i| !is_master(lanes, i) && !lanes[i].silent).collect()
}

/// Whether a track with this name is hidden when it never makes a sound.
pub fn hides_when_silent(name: &str) -> bool {
    !CORE_LANES.contains(&name) && !name.starts_with("Track ")
}

/// Where a timeline time falls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub index: usize,
    /// Seconds into the clip on the timeline.
    pub offset: f64,
    /// The matching source time.
    pub source: f64,
}

impl Timeline {
    pub fn load(path: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty() && self.music.is_empty() && self.texts.is_empty()
    }

    /// Whether anything on the timeline has this id.
    pub fn has(&self, id: u64) -> bool {
        self.ids().any(|i| i == id)
    }

    /// Everything that can be selected: clips, music and texts.
    pub fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.clips.iter().map(|c| c.id).chain(self.music.iter().map(|m| m.id)).chain(self.texts.iter().map(|t| t.id))
    }

    /// How far anything reaches: the video, music or a text.
    pub fn reach(&self) -> f64 {
        self.music.iter().map(AudioClip::end).chain(self.texts.iter().map(TextItem::end)).fold(self.duration(), f64::max)
    }

    pub fn text(&self, id: u64) -> Option<&TextItem> {
        self.texts.iter().find(|t| t.id == id)
    }
    pub fn text_mut(&mut self, id: u64) -> Option<&mut TextItem> {
        self.texts.iter_mut().find(|t| t.id == id)
    }

    /// Put a text on the timeline at `at`, for three seconds or what is
    /// left of the video.
    pub fn add_text(&mut self, text: &str, at: f64) -> u64 {
        let id = self.id();
        let end = self.duration();
        let at = at.min(end - 0.5).max(0.0);
        let len = if end - at > 0.4 { (end - at).min(3.0) } else { 3.0 };
        self.texts.push(TextItem { id, text: text.into(), at, len, ..TextItem::default() });
        id
    }

    /// Texts shown at the same time go on rows of their own: each text's
    /// row, and how many rows there are.
    pub fn text_rows(&self) -> (Vec<usize>, usize) {
        let mut order: Vec<usize> = (0..self.texts.len()).collect();
        order.sort_by(|a, b| self.texts[*a].at.total_cmp(&self.texts[*b].at));
        let mut ends: Vec<f64> = Vec::new();
        let mut rows = vec![0; self.texts.len()];
        for i in order {
            let t = &self.texts[i];
            let row = ends.iter().position(|e| *e <= t.at + 1e-6).unwrap_or(ends.len());
            if row == ends.len() {
                ends.push(0.0);
            }
            ends[row] = t.end();
            rows[i] = row;
        }
        (rows, ends.len())
    }

    /// Length of the video lane.
    pub fn duration(&self) -> f64 {
        self.clips.iter().map(Clip::duration).sum()
    }

    /// Where clip `index` starts on the timeline.
    pub fn start_of(&self, index: usize) -> f64 {
        self.clips.iter().take(index).map(Clip::duration).sum()
    }

    /// Every clip boundary, including 0 and the end. Edits snap to these.
    pub fn cuts(&self) -> Vec<f64> {
        let mut t = 0.0;
        let mut out = vec![0.0];
        for c in &self.clips {
            t += c.duration();
            out.push(t);
        }
        out
    }

    pub fn locate(&self, t: f64) -> Option<Hit> {
        let mut start = 0.0;
        let last = self.clips.len().checked_sub(1)?;
        for (index, c) in self.clips.iter().enumerate() {
            let d = c.duration();
            if t < start + d || index == last {
                let offset = (t - start).clamp(0.0, d);
                return Some(Hit { index, offset, source: c.source_at(offset) });
            }
            start += d;
        }
        None
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.clips.iter().position(|c| c.id == id)
    }

    /// Append a whole video file. Returns the new clip's id.
    #[allow(clippy::too_many_arguments)]
    pub fn add_clip(&mut self, source: PathBuf, duration: f64, width: u32, height: u32, fps: f64, audio_tracks: u32) -> u64 {
        let id = self.id();
        self.clips.push(Clip { id, source, source_duration: duration, in_s: 0.0, out_s: duration, speed: 1.0, width, height, fps, audio_tracks, audio_names: Vec::new() });
        self.sync_lanes();
        id
    }

    /// Place an audio file on the music lane at `at`.
    pub fn add_music(&mut self, source: PathBuf, duration: f64, at: f64) -> u64 {
        let id = self.id();
        self.music.push(AudioClip { id, source, source_duration: duration, in_s: 0.0, out_s: duration, at: at.max(0.0), gain_db: -6.0 });
        id
    }

    /// Give a clip the titles of its audio streams (read from the file).
    pub fn set_audio_names(&mut self, id: u64, names: Vec<String>) {
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == id) {
            c.audio_names = names;
        }
        self.sync_lanes();
    }

    /// One lane per audio stream of the clip with the most, named after
    /// that clip's stream titles.
    pub fn sync_lanes(&mut self) {
        let widest = self.clips.iter().max_by_key(|c| c.audio_tracks);
        let n = widest.map(|c| c.audio_tracks).unwrap_or(0) as usize;
        let names: Vec<String> = widest.map(|c| c.audio_names.clone()).unwrap_or_default();
        // The file's own track titles; without them a lane keeps the name it
        // has (timelines saved before titles were read), else "Track n".
        // Untitled tracks are never guessed to be Master.
        let titled = names.len() == n && names.iter().all(|s| !s.trim().is_empty());
        let name_of = |i: usize, current: Option<&str>| -> String {
            if n == 1 {
                "Audio".into()
            } else if titled {
                names[i].trim().to_string()
            } else {
                current.map(str::to_string).unwrap_or_else(|| format!("Track {}", i + 1))
            }
        };
        while self.lanes.len() < n {
            let i = self.lanes.len();
            self.lanes.push(Lane { name: name_of(i, None), ..Lane::default() });
        }
        self.lanes.truncate(n);
        for (i, l) in self.lanes.iter_mut().enumerate() {
            l.name = name_of(i, Some(&l.name));
        }
    }

    /// The lanes the Editor shows and mixes (see [`shown_lanes_of`]).
    pub fn shown_lanes(&self) -> Vec<usize> {
        shown_lanes_of(&self.lanes)
    }

    /// Take out every clip and music piece whose file is gone (moved to the
    /// trash or deleted outside Cinder). Returns how many were removed.
    pub fn remove_missing(&mut self, exists: impl Fn(&std::path::Path) -> bool) -> usize {
        let before = self.clips.len() + self.music.len();
        self.clips.retain(|c| exists(&c.source));
        self.music.retain(|m| exists(&m.source));
        before - self.clips.len() - self.music.len()
    }

    /// Cut the clip under `t` in two. Returns the id of the right half.
    pub fn split_at(&mut self, t: f64) -> Option<u64> {
        let hit = self.locate(t)?;
        let c = &self.clips[hit.index];
        if hit.offset * c.speed < MIN_CLIP || (c.duration() - hit.offset) * c.speed < MIN_CLIP {
            return None;
        }
        let mut right = c.clone();
        right.id = self.id();
        right.in_s = hit.source;
        self.clips[hit.index].out_s = hit.source;
        let id = right.id;
        self.clips.insert(hit.index + 1, right);
        Some(id)
    }

    /// Which lanes make up a single mixed track: the separate tracks that
    /// are not muted. Cinder captures also carry a Master track
    /// (everything mixed), which is left out: adding it would play
    /// everything twice, and its sound would ignore the tracks' controls.
    pub fn mix_lanes(&self) -> Vec<usize> {
        mix_lanes_of(&self.lanes, false)
    }

    /// Whether the music lane is heard in the preview (solo on any track
    /// silences it unless it is soloed too).
    pub fn music_audible(&self, monitor: bool) -> bool {
        let any_solo = monitor && (self.lanes.iter().any(|l| l.solo) || self.music_lane.solo);
        if any_solo { self.music_lane.solo } else { !self.music_lane.muted }
    }

    /// Timeline time of source time `source` in clip `id`, clamped to it.
    pub fn time_of(&self, id: u64, source: f64) -> Option<f64> {
        let i = self.index_of(id)?;
        let c = &self.clips[i];
        Some(self.start_of(i) + ((source - c.in_s) / c.speed).clamp(0.0, c.duration()))
    }

    /// Whether an export can copy the footage as it is, without encoding:
    /// cuts only, nothing remixed, every clip shaped alike.
    pub fn can_stream_copy(&self) -> bool {
        let x = &self.export;
        let Some(first) = self.clips.first() else { return false };
        let ext = |c: &Clip| c.source.extension().map(|e| e.to_ascii_lowercase());
        x.resolution == Resolution::Source
            && x.fps.is_none()
            && !x.motion_blur.enabled
            && x.audio == AudioMode::Tracks
            && !x.keys
            && self.texts.is_empty()
            && (self.music.is_empty() || self.music_lane.muted)
            && self.lanes.iter().all(|l| l.muted || l.is_neutral())
            && self.clips.iter().all(|c| {
                (c.speed - 1.0).abs() < 1e-9 && c.width == first.width && c.height == first.height && c.audio_tracks == first.audio_tracks && ext(c) == ext(first)
            })
    }

    /// Ripple-trim the clip under `t` so it starts at `t` (the part before
    /// the playhead is removed and later clips close the gap). Returns the
    /// clip's id, or None if `t` is too close to an edge.
    pub fn trim_start_to(&mut self, t: f64) -> Option<u64> {
        let hit = self.locate(t)?;
        let c = &self.clips[hit.index];
        if hit.offset * c.speed < MIN_CLIP || (c.duration() - hit.offset) * c.speed < MIN_CLIP {
            return None;
        }
        let id = c.id;
        self.set_in(id, hit.source);
        Some(id)
    }

    /// Ripple-trim the clip under `t` so it ends at `t`.
    pub fn trim_end_to(&mut self, t: f64) -> Option<u64> {
        let hit = self.locate(t)?;
        let c = &self.clips[hit.index];
        if hit.offset * c.speed < MIN_CLIP || (c.duration() - hit.offset) * c.speed < MIN_CLIP {
            return None;
        }
        let id = c.id;
        self.set_out(id, hit.source);
        Some(id)
    }

    /// Timeline position where clip `index` starts, and the clip, by id.
    pub fn clip_span(&self, id: u64) -> Option<(f64, f64)> {
        let i = self.index_of(id)?;
        let start = self.start_of(i);
        Some((start, start + self.clips[i].duration()))
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let had = self.has(id);
        self.clips.retain(|c| c.id != id);
        self.music.retain(|c| c.id != id);
        self.texts.retain(|t| t.id != id);
        self.sync_lanes();
        had
    }

    /// Copy a clip, a piece of music or a text in right after itself.
    pub fn duplicate(&mut self, id: u64) -> Option<u64> {
        if let Some(mut t) = self.text(id).cloned() {
            t.id = self.id();
            t.at = t.end();
            self.texts.push(t);
            return Some(self.next_id);
        }
        if let Some(mut m) = self.music.iter().find(|m| m.id == id).cloned() {
            m.id = self.id();
            m.at = m.end();
            self.music.push(m);
            return Some(self.next_id);
        }
        let i = self.index_of(id)?;
        let mut copy = self.clips[i].clone();
        copy.id = self.id();
        let new = copy.id;
        self.clips.insert(i + 1, copy);
        Some(new)
    }

    /// Move a clip `by` places along the video lane.
    pub fn shift(&mut self, id: u64, by: isize) -> bool {
        let Some(i) = self.index_of(id) else { return false };
        let j = (i as isize + by).clamp(0, self.clips.len() as isize - 1) as usize;
        if i == j {
            return false;
        }
        let c = self.clips.remove(i);
        self.clips.insert(j, c);
        true
    }

    /// Move a clip so it sits at `index`.
    pub fn move_to(&mut self, id: u64, index: usize) -> bool {
        let Some(i) = self.index_of(id) else { return false };
        let j = index.min(self.clips.len() - 1);
        if i == j {
            return false;
        }
        let c = self.clips.remove(i);
        self.clips.insert(j, c);
        true
    }

    pub fn set_speed(&mut self, id: u64, speed: f64) {
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == id) {
            c.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
        }
    }

    /// Move a clip's in point, in source seconds (for a text: its start on
    /// the timeline).
    pub fn set_in(&mut self, id: u64, in_s: f64) {
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == id) {
            c.in_s = in_s.clamp(0.0, c.out_s - MIN_CLIP);
        } else if let Some(m) = self.music.iter_mut().find(|m| m.id == id) {
            let old = m.in_s;
            m.in_s = in_s.clamp(0.0, m.out_s - MIN_CLIP);
            // Trimming the head keeps the rest where it was in time.
            m.at = (m.at + (m.in_s - old)).max(0.0);
        } else if let Some(t) = self.text_mut(id) {
            let end = t.end();
            t.at = in_s.clamp(0.0, end - MIN_TEXT);
            t.len = end - t.at;
        }
    }

    /// Move a clip's out point, in source seconds (for a text: its end on
    /// the timeline).
    pub fn set_out(&mut self, id: u64, out_s: f64) {
        if let Some(c) = self.clips.iter_mut().find(|c| c.id == id) {
            c.out_s = out_s.clamp(c.in_s + MIN_CLIP, c.source_duration);
        } else if let Some(m) = self.music.iter_mut().find(|m| m.id == id) {
            m.out_s = out_s.clamp(m.in_s + MIN_CLIP, m.source_duration);
        } else if let Some(t) = self.text_mut(id) {
            t.len = (out_s - t.at).max(MIN_TEXT);
        }
    }

    /// Move a piece of music or a text along the timeline.
    pub fn set_at(&mut self, id: u64, at: f64) {
        if let Some(m) = self.music.iter_mut().find(|m| m.id == id) {
            m.at = at.max(0.0);
        } else if let Some(t) = self.text_mut(id) {
            t.at = at.max(0.0);
        }
    }

    pub fn set_music_gain(&mut self, id: u64, gain_db: f32) {
        if let Some(m) = self.music.iter_mut().find(|m| m.id == id) {
            m.gain_db = gain_db.clamp(-40.0, 12.0);
        }
    }

    /// Output size: the chosen height at the first clip's aspect ratio,
    /// rounded to even numbers.
    pub fn output_size(&self) -> (u32, u32) {
        let (w, h) = self.clips.first().map(|c| (c.width.max(2), c.height.max(2))).unwrap_or((1920, 1080));
        match self.export.resolution.height() {
            None => (w & !1, h & !1),
            Some(oh) => {
                let ow = ((w as f64 * oh as f64 / h as f64).round() as u32).max(2);
                (ow & !1, oh)
            }
        }
    }

    pub fn output_fps(&self) -> u32 {
        self.export.fps.unwrap_or_else(|| {
            let f = self.clips.first().map(|c| c.fps).unwrap_or(60.0);
            if f.is_finite() && f >= 1.0 { (f.round() as u32).min(240) } else { 60 }
        })
    }
}

/// A file's name without its extension.
pub fn file_label(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The chain of `atempo` steps for a speed. Each step must stay within
/// 0.5 to 2, which every FFmpeg version accepts.
pub fn atempo_chain(speed: f64) -> Vec<f64> {
    let mut left = speed.clamp(MIN_SPEED, MAX_SPEED);
    let mut out = Vec::new();
    while left > 2.0 + 1e-9 {
        out.push(2.0);
        left /= 2.0;
    }
    while left < 0.5 - 1e-9 {
        out.push(0.5);
        left /= 0.5;
    }
    if (left - 1.0).abs() > 1e-9 || out.is_empty() {
        out.push(left);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tl() -> Timeline {
        let mut t = Timeline::default();
        let id4 = t.add_clip("/v/a.mkv".into(), 10.0, 1920, 1080, 60.0, 4);
        t.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        t.add_clip("/v/b.mkv".into(), 6.0, 1280, 720, 30.0, 1);
        t
    }

    #[test]
    fn lanes_follow_the_richest_clip() {
        let t = tl();
        assert_eq!(t.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Master", "Game", "Mic", "External"]);
        let mut one = Timeline::default();
        one.add_clip("/v/b.mkv".into(), 6.0, 1280, 720, 30.0, 1);
        assert_eq!(one.lanes[0].name, "Audio");
    }

    #[test]
    fn split_speed_and_locate() {
        let mut t = tl();
        assert_eq!(t.duration(), 16.0);
        let right = t.split_at(4.0).unwrap();
        assert_eq!(t.clips.len(), 3);
        assert_eq!((t.clips[0].in_s, t.clips[0].out_s), (0.0, 4.0));
        assert_eq!((t.clips[1].in_s, t.clips[1].out_s), (4.0, 10.0));
        assert_eq!(t.clips[1].id, right);
        // Twice as fast: the 6 s piece now lasts 3 s.
        t.set_speed(right, 2.0);
        assert_eq!(t.duration(), 13.0);
        let hit = t.locate(5.0).unwrap();
        assert_eq!(hit.index, 1);
        assert!((hit.source - 6.0).abs() < 1e-9);
        assert_eq!(t.cuts(), vec![0.0, 4.0, 7.0, 13.0]);
        // Splitting right at a cut does nothing.
        assert!(t.split_at(4.0).is_none());
        t.set_speed(right, 99.0);
        assert_eq!(t.clips[1].speed, MAX_SPEED);
    }

    #[test]
    fn reorder_duplicate_remove_and_trim() {
        let mut t = tl();
        let (a, b) = (t.clips[0].id, t.clips[1].id);
        assert!(t.shift(b, -1));
        assert_eq!(t.clips[0].id, b);
        let c = t.duplicate(a).unwrap();
        assert_eq!(t.clips.len(), 3);
        assert!(t.remove(c));
        t.set_in(a, 9.99);
        assert!((t.clips[1].in_s - (10.0 - MIN_CLIP)).abs() < 1e-9);
        t.set_out(a, 100.0);
        assert_eq!(t.clips[1].out_s, 10.0);
        assert!(t.remove(b));
        assert_eq!(t.lanes.len(), 4);
        assert!(t.remove(a));
        assert!(t.lanes.is_empty());
    }

    #[test]
    fn music_trims_from_the_head_in_place() {
        let mut t = tl();
        let m = t.add_music("/m/song.flac".into(), 30.0, 2.0);
        t.set_in(m, 5.0);
        assert_eq!((t.music[0].at, t.music[0].duration()), (7.0, 25.0));
        t.set_at(m, -3.0);
        assert_eq!(t.music[0].at, 0.0);
    }

    #[test]
    fn output_size_keeps_aspect() {
        let mut t = tl();
        assert_eq!(t.output_size(), (1920, 1080));
        t.export.resolution = Resolution::P720;
        assert_eq!(t.output_size(), (1280, 720));
        assert_eq!(t.output_fps(), 60);
    }

    #[test]
    fn atempo_stays_in_range() {
        assert_eq!(atempo_chain(1.0), vec![1.0]);
        assert_eq!(atempo_chain(4.0), vec![2.0, 2.0]);
        assert_eq!(atempo_chain(0.25), vec![0.5, 0.5]);
        let c = atempo_chain(3.0);
        assert!(c.iter().all(|s| (0.5..=2.0).contains(s)));
        assert!((c.iter().product::<f64>() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("cinder-tl-{}", std::process::id()));
        let path = dir.join("timeline.json");
        let mut t = tl();
        t.export.motion_blur.enabled = true;
        t.save(&path).unwrap();
        assert_eq!(Timeline::load(&path).unwrap(), t);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ripple_trims_to_the_playhead() {
        let mut tl = Timeline::default();
        let a = tl.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 1);
        tl.add_clip(PathBuf::from("b.mkv"), 5.0, 1920, 1080, 60.0, 1);
        // Cut the first 3 s of clip a; b moves up to close the gap.
        assert_eq!(tl.trim_start_to(3.0), Some(a));
        assert!((tl.clips[0].in_s - 3.0).abs() < 1e-9);
        assert!((tl.duration() - 12.0).abs() < 1e-9);
        // Then end a at what is now 4 s into the timeline.
        assert_eq!(tl.trim_end_to(4.0), Some(a));
        assert!((tl.clips[0].out_s - 7.0).abs() < 1e-9);
        assert_eq!(tl.clip_span(a), Some((0.0, 4.0)));
        // Right on an edge there's nothing to trim.
        assert_eq!(tl.trim_start_to(0.0), None);
    }


    #[test]
    fn mixes_do_not_count_master_twice() {
        let mut tl = Timeline::default();
        let id4 = tl.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 4);
        tl.set_audio_names(id4, ["Master", "Game", "Mic", "External"].map(String::from).to_vec());
        assert_eq!(tl.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Master", "Game", "Mic", "External"]);
        assert_eq!(tl.mix_lanes(), vec![1, 2, 3]);
        tl.lanes[2].muted = true; // drop the mic from the mix
        assert_eq!(tl.mix_lanes(), vec![1, 3]);
        for k in 1..4 {
            tl.lanes[k].muted = true;
        }
        assert!(tl.mix_lanes().is_empty(), "every track muted is silence, never Master instead");
        let mut one = Timeline::default();
        one.add_clip(PathBuf::from("b.mp4"), 5.0, 1280, 720, 30.0, 1);
        assert_eq!(one.mix_lanes(), vec![0]);
    }

    #[test]
    fn lanes_take_the_files_track_names_and_hide_silent_apps() {
        let mut tl = Timeline::default();
        let id = tl.add_clip(PathBuf::from("a.mkv"), 10.0, 1920, 1080, 60.0, 5);
        tl.set_audio_names(id, ["Master", "Game", "Mic", "Discord", "Spotify"].map(String::from).to_vec());
        assert_eq!(tl.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Master", "Game", "Mic", "Discord", "Spotify"]);
        assert_eq!(tl.shown_lanes(), vec![1, 2, 3, 4], "Master is a copy, never a lane of its own");
        tl.lanes[3].silent = true;
        assert_eq!(tl.shown_lanes(), vec![1, 2, 4]);
        assert_eq!(tl.mix_lanes(), vec![1, 2, 4]);
        assert!(hides_when_silent("Discord") && !hides_when_silent("Mic") && !hides_when_silent("Track 3"));
        // A recording made without Master: names follow the file, not position.
        let mut b = Timeline::default();
        let id = b.add_clip(PathBuf::from("b.mkv"), 5.0, 1920, 1080, 60.0, 2);
        b.set_audio_names(id, ["Game", "Mic"].map(String::from).to_vec());
        assert_eq!(b.lanes.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Game", "Mic"]);
        assert_eq!(b.mix_lanes(), vec![0, 1]);
    }


    #[test]
    fn texts_move_trim_and_stack() {
        let mut t = Timeline::default();
        t.add_clip("/v/a.mkv".into(), 10.0, 1920, 1080, 60.0, 1);
        assert!(t.can_stream_copy() || t.export.resolution != Resolution::Source || t.export.audio != AudioMode::Tracks);
        let a = t.add_text("GG", 2.0);
        let b = t.add_text("Late", 10.0);
        assert!(!t.can_stream_copy());
        let late = t.text(b).unwrap();
        assert!((late.at - 9.5).abs() < 1e-9 && (late.end() - 10.0).abs() < 1e-9, "fits before the end");
        t.set_in(a, 3.0);
        assert_eq!((t.text(a).unwrap().at, t.text(a).unwrap().end()), (3.0, 5.0));
        t.set_out(a, 4.0);
        assert_eq!(t.text(a).unwrap().len, 1.0);
        t.set_in(a, 99.0);
        assert!(t.text(a).unwrap().len >= MIN_TEXT - 1e-9);
        let c = t.duplicate(a).unwrap();
        assert_ne!(a, c);
        assert_eq!(t.text_rows().1, 1, "one after the other share a row");
        t.set_at(c, t.text(a).unwrap().at);
        let (rows, n) = t.text_rows();
        assert!(n == 2 && rows[0] != rows[2]);
        assert!(t.remove(a) && !t.has(a));
        // Projects saved before there were texts still open.
        let mut v = serde_json::to_value(&t).unwrap();
        v.as_object_mut().unwrap().remove("texts");
        assert!(serde_json::from_value::<Timeline>(v).unwrap().texts.is_empty());
    }
}
