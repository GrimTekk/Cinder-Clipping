//! The Editor tab's state and its update logic: a timeline with undo, a
//! viewer fed by a long-lived previewer thread (exact seeks and real-time
//! playback at native resolution, hardware-decoded where possible),
//! per-source stills and waveforms for the lanes, and background exports.
//!
//! The previewer exists only while the Editor is on screen: leaving the tab
//! (or closing the window) ends its thread and frees its decoders, frames
//! and GPU textures; coming back reopens it at the playhead.

use crate::app::{blocking, Cinder, Message, Tab, ToastKind};
use crate::library;
use cinder_core::pieces::PieceView;
use cinder_core::config::{Config, Container};
use cinder_core::timeline::{AudioMode, BlurQuality, ExportCodec, ExportPreset, ExportQuality, Resolution, TextBacking, TextWeight, Timeline, MAX_LANE_OFFSET_MS, TEXT_SIZES, TransitionKind};
use cinder_engine::media::preview_audio::{AudioPlan, LiveMix, MixParams};
use cinder_engine::media::frame::VideoFrame;
use cinder_engine::media::{player, render, thumbs};
use iced::futures::SinkExt;
use iced::widget::image::Handle;
use iced::widget::text_editor;
use iced::{Subscription, Task};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Waveform resolution: peaks per second of source.
pub const WAVE_RATE: u32 = 25;
/// Undo depth.
const HISTORY: usize = 100;
/// The timeline never zooms in further than this many pixels per second
/// (a 60 fps frame is then ~33 px wide).
pub const MAX_PPS: f32 = 2000.0;
/// Room left past the end of the timeline, as a share of its length.
pub const TAIL: f64 = 0.04;

/// Stills and audio outlines of one source file.
#[derive(Debug, Clone, Default)]
pub struct SourceAssets {
    /// (source time, still), in time order.
    pub stills: Vec<(f64, Handle)>,
    pub aspect: f32,
    /// One outline per audio stream, `WAVE_RATE` peaks per second.
    pub waves: Vec<Vec<f32>>,
    /// The keys pressed during the file, for the overlay.
    pub keys: Option<cinder_core::overlay::KeyTrack>,
}

impl SourceAssets {
    pub fn still_at(&self, t: f64) -> Option<&Handle> {
        let i = self.stills.partition_point(|(at, _)| *at <= t);
        self.stills.get(i.saturating_sub(1)).map(|(_, h)| h)
    }
}

/// How narrow and how wide the options go.
pub const PANEL_MIN: f32 = 300.0;
pub const PANEL_MAX: f32 = 560.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Clip,
    Audio,
}

pub struct ExportJob {
    pub progress: f32,
    pub cancel: Arc<AtomicBool>,
    /// The file it becomes.
    pub output: PathBuf,
    /// It takes the place of the clip being edited.
    pub over: bool,
}

/// Where an edit is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Over the clip being edited.
    Over,
    /// As a new clip in the Library.
    Cinder,
    /// To a file somewhere else.
    Elsewhere,
}

/// The Save popup: where the edit goes.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveDraft {
    pub place: Place,
    /// What was picked before, folding away.
    pub was: Place,
    /// A MOV rather than an MP4, for a file somewhere else.
    pub mov: bool,
    pub name: String,
    pub folder: Option<String>,
    /// The name of a folder being made for it.
    pub new_folder: Option<String>,
}

/// What finished: the file, and the original if the edit took its place.
#[derive(Debug, Clone)]
pub struct Saved {
    pub path: PathBuf,
    pub original: Option<library::Trashed>,
    /// It was saved outside the Library.
    pub elsewhere: bool,
    pub folder: Option<String>,
}

/// The previewer thread, shared with the UI as a cheap handle.
#[derive(Clone)]
pub struct PreviewerHandle(pub(crate) Arc<player::Previewer>);

impl std::fmt::Debug for PreviewerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreviewerHandle")
    }
}

/// A clip edge being dragged (see [`EditorState::trim_preview`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimPreview {
    pub id: u64,
    /// The start is being trimmed (else the end).
    pub head: bool,
    /// The clip's length on the timeline when the drag began.
    pub d0: f64,
}

/// The words of a text in the side panel's field.
pub struct Typing {
    pub id: u64,
    pub content: text_editor::Content,
    /// Letters exports can't draw.
    pub odd: String,
}

impl Typing {
    fn words(content: &text_editor::Content) -> String {
        content.text()
    }
}

/// One thing about how selected texts look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextSet {
    Color(u32),
    Weight(TextWeight),
    Backing(TextBacking),
    /// Height on the picture, 0 to 1, in the middle across.
    Row(f32),
}

/// A track of the timeline, as selected by its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Text,
    Video,
    /// Index into the timeline's lanes.
    Audio(usize),
    Music,
}

pub struct EditorState {
    pub timeline: Timeline,
    undo: Vec<Timeline>,
    redo: Vec<Timeline>,
    pub playhead: f64,
    /// The clip the inspector shows: the last one clicked.
    pub selected: Option<u64>,
    /// Everything selected (Ctrl or Shift click), the inspector's clip included.
    pub selection: BTreeSet<u64>,
    /// The track selected instead of clips.
    pub track: Option<Track>,
    /// The last header click, to tell a double click.
    track_click: Option<(Track, Instant)>,
    /// The slider being moved, when it last did, and whether that move has
    /// its undo step yet: one per move.
    slide: Option<(Slide, Instant, bool)>,
    /// The timeline before the edit under way, until it is known to have
    /// changed anything (see [`Self::settle`]).
    before: Option<Timeline>,
    /// An edit by dragging on the timeline or picture is under way.
    dragging: bool,
    /// 1 fits the whole timeline in view.
    pub zoom: f32,
    /// Timeline time at the left edge of the lanes, in seconds.
    pub scroll: f64,
    /// Width of the lanes on screen, in pixels (set while drawing; zooming
    /// and following the playhead work in it).
    pub view_w: std::cell::Cell<f32>,
    /// Mixer settings shared with the playing preview, so mutes, solos,
    /// volumes and balance are heard at once.
    live_mix: Arc<LiveMix>,
    /// A drag paused playback; play again when it ends.
    resume_after_drag: bool,
    /// A clip edge being dragged. While it is, every clip stays where it was
    /// and the part being cut is drawn as a ghost; the timeline closes up
    /// when the drag ends.
    pub trim_preview: Option<TrimPreview>,
    /// The timeline's length as it was before a trim, so the scale does not
    /// change under the mouse (and stays after, until the next zoom).
    span_lock: Option<f64>,
    pub snap: bool,
    /// What the next transition added looks like.
    transition_kind: TransitionKind,
    /// The selected text's words, being typed in the side panel.
    pub typing: Option<Typing>,
    /// A lane being renamed: (its index, the name typed so far).
    pub renaming: Option<(usize, String)>,
    /// While the side panel is being resized: its width when grabbed, and
    /// the cursor's x then (known from the first move).
    pub panel_drag: Option<(f32, Option<f32>)>,
    pub panel: Panel,
    /// The picture in the viewer. Kept until the next one is ready, so
    /// seeking and playback never flash an empty frame.
    pub frame: Option<Arc<VideoFrame>>,
    previewer: Option<PreviewerHandle>,
    /// Token of the newest request; older answers are ignored.
    token: u64,
    /// A frame wanted before the previewer was ready.
    pending_show: Option<f64>,
    /// Token of the running playback.
    playing: Option<u64>,
    /// While playing: when the first frame was shown and its time. The
    /// playhead follows this clock every display frame, so it glides
    /// smoothly whatever rate the footage decodes at.
    play_clock: Option<(Instant, f64)>,
    /// Bumped by every change the timeline's lanes draw, so their picture
    /// is redrawn only when something changed.
    pub revision: u64,
    /// The lanes' still picture (stills, waveforms, ruler), drawn once and
    /// reused until `revision`, the zoom, the scroll, the size or the theme
    /// changes.
    pub lanes_cache: iced::widget::canvas::Cache,
    pub lanes_key: std::cell::Cell<(u64, u64, u32, u32, u32)>,
    pub assets: HashMap<PathBuf, SourceAssets>,
    assets_pending: HashSet<PathBuf>,
    pub export: crate::transitions::Layer<ExportJob>,
    /// How wide the options are, once dragged; as wide as they go until then.
    pub panel_w: Option<f32>,
    pub save: crate::transitions::Layer<SaveDraft>,
    /// The edit last saved over its clip, for when the original comes back.
    overwritten: Option<(PathBuf, Timeline)>,
    /// The timeline as it was opened again from that save.
    reopened: Option<Timeline>,
    pub add_open: bool,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            timeline: Timeline::load(&project_path()).unwrap_or_default(),
            undo: Vec::new(),
            redo: Vec::new(),
            playhead: 0.0,
            selected: None,
            selection: BTreeSet::new(),
            track: None,
            track_click: None,
            slide: None,
            before: None,
            dragging: false,
            zoom: 1.0,
            scroll: 0.0,
            view_w: std::cell::Cell::new(800.0),
            live_mix: LiveMix::new(MixParams::default()),
            resume_after_drag: false,
            trim_preview: None,
            span_lock: None,
            snap: true,
            transition_kind: TransitionKind::default(),
            typing: None,
            renaming: None,
            panel_drag: None,
            panel: Panel::Clip,
            frame: None,
            previewer: None,
            token: 0,
            pending_show: None,
            playing: None,
            play_clock: None,
            revision: 0,
            lanes_cache: Default::default(),
            lanes_key: std::cell::Cell::new((u64::MAX, 0, 0, 0, 0)),
            assets: HashMap::new(),
            assets_pending: HashSet::new(),
            export: crate::transitions::Layer::new(240, 220),
            panel_w: None,
            save: crate::transitions::Layer::dialog(),
            overwritten: None,
            reopened: None,
            add_open: false,
        }
    }
}

impl EditorState {
    pub fn is_playing(&self) -> bool {
        self.playing.is_some()
    }
    pub fn is_selected(&self, id: u64) -> bool {
        self.selection.contains(&id)
    }
    /// Being saved over the clip it came from, so it can't be changed now.
    pub fn saving_over(&self) -> bool {
        self.export.as_ref().is_some_and(|j| j.over)
    }
    /// How many clips are selected.
    pub fn selected_count(&self) -> usize {
        self.selection.len()
    }

    /// Select one clip (or nothing), dropping any other selection.
    pub fn select_only(&mut self, id: Option<u64>) {
        self.selection.clear();
        self.track = None;
        self.selected = id;
        if let Some(id) = id {
            self.selection.insert(id);
        }
    }

    /// Forget selected clips that no longer exist.
    fn prune_selection(&mut self) {
        let tl = &self.timeline;
        self.selection.retain(|id| tl.has(*id));
        if self.selected.is_some_and(|id| !self.selection.contains(&id)) {
            self.selected = self.selection.iter().next_back().copied();
        }
        let gone = match self.track {
            Some(Track::Audio(i)) => !self.timeline.shown_lanes().contains(&i),
            Some(Track::Text) => self.timeline.texts.is_empty(),
            _ => false,
        };
        if gone {
            self.track = None;
        }
    }

    fn select_track(&mut self, track: Track) {
        self.select_only(None);
        self.track = Some(track);
        self.panel = Panel::Clip;
    }

    /// Something was added to the selection by hand.
    fn selection_grew(&mut self) {
        self.track = None;
    }

    fn lane_mut(&mut self, track: Track) -> Option<&mut cinder_core::timeline::Lane> {
        match track {
            Track::Text | Track::Video => None,
            Track::Audio(i) => self.timeline.lanes.get_mut(i),
            Track::Music => Some(&mut self.timeline.music_lane),
        }
    }

    /// Whether a track is heard while listening: not muted, or soloed when
    /// any track is.
    pub fn heard(&self, track: Track) -> bool {
        let tl = &self.timeline;
        let any_solo = tl.music_lane.solo || tl.lanes.iter().any(|l| l.solo);
        let live = |l: &cinder_core::timeline::Lane| if any_solo { l.solo } else { !l.muted };
        match track {
            Track::Text | Track::Video => true,
            Track::Audio(i) => tl.lanes.get(i).is_some_and(live),
            Track::Music => live(&tl.music_lane),
        }
    }

    /// Selected video clips, in timeline order.
    fn selected_clips(&self) -> Vec<u64> {
        self.timeline.clips.iter().filter(|c| self.selection.contains(&c.id)).map(|c| c.id).collect()
    }

    /// Selected pieces of sound.
    pub fn selected_pieces(&self) -> Vec<PieceView> {
        self.selection.iter().filter_map(|id| self.timeline.piece(*id)).collect()
    }

    /// What a cut at the playhead applies to. `None` is the clip there, with
    /// all its sound; with sound, music or texts selected (or their track),
    /// only those: a piece under the playhead on each of those tracks.
    pub fn cut_items(&self) -> Option<Vec<u64>> {
        let tl = &self.timeline;
        let t = self.playhead;
        let here = |id: &u64| tl.item_span(*id).is_some_and(|(a, b)| t > a && t < b);
        match self.track {
            Some(Track::Audio(k)) => return Some(tl.piece_at(k, t).map(|p| p.id).into_iter().collect()),
            Some(Track::Music) => return Some(tl.music.iter().map(|m| m.id).filter(here).collect()),
            Some(Track::Text) => return Some(tl.texts.iter().map(|x| x.id).filter(here).collect()),
            Some(Track::Video) => return None,
            None => {}
        }
        if self.selection.is_empty() || self.selection.iter().any(|id| tl.index_of(*id).is_some() || tl.transition(*id).is_some()) {
            return None;
        }
        let lanes: BTreeSet<usize> = self.selected_pieces().iter().map(|p| p.lane).collect();
        let mut out: Vec<u64> = lanes.iter().filter_map(|k| tl.piece_at(*k, t)).map(|p| p.id).collect();
        out.extend(self.selection.iter().filter(|id| tl.piece(**id).is_none()).filter(|id| here(id)));
        Some(out)
    }

    /// Whether there is anything to cut at the playhead (see [`Self::cut_items`]).
    pub fn can_cut(&self) -> bool {
        match self.cut_items() {
            Some(ids) => !ids.is_empty(),
            None => self.timeline.locate(self.playhead).is_some(),
        }
    }

    /// Advance the playhead with the playback clock (called every display
    /// frame while playing), and keep it in view.
    pub fn tick(&mut self, now: Instant) {
        if let (Some(token), Some(p)) = (self.playing, &self.previewer)
            && let Some((due, frame)) = p.0.queue().take(token, player::present_by(now))
        {
            // The first frame starts the clock (and the sound starts with
            // it); later frames only change the picture.
            if self.play_clock.is_none() {
                self.play_clock = Some((due, frame.at));
            }
            self.frame = Some(frame);
        }
        if self.playing.is_some()
            && let Some((at, t0)) = self.play_clock {
                let t = t0 + now.saturating_duration_since(at).as_secs_f64();
                self.playhead = t.min(self.timeline.duration());
                self.follow();
            }
    }

    /// Seconds the timeline shows, end to end, at zoom 1.
    pub fn span(&self) -> f64 {
        let tl = &self.timeline;
        let s = tl.reach().max(1.0) * (1.0 + TAIL);
        self.span_lock.map_or(s, |l| l.max(s))
    }

    /// Where each clip's footage sits on the timeline (start, end), in
    /// order. While a clip is being trimmed shorter, the clips keep their
    /// places: the trimmed one gives up the cut part (see [`Self::ghost`]).
    pub fn layout(&self) -> Vec<(f64, f64)> {
        let mut t = 0.0;
        self.timeline
            .clips
            .iter()
            .map(|c| {
                let d = c.duration();
                match self.trim_preview.filter(|p| p.id == c.id && p.d0 > d) {
                    Some(p) => {
                        let cut = p.d0 - d;
                        let span = if p.head { (t + cut, t + p.d0) } else { (t, t + d) };
                        t += p.d0;
                        span
                    }
                    None => {
                        let span = (t, t + d);
                        t += d;
                        span
                    }
                }
            })
            .collect()
    }

    /// The part of a clip being trimmed away right now, (start, end) on the
    /// timeline.
    pub fn ghost(&self) -> Option<(f64, f64)> {
        let p = self.trim_preview?;
        let i = self.timeline.clips.iter().position(|c| c.id == p.id)?;
        let (a, b) = self.layout()[i];
        let cut = p.d0 - self.timeline.clips[i].duration();
        (cut > 1e-6).then_some(if p.head { (a - cut, a) } else { (b, b + cut) })
    }

    /// Whether any clip on the timeline has keys for the overlay.
    pub fn has_keys(&self) -> bool {
        self.timeline.clips.iter().any(|c| self.assets.get(&c.source).is_some_and(|a| a.keys.is_some()))
    }

    /// The keys of the clip under `t` and the source time there.
    pub fn keys_at(&self, t: f64) -> Option<(&cinder_core::overlay::KeyTrack, f32)> {
        let hit = self.timeline.locate(t)?;
        let c = &self.timeline.clips[hit.index];
        Some((self.assets.get(&c.source)?.keys.as_ref()?, hit.source as f32))
    }

    /// A trim drag moved: remember how long the clip was when it began.
    fn begin_trim(&mut self, id: u64, head: bool) {
        if self.trim_preview.is_some_and(|p| p.id == id) {
            return;
        }
        if let Some(c) = self.timeline.clips.iter().find(|c| c.id == id) {
            self.span_lock = Some(self.span());
            self.trim_preview = Some(TrimPreview { id, head, d0: c.duration() });
        }
    }

    /// Pixels per second at the current zoom.
    pub fn pps(&self) -> f32 {
        self.view_w.get().max(1.0) / self.span() as f32 * self.zoom
    }

    /// Seconds visible in the lanes.
    pub fn visible(&self) -> f64 {
        self.span() / self.zoom as f64
    }

    /// The furthest the timeline zooms in.
    pub fn max_zoom(&self) -> f32 {
        (MAX_PPS * self.span() as f32 / self.view_w.get().max(1.0)).max(1.0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.clamp(0.0, (self.span() - self.visible()).max(0.0));
    }

    /// Zoom to `z`, keeping the time at `frac` of the view's width where it is.
    fn zoom_around(&mut self, z: f32, frac: f64) {
        let anchor = self.scroll + frac * self.visible();
        // Zooming lets the timeline find its own length again.
        self.span_lock = None;
        self.zoom = z.clamp(1.0, self.max_zoom());
        self.scroll = anchor - frac * self.visible();
        self.clamp_scroll();
    }

    /// Scroll just enough that the playhead is on screen.
    fn reveal(&mut self) {
        let vis = self.visible();
        if self.playhead < self.scroll || self.playhead > self.scroll + vis {
            self.scroll = self.playhead - vis * 0.25;
        }
        self.clamp_scroll();
    }

    /// While playing: page along when the playhead nears the right edge.
    fn follow(&mut self) {
        if self.zoom <= 1.0 {
            return;
        }
        let vis = self.visible();
        if self.playhead > self.scroll + vis * 0.92 || self.playhead < self.scroll {
            self.scroll = self.playhead - vis * 0.08;
            self.clamp_scroll();
            self.revision += 1;
        }
    }

    /// Push the timeline's mix to the playing preview.
    fn sync_mix(&self) {
        self.live_mix.set(MixParams::of(&self.timeline));
    }
    /// The clip at `path`, which isn't on the timeline, was saved over by a
    /// quick trim. If it is edited before that is undone, the edit keeps the
    /// trimmed clip (see [`worked_on_since`] and [`original_is_back`]).
    pub fn replaced_elsewhere(&mut self, path: &Path) {
        self.assets.remove(path);
        self.reopened = None;
        self.overwritten = Some((path.to_path_buf(), Timeline::default()));
        // Its open file is the old one.
        if let Some(p) = &self.previewer {
            p.0.send(player::Request::Release);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Remember the timeline as it is, before an edit.
    pub fn checkpoint(&mut self) {
        self.dragging = false;
        self.settle();
        self.before = Some(self.timeline.clone());
    }

    /// An edit is done: if it changed anything it can be undone, and what
    /// was undone before it can't be redone.
    fn settle(&mut self) {
        if self.dragging {
            return;
        }
        if let Some(before) = self.before.take().filter(|b| *b != self.timeline) {
            self.undo.push(before);
            if self.undo.len() > HISTORY {
                self.undo.remove(0);
            }
            self.redo.clear();
            if let Some(s) = &mut self.slide {
                s.2 = true;
            }
        } else if self.slide.is_some_and(|s| s.2) && self.undo.last() == Some(&self.timeline) {
            // The slider is back where it began.
            self.undo.pop();
            if let Some(s) = &mut self.slide {
                s.2 = false;
            }
        }
    }

    /// Texts among the selection.
    pub fn selected_transitions(&self) -> Vec<u64> {
        self.timeline.transitions().iter().map(|s| s.id).filter(|id| self.selection.contains(id)).collect()
    }

    fn selected_texts(&self) -> Vec<u64> {
        self.timeline.texts.iter().filter(|t| self.selection.contains(&t.id)).map(|t| t.id).collect()
    }

    /// Keep the side panel's field on the selected text.
    fn sync_typing(&mut self) {
        let Some(t) = self.selected.and_then(|id| self.timeline.text(id)) else {
            self.typing = None;
            return;
        };
        let same = self.typing.as_ref().filter(|y| y.id == t.id && Typing::words(&y.content) == t.text);
        if same.is_none() {
            let mut content = text_editor::Content::with_text(&t.text);
            content.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
            self.typing = Some(Typing { id: t.id, content, odd: crate::titles::undrawable(t) });
        }
    }

    fn stop(&mut self) {
        self.play_clock = None;
        if self.playing.take().is_some()
            && let Some(p) = &self.previewer {
                p.0.send(player::Request::Stop);
            }
    }

    fn next_token(&mut self) -> u64 {
        self.token += 1;
        self.token
    }

    fn clamp_playhead(&mut self) {
        self.playhead = self.playhead.clamp(0.0, self.timeline.duration());
    }
}

fn project_path() -> PathBuf {
    Config::data_dir().join("timeline.json")
}

/// Field of the export settings a control changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExportSet {
    Resolution(Resolution),
    Fps(Option<u32>),
    Codec(ExportCodec),
    Quality(ExportQuality),
    Container(Container),
    /// `None`: whatever suits the mix.
    Audio(Option<AudioMode>),
    Blur(bool),
    Keys(bool),
    Shutter(f32),
    BlurQuality(BlurQuality),
}

#[derive(Debug, Clone)]
pub enum EdMsg {
    /// Append a video from the Library and open the Editor.
    Add(PathBuf),
    ToggleAddMenu,
    Import,
    Picked(Result<Vec<PathBuf>, String>),
    Probed(PathBuf, Result<thumbs::MediaInfo, String>),
    Assets(PathBuf, Result<SourceAssets, String>),

    Seek(f64),
    /// Move the playhead by this many seconds.
    SeekBy(f64),
    TogglePlay,
    JumpCut(i32),
    Step(f64),
    PreviewerReady(PreviewerHandle),
    Preview(player::Output),

    /// Run several edits in order (used by context menus).
    Batch(Vec<EdMsg>),
    /// From a button rather than a slider: an undo step of its own.
    Once(Box<EdMsg>),
    /// Ripple-trim the clip under the playhead so it starts / ends there.
    TrimStartToPlayhead,
    TrimEndToPlayhead,

    Select(Option<u64>),
    /// Ctrl-click: add or remove one clip from the selection.
    SelectToggle(u64),
    /// Shift-click: select every video clip from the last one clicked to this.
    SelectRange(u64),
    /// Select it unless it's already part of the selection (right-click).
    Focus(u64),
    SelectAll,
    SelectTrack(Track),
    /// A track's header was clicked: select it, or rename it on a double click.
    ClickTrack(Track),
    TrackMute(Track),
    TrackSolo(Track),
    /// The M and Shift M keys: the selected track, or the preview's sound.
    MuteKey,
    SoloKey,
    SetListen(f32),
    ToggleListen,
    Panel(Panel),
    /// Snapshot for undo at the start of a drag.
    Checkpoint,
    /// A trim or move drag ended: playback picks up again if the drag
    /// paused it.
    DragEnd,
    Split,
    Delete,
    Duplicate,
    MoveClip(u64, usize),
    Speed(f64),
    TrimIn(u64, f64),
    TrimOut(u64, f64),
    /// Music or a text dragged along its track.
    SlideTo(u64, f64),
    /// Add a text at the playhead, ready to type.
    AddText,
    /// Select a text and type in it.
    EditText(u64),
    Typed(text_editor::Action),
    /// Dragged on the picture: moved (its middle), resized.
    TextPlace(u64, f32, f32),
    TextScale(u64, f32),
    TextSize(f32),
    TextStyle(TextSet),
    /// Put a transition on the cut before this clip and select it.
    AddTransition(u64),
    /// For every selected transition.
    TransitionKind(TransitionKind),
    TransitionLen(f64),
    /// Dragged on the timeline: how far it reaches before and after its cut.
    TransitionSpan(u64, f64, f64),
    MusicGain(u64, f32),
    /// How loud the selected pieces of sound are, in dB.
    PieceGain(f32),
    /// The selected pieces' fade in (true) or out, in seconds.
    PieceFade(bool, f64),
    /// Mute the selected pieces of sound, or unmute them.
    PieceMute,
    /// Volume, mute and fades of the selected pieces back to nothing.
    PieceReset,
    /// Put a clip's sound on one lane back as it was recorded.
    RestoreSound(u64, usize),
    /// Rename a lane (shown and exported; the file's name is kept).
    LaneRename(usize),
    LaneRenameInput(String),
    LaneRenameDone,
    /// Resizing the side panel: grabbed, the cursor's x, let go.
    PanelGrab,
    PanelMove(f32),
    PanelRelease,
    LaneGain(usize, f32),
    /// Balance, -1 to 1.
    LanePan(usize, f32),
    /// Sync offset in milliseconds.
    LaneOffset(usize, i32),
    /// Volume, balance and offset back to neutral.
    ResetLane(usize),
    MusicLaneGain(f32),
    Undo,
    Redo,
    Clear,
    /// Zoom, keeping the playhead (or the middle) in place.
    Zoom(f32),
    /// Zoom, keeping the time at this share of the view's width in place.
    ZoomAt(f32, f64),
    /// Show the timeline from this time on.
    ScrollTo(f64),
    ToggleSnap,

    Preset(ExportPreset),
    Set(ExportSet),
    /// The Save popup: open, change, close.
    SaveOpen,
    SavePlace(Place),
    /// The kind of file: MKV or not, MOV or not.
    SaveFormat(Container, bool),
    SaveName(String),
    SaveFolder(Option<String>),
    SaveNewFolder(Option<String>),
    SaveClose,
    /// Save as the popup says.
    Export,
    /// The place chosen for a file outside the Library.
    ExportTo(Result<Option<PathBuf>, String>),
    ExportProgress(f32),
    Exported(Result<Saved, String>),
    CancelExport,
}

/// Edits that change the timeline: checkpointed and autosaved.
fn edits(msg: &EdMsg) -> bool {
    matches!(
        msg,
        EdMsg::Split
            | EdMsg::TrimStartToPlayhead
            | EdMsg::TrimEndToPlayhead
            | EdMsg::Delete
            | EdMsg::Duplicate
            | EdMsg::MoveClip(..)
            | EdMsg::AddText
            | EdMsg::TextStyle(_)
            | EdMsg::AddTransition(_)
            | EdMsg::TransitionKind(_)
            | EdMsg::TrackMute(_)
            | EdMsg::TrackSolo(_)
            | EdMsg::ResetLane(_)
            | EdMsg::PieceMute
            | EdMsg::PieceReset
            | EdMsg::RestoreSound(..)
            | EdMsg::Clear
            | EdMsg::Preset(_)
            | EdMsg::SaveFormat(..)
            | EdMsg::Set(_)
    )
}

/// Edits that change what plays where: a running preview restarts from the
/// playhead with them, so they are seen and heard at once. (Mutes, solos,
/// volumes and balance reach the playing sound directly instead.)
fn restarts(msg: &EdMsg) -> bool {
    matches!(
        msg,
        EdMsg::Speed(_)
            | EdMsg::LaneOffset(..)
            | EdMsg::ResetLane(_)
            | EdMsg::SlideTo(..)
            | EdMsg::AddTransition(_)
            | EdMsg::TransitionKind(_)
            | EdMsg::TransitionLen(_)
            | EdMsg::Delete
            | EdMsg::Duplicate
            | EdMsg::MoveClip(..)
            | EdMsg::Undo
            | EdMsg::Redo
    )
}

/// Edits sent continuously while dragging on the timeline: autosaved, but
/// the undo point was taken when the drag began.
fn drags(msg: &EdMsg) -> bool {
    matches!(msg, EdMsg::TrimIn(..) | EdMsg::TrimOut(..) | EdMsg::SlideTo(..) | EdMsg::TextPlace(..) | EdMsg::TextScale(..) | EdMsg::TransitionSpan(..))
}

/// Edits a slider sends continuously, by what they change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slide {
    Speed,
    MusicGain(u64),
    PieceGain,
    PieceFade(bool),
    Gain(Track),
    Pan(usize),
    Offset(usize),
    Typing,
    TextSize,
    TransitionLen,
}

fn slides(msg: &EdMsg) -> Option<Slide> {
    Some(match msg {
        EdMsg::Speed(_) => Slide::Speed,
        EdMsg::MusicGain(id, _) => Slide::MusicGain(*id),
        EdMsg::PieceGain(_) => Slide::PieceGain,
        EdMsg::PieceFade(head, _) => Slide::PieceFade(*head),
        EdMsg::LaneGain(i, _) => Slide::Gain(Track::Audio(*i)),
        EdMsg::MusicLaneGain(_) => Slide::Gain(Track::Music),
        EdMsg::LanePan(i, _) => Slide::Pan(*i),
        EdMsg::LaneOffset(i, _) => Slide::Offset(*i),
        EdMsg::Typed(a) if a.is_edit() => Slide::Typing,
        EdMsg::TextSize(_) => Slide::TextSize,
        EdMsg::TransitionLen(_) => Slide::TransitionLen,
        _ => return None,
    })
}

/// A pause this long in moving a slider starts a new undo step.
const SLIDE_PAUSE: Duration = Duration::from_millis(900);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

fn ed(msg: EdMsg) -> Message {
    Message::Ed(msg)
}

pub fn update(app: &mut Cinder, msg: EdMsg) -> Task<Message> {
    let task = apply(app, msg);
    app.editor.settle();
    app.editor.sync_typing();
    // What unfolds follows what is on.
    use crate::app::Drawer;
    let e = &app.editor;
    let open = [(Drawer::AddClip, e.add_open), (Drawer::Blur, e.timeline.export.motion_blur.enabled), (Drawer::SaveFolder, e.save.as_ref().is_some_and(|d| d.new_folder.is_some()))];
    for (d, on) in open {
        app.set_drawer(d, on);
    }
    task
}

fn apply(app: &mut Cinder, msg: EdMsg) -> Task<Message> {
    match msg {
        EdMsg::PanelGrab => {
            app.editor.panel_drag = Some((crate::views::editor::panel_width(app), None));
            return Task::none();
        }
        EdMsg::PanelMove(x) => {
            if let Some((w0, x0)) = app.editor.panel_drag.as_mut() {
                let start = *x0.get_or_insert(x);
                // The panel is on the right: moving left widens it.
                app.editor.panel_w = Some((*w0 - (x - start)).clamp(PANEL_MIN, PANEL_MAX));
            }
            return Task::none();
        }
        EdMsg::PanelRelease => {
            app.editor.panel_drag = None;
            return Task::none();
        }
        _ => {}
    }
    let msg = match (msg, app.editor.track) {
        (EdMsg::MuteKey, Some(t @ (Track::Audio(_) | Track::Music))) => EdMsg::TrackMute(t),
        (EdMsg::MuteKey, _) if !app.editor.selected_pieces().is_empty() => EdMsg::PieceMute,
        (EdMsg::MuteKey, _) => EdMsg::ToggleListen,
        (EdMsg::SoloKey, Some(t @ (Track::Audio(_) | Track::Music))) => EdMsg::TrackSolo(t),
        (EdMsg::SoloKey, _) => return Task::none(),
        (msg, _) => msg,
    };
    // Clicking elsewhere keeps the name being typed.
    if app.editor.renaming.is_some() && matches!(msg, EdMsg::Select(_) | EdMsg::SelectToggle(_) | EdMsg::SelectRange(_) | EdMsg::Focus(_) | EdMsg::SelectTrack(_) | EdMsg::ClickTrack(_) | EdMsg::Seek(_)) {
        let _ = update(app, EdMsg::LaneRenameDone);
    }
    let e = &mut app.editor;
    // The clip being saved over is about to change: edits wait for it.
    if e.export.as_ref().is_some_and(|j| j.over) && (edits(&msg) || drags(&msg) || slides(&msg).is_some() || matches!(msg, EdMsg::Undo | EdMsg::Redo | EdMsg::Picked(_) | EdMsg::Add(_))) {
        return Task::none();
    }
    let slide = slides(&msg);
    if let Some(s) = slide {
        let now = Instant::now();
        let goes_on = e.slide.is_some_and(|(was, at, stepped)| was == s && stepped && now - at < SLIDE_PAUSE);
        if !goes_on {
            e.slide = None;
            e.checkpoint();
        }
        e.slide = Some((s, now, goes_on));
    } else if edits(&msg) || matches!(msg, EdMsg::Checkpoint | EdMsg::Undo | EdMsg::Redo | EdMsg::LaneRenameDone | EdMsg::Select(_) | EdMsg::SelectToggle(_) | EdMsg::SelectRange(_) | EdMsg::SelectAll) {
        e.slide = None;
    }
    if edits(&msg) {
        e.checkpoint();
    }
    let changed = edits(&msg) || drags(&msg) || slide.is_some();
    let restart = restarts(&msg) && e.playing.is_some();
    // Playback and seeking only move the playhead, which the lanes' overlay
    // draws; everything else may change what the lanes show.
    let redraw_lanes = !matches!(msg, EdMsg::Preview(_) | EdMsg::Step(_) | EdMsg::TogglePlay | EdMsg::ExportProgress(_) | EdMsg::PreviewerReady(_));
    let task = match msg {
        EdMsg::Add(path) => {
            e.add_open = false;
            let probe = probe(path);
            return Task::batch([probe, app.update(Message::SelectTab(Tab::Editor))]);
        }
        EdMsg::ToggleAddMenu => {
            e.add_open = !e.add_open;
            Task::none()
        }
        EdMsg::Import => Task::perform(pick_files(), |r| ed(EdMsg::Picked(r))),
        EdMsg::Picked(Ok(paths)) => Task::batch(paths.into_iter().map(probe)),
        EdMsg::Picked(Err(err)) => {
            app.toast(ToastKind::Error, "Could not open the file picker", &err, None);
            Task::none()
        }
        EdMsg::Probed(path, Ok(info)) => {
            // Opened again after being saved over: the start of an edit,
            // not a step in one.
            let again = e.timeline.is_empty() && e.overwritten.as_ref().is_some_and(|(p, _)| *p == path);
            if !again {
                e.checkpoint();
            }
            if info.width > 0 {
                let id = e.timeline.add_clip(path.clone(), info.duration, info.width, info.height, info.fps, info.audio_tracks);
                // Lanes are named after the file's tracks (Game, Mic, Discord…).
                e.timeline.set_audio_names(id, info.audio_titles.clone());
                mark_silent(e);
                e.select_only(Some(id));
            } else if info.audio_tracks > 0 {
                let id = e.timeline.add_music(path.clone(), info.duration, e.playhead);
                e.select_only(Some(id));
            } else {
                app.toast(ToastKind::Error, "Nothing to edit in that file", &library::file_name(&path), None);
                return Task::none();
            }
            if again {
                e.reopened = Some(e.timeline.clone());
            }
            save(&e.timeline);
            Task::batch([load_assets(e), want_frame(e, e.playhead)])
        }
        EdMsg::Probed(path, Err(err)) => {
            app.toast(ToastKind::Error, "Could not read that file", &format!("{}: {err}", library::file_name(&path)), None);
            Task::none()
        }
        EdMsg::Assets(path, res) => {
            e.assets_pending.remove(&path);
            if let Ok(a) = res {
                e.assets.insert(path, a);
            }
            mark_silent(e);
            e.prune_selection();
            Task::none()
        }

        EdMsg::Seek(t) => {
            e.stop();
            e.playhead = t;
            e.clamp_playhead();
            e.reveal();
            want_frame(e, e.playhead)
        }
        EdMsg::SeekBy(by) => {
            let t = e.playhead + by;
            return update(app, EdMsg::Seek(t));
        }
        EdMsg::TogglePlay => {
            if e.playing.is_some() {
                e.stop();
                return want_frame(e, e.playhead);
            }
            let total = e.timeline.duration();
            if total <= 0.0 {
                return Task::none();
            }
            if e.playhead >= total - 0.05 {
                e.playhead = 0.0;
            }
            start_play(e);
            Task::none()
        }
        EdMsg::PreviewerReady(handle) => {
            e.previewer = Some(handle);
            let at = e.pending_show.take().unwrap_or(e.playhead);
            want_frame(e, at)
        }
        EdMsg::Preview(out) => {
            match out {
                // Playback frames come through the queue (see `tick`).
                player::Output::Frame { token, frame } => {
                    if token == e.token && e.playing.is_none() {
                        e.frame = Some(frame);
                    }
                }
                player::Output::Ended { token } => {
                    if e.playing == Some(token) {
                        e.playing = None;
                        e.play_clock = None;
                        // Rest on the last frame shown.
                        if let Some(f) = &e.frame {
                            e.playhead = f.at.max(e.playhead.min(e.timeline.duration()));
                        }
                    }
                }
                player::Output::Empty { token } => {
                    if token == e.token && e.timeline.clips.is_empty() {
                        e.frame = None;
                    }
                }
                player::Output::Error { token, message } => {
                    tracing::warn!("preview: {message}");
                    if e.playing == Some(token) {
                        e.playing = None;
                    }
                }
            }
            Task::none()
        }
        EdMsg::Once(m) => {
            e.slide = None;
            let task = update(app, *m);
            app.editor.slide = None;
            return task;
        }
        EdMsg::Batch(msgs) => {
            let tasks: Vec<Task<Message>> = msgs.into_iter().map(|m| update(app, m)).collect();
            return Task::batch(tasks);
        }
        EdMsg::TrimStartToPlayhead | EdMsg::TrimEndToPlayhead if e.cut_items().is_some() => {
            let start = matches!(msg, EdMsg::TrimStartToPlayhead);
            for id in e.cut_items().unwrap_or_default() {
                e.timeline.trim_item(id, e.playhead, start);
            }
            Task::none()
        }
        EdMsg::TrimStartToPlayhead | EdMsg::TrimEndToPlayhead => {
            e.stop();
            let start = matches!(msg, EdMsg::TrimStartToPlayhead);
            let done = if start { e.timeline.trim_start_to(e.playhead) } else { e.timeline.trim_end_to(e.playhead) };
            match done {
                Some(id) => {
                    e.select_only(Some(id));
                    // Keep the playhead on the cut: the clip's new start, or its new end.
                    if let Some((a, b)) = e.timeline.clip_span(id) {
                        e.playhead = if start { a } else { (b - 1e-3).max(a) };
                    }
                    e.clamp_playhead();
                    want_frame(e, e.playhead)
                }
                None => {
                    Task::none()
                }
            }
        }
        EdMsg::JumpCut(dir) => {
            let cuts = e.timeline.cuts();
            let p = e.playhead;
            let t = if dir < 0 { cuts.iter().rev().find(|&&c| c < p - 0.01).copied().unwrap_or(0.0) } else { cuts.iter().find(|&&c| c > p + 0.01).copied().unwrap_or(p) };
            return update(app, EdMsg::Seek(t));
        }
        EdMsg::Step(by) => {
            let fps = e.timeline.output_fps().max(1) as f64;
            let t = e.playhead + by / fps;
            return update(app, EdMsg::Seek(t));
        }

        EdMsg::Select(id) => {
            e.select_only(id);
            Task::none()
        }
        EdMsg::SelectToggle(id) => {
            if e.selection.remove(&id) {
                if e.selected == Some(id) {
                    e.selected = e.selection.iter().next_back().copied();
                }
            } else {
                e.selection.insert(id);
                e.selected = Some(id);
            }
            e.selection_grew();
            Task::none()
        }
        EdMsg::SelectRange(id) => {
            let tl = &e.timeline;
            // A run of sound along one track.
            if let (Some(a), Some(b)) = (e.selected.and_then(|a| tl.piece(a)), tl.piece(id))
                && a.lane == b.lane
            {
                let (from, to) = (a.start.min(b.start), a.end.max(b.end));
                let run: Vec<u64> = (0..tl.clips.len()).flat_map(|i| tl.piece_views(i, a.lane)).filter(|p| p.start >= from - 1e-6 && p.end <= to + 1e-6).map(|p| p.id).collect();
                e.selection.extend(run);
                e.selected = Some(id);
                e.selection_grew();
                e.revision += 1;
                return Task::none();
            }
            match (e.selected.and_then(|a| tl.index_of(a)), tl.index_of(id)) {
                (Some(a), Some(b)) => {
                    let (lo, hi) = (a.min(b), a.max(b));
                    let ids: Vec<u64> = tl.clips[lo..=hi].iter().map(|c| c.id).collect();
                    e.selection.extend(ids);
                    e.selected = Some(id);
                }
                // Music, or nothing to start from: like a Ctrl-click.
                _ => {
                    e.selection.insert(id);
                    e.selected = Some(id);
                }
            }
            e.selection_grew();
            Task::none()
        }
        EdMsg::Focus(id) => {
            if !e.is_selected(id) {
                e.select_only(Some(id));
            }
            Task::none()
        }
        EdMsg::SelectAll => {
            e.selection = e.timeline.ids().collect();
            if e.selected.is_none() {
                e.selected = e.timeline.clips.first().map(|c| c.id);
            }
            e.selection_grew();
            Task::none()
        }
        EdMsg::SelectTrack(t) => {
            e.select_track(t);
            Task::none()
        }
        EdMsg::ClickTrack(t) => {
            let now = Instant::now();
            let twice = e.track_click.take().is_some_and(|(was, at)| was == t && now - at < DOUBLE_CLICK);
            e.select_track(t);
            e.revision += 1;
            if let (true, Track::Audio(i)) = (twice, t) {
                return update(app, EdMsg::LaneRename(i));
            }
            e.track_click = Some((t, now));
            Task::none()
        }
        EdMsg::TrackMute(t) => {
            if let Some(l) = e.lane_mut(t) {
                l.muted = !l.muted;
            }
            Task::none()
        }
        EdMsg::TrackSolo(t) => {
            if let Some(l) = e.lane_mut(t) {
                l.solo = !l.solo;
            }
            Task::none()
        }
        // Turned into other messages above.
        EdMsg::MuteKey | EdMsg::SoloKey => Task::none(),
        EdMsg::SetListen(v) => {
            app.config.editor.preview_volume = v.clamp(0.0, 1.0);
            app.config.editor.preview_muted = false;
            apply_listen(&app.config);
            app.save_config();
            return Task::none();
        }
        EdMsg::ToggleListen => {
            app.config.editor.preview_muted = !app.config.editor.preview_muted;
            apply_listen(&app.config);
            app.save_config();
            return Task::none();
        }
        EdMsg::Panel(p) => {
            if e.panel != p {
                e.panel = p;
                app.kick(crate::app::Anim::EditorPanel, 180);
            }
            return Task::none();
        }
        EdMsg::Checkpoint => {
            // Trimming shows the edge being moved, so playback pauses for
            // the drag and carries on from the new edge after it.
            e.resume_after_drag = e.playing.is_some();
            e.stop();
            e.checkpoint();
            e.dragging = true;
            Task::none()
        }
        EdMsg::DragEnd => {
            // The cut is made: the clips after it close up.
            e.trim_preview = None;
            e.dragging = false;
            if std::mem::take(&mut e.resume_after_drag) && e.playhead < e.timeline.duration() - 0.05 {
                start_play(e);
                return Task::none();
            }
            want_frame(e, e.playhead)
        }
        EdMsg::Split if e.cut_items().is_some() => {
            // The other tracks and the picture stay whole.
            let at = e.playhead;
            let halves: Vec<u64> = e.cut_items().unwrap_or_default().into_iter().filter_map(|id| e.timeline.split_item(id, at)).collect();
            if let Some(last) = halves.last() {
                e.select_only(Some(*last));
                e.selection.extend(halves);
            }
            Task::none()
        }
        EdMsg::Split => {
            e.stop();
            if let Some(id) = e.timeline.split_at(e.playhead) {
                e.select_only(Some(id));
            }
            Task::none()
        }
        EdMsg::Delete => {
            let ids: Vec<u64> = std::mem::take(&mut e.selection).into_iter().collect();
            e.selected = None;
            if ids.is_empty() {
                Task::none()
            } else {
                for id in ids {
                    e.timeline.remove(id);
                }
                e.prune_selection();
                e.clamp_playhead();
                want_frame(e, e.playhead)
            }
        }
        EdMsg::Duplicate => {
            // Each selected clip gets its copy right after it; the copies
            // become the selection.
            let ids: Vec<u64> = e.timeline.ids().filter(|id| e.selection.contains(id)).collect();
            let copies: Vec<u64> = ids.iter().filter_map(|id| e.timeline.duplicate(*id)).collect();
            if copies.is_empty() {
            } else {
                let primary = e.selected.and_then(|p| ids.iter().position(|i| *i == p)).and_then(|k| copies.get(k).copied());
                e.selection = copies.iter().copied().collect();
                e.selected = primary.or(copies.last().copied());
            }
            Task::none()
        }
        EdMsg::MoveClip(id, index) => {
            e.timeline.move_to(id, index);
            e.select_only(Some(id));
            want_frame(e, e.playhead)
        }
        EdMsg::Speed(s) => {
            let ids = e.selected_clips();
            // Keep the playhead on the same moment of footage.
            let anchor = e.timeline.locate(e.playhead).map(|h| (e.timeline.clips[h.index].id, h.source));
            for id in ids {
                e.timeline.set_speed(id, s);
            }
            if let Some(t) = anchor.and_then(|(id, src)| e.timeline.time_of(id, src)) {
                e.playhead = t;
            }
            e.clamp_playhead();
            if e.playing.is_none() { want_frame(e, e.playhead) } else { Task::none() }
        }
        EdMsg::TrimIn(id, t) => {
            e.begin_trim(id, true);
            e.timeline.set_in(id, t);
            e.clamp_playhead();
            preview_source(e, id, true)
        }
        EdMsg::TrimOut(id, t) => {
            e.begin_trim(id, false);
            e.timeline.set_out(id, t);
            e.clamp_playhead();
            preview_source(e, id, false)
        }
        // Handled before this match.
        EdMsg::PanelGrab | EdMsg::PanelMove(_) | EdMsg::PanelRelease => Task::none(),
        EdMsg::AddText => {
            if e.timeline.clips.is_empty() {
                return Task::none();
            }
            e.stop();
            let id = e.timeline.add_text("Your text", e.playhead);
            let at = e.timeline.text(id).map_or(0.0, |t| t.at);
            let seek = if e.playhead < at || e.playhead >= e.timeline.duration() - 1e-3 {
                e.playhead = at;
                want_frame(e, at)
            } else {
                Task::none()
            };
            Task::batch([seek, edit_text(e, id)])
        }
        EdMsg::EditText(id) => edit_text(e, id),
        EdMsg::Typed(action) => {
            let edited = action.is_edit();
            if let Some(y) = &mut e.typing {
                y.content.perform(action);
                if edited
                    && let Some(t) = e.timeline.text_mut(y.id) {
                        t.text = Typing::words(&y.content);
                        y.odd = crate::titles::undrawable(t);
                    }
            }
            Task::none()
        }
        EdMsg::TextPlace(id, x, y) => {
            if let Some(t) = e.timeline.text_mut(id) {
                (t.x, t.y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
            }
            Task::none()
        }
        EdMsg::TextScale(id, size) => {
            if let Some(t) = e.timeline.text_mut(id) {
                t.size = size.clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end());
            }
            Task::none()
        }
        EdMsg::TextSize(size) => {
            for id in e.selected_texts() {
                if let Some(t) = e.timeline.text_mut(id) {
                    t.size = size.clamp(*TEXT_SIZES.start(), *TEXT_SIZES.end());
                }
            }
            Task::none()
        }
        EdMsg::TextStyle(set) => {
            for id in e.selected_texts() {
                if let Some(t) = e.timeline.text_mut(id) {
                    match set {
                        TextSet::Color(c) => t.color = c,
                        TextSet::Weight(w) => t.weight = w,
                        TextSet::Backing(b) => t.backing = b,
                        TextSet::Row(y) => (t.x, t.y) = (0.5, y),
                    }
                }
            }
            Task::none()
        }
        EdMsg::AddTransition(clip) => {
            let Some(i) = e.timeline.index_of(clip) else { return Task::none() };
            // Like the last one added or changed.
            let Some(id) = e.timeline.add_transition(i, e.transition_kind) else { return Task::none() };
            e.select_only(Some(id));
            show_transition(e)
        }
        EdMsg::TransitionKind(kind) => {
            e.transition_kind = kind;
            for id in e.selected_transitions() {
                e.timeline.set_transition_kind(id, kind);
            }
            show_transition(e)
        }
        EdMsg::TransitionLen(len) => {
            for id in e.selected_transitions() {
                e.timeline.set_transition_len(id, len);
            }
            show_transition(e)
        }
        EdMsg::TransitionSpan(id, before, after) => {
            e.timeline.set_transition(id, before, after);
            want_frame(e, e.playhead)
        }
        EdMsg::SlideTo(id, at) => {
            e.timeline.set_at(id, at);
            Task::none()
        }
        EdMsg::MusicGain(id, g) => {
            e.timeline.set_music_gain(id, g);
            Task::none()
        }
        EdMsg::PieceGain(g) => {
            for p in e.selected_pieces() {
                e.timeline.set_piece_gain(p.id, g);
            }
            Task::none()
        }
        EdMsg::PieceFade(head, len) => {
            for p in e.selected_pieces() {
                e.timeline.set_piece_fade(p.id, head, len);
            }
            Task::none()
        }
        EdMsg::PieceMute => {
            let all = e.selected_pieces();
            let muted = all.iter().any(|p| !p.muted);
            for p in all {
                e.timeline.set_piece_muted(p.id, muted);
            }
            Task::none()
        }
        EdMsg::PieceReset => {
            for p in e.selected_pieces() {
                e.timeline.set_piece_muted(p.id, false);
                e.timeline.set_piece_gain(p.id, 0.0);
                e.timeline.set_piece_fade(p.id, true, 0.0);
                e.timeline.set_piece_fade(p.id, false, 0.0);
            }
            Task::none()
        }
        EdMsg::RestoreSound(clip, lane) => {
            e.timeline.restore_sound(clip, lane);
            e.select_only(Some(cinder_core::pieces::whole_id(clip, lane)));
            Task::none()
        }
        EdMsg::LaneRename(i) => {
            if let Some(l) = e.timeline.lanes.get(i) {
                e.renaming = Some((i, l.title().to_string()));
                return iced::widget::operation::focus(iced::widget::Id::new("lane-rename"));
            }
            Task::none()
        }
        EdMsg::LaneRenameInput(v) => {
            if let Some((_, d)) = e.renaming.as_mut() {
                *d = v.chars().take(40).collect();
            }
            Task::none()
        }
        EdMsg::LaneRenameDone => {
            if let Some((i, name)) = e.renaming.take() {
                let name = name.trim();
                let label = e.timeline.lanes.get(i).and_then(|l| (!name.is_empty() && name != l.name).then(|| name.to_string()));
                if e.timeline.lanes.get(i).is_some_and(|l| l.label != label) {
                    e.checkpoint();
                    e.timeline.lanes[i].label = label;
                    save(&e.timeline);
                }
            }
            Task::none()
        }
        EdMsg::LaneGain(i, g) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                l.gain_db = g.clamp(-60.0, 12.0);
            }
            Task::none()
        }
        EdMsg::LanePan(i, p) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                // A little detent at the centre.
                l.pan = if p.abs() < 0.04 { 0.0 } else { p.clamp(-1.0, 1.0) };
            }
            Task::none()
        }
        EdMsg::LaneOffset(i, ms) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                l.offset_ms = ms.clamp(-MAX_LANE_OFFSET_MS, MAX_LANE_OFFSET_MS);
            }
            Task::none()
        }
        EdMsg::ResetLane(i) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                l.gain_db = 0.0;
                l.pan = 0.0;
                l.offset_ms = 0;
            }
            Task::none()
        }
        EdMsg::MusicLaneGain(g) => {
            e.timeline.music_lane.gain_db = g.clamp(-60.0, 12.0);
            Task::none()
        }
        EdMsg::Undo | EdMsg::Redo => {
            let undo = matches!(msg, EdMsg::Undo);
            // The drag's own changes would be left without a step.
            if e.dragging {
                return Task::none();
            }
            e.settle();
            e.trim_preview = None;
            let (from, to) = if undo { (&mut e.undo, &mut e.redo) } else { (&mut e.redo, &mut e.undo) };
            if let Some(prev) = from.pop() {
                to.push(std::mem::replace(&mut e.timeline, prev));
                e.prune_selection();
                e.revision += 1;
                e.clamp_playhead();
                e.sync_mix();
                save(&e.timeline);
                return want_frame(e, e.playhead);
            }
            Task::none()
        }
        EdMsg::Clear => {
            e.stop();
            let export = e.timeline.export.clone();
            e.timeline = Timeline::default();
            e.timeline.export = export;
            e.select_only(None);
            e.playhead = 0.0;
            (e.zoom, e.scroll) = (1.0, 0.0);
            (e.typing, e.renaming, e.trim_preview, e.span_lock) = (None, None, None, None);
            e.frame = None;
            // Nothing left to show: close the files the previewer had open.
            if let Some(p) = &e.previewer {
                p.0.send(player::Request::Release);
            }
            Task::none()
        }
        EdMsg::Zoom(z) => {
            // Keep the playhead still when it is on screen, else the middle.
            let frac = (e.playhead - e.scroll) / e.visible();
            let frac = if (0.0..=1.0).contains(&frac) { frac } else { 0.5 };
            e.zoom_around(z, frac);
            Task::none()
        }
        EdMsg::ZoomAt(z, frac) => {
            e.zoom_around(z, frac.clamp(0.0, 1.0));
            Task::none()
        }
        EdMsg::ScrollTo(t) => {
            e.scroll = t;
            e.clamp_scroll();
            Task::none()
        }
        EdMsg::ToggleSnap => {
            e.snap = !e.snap;
            Task::none()
        }

        EdMsg::Preset(p) => {
            p.apply(&mut e.timeline.export);
            // Its settings are there to be changed.
            if p == ExportPreset::Custom {
                app.set_drawer(crate::app::Drawer::Save, true);
            }
            // The sound alone can't take the clip's place.
            if app.editor.save.as_ref().is_some_and(|d| d.place == Place::Over) && over_target(app).is_err() {
                return update(app, EdMsg::SavePlace(Place::Cinder));
            }
            Task::none()
        }
        EdMsg::Set(s) => {
            let x = &mut e.timeline.export;
            // Hand-picked picture settings are no longer the preset's.
            if matches!(s, ExportSet::Resolution(_) | ExportSet::Fps(_) | ExportSet::Codec(_) | ExportSet::Quality(_)) && x.preset != ExportPreset::AudioOnly {
                x.preset = ExportPreset::Custom;
            }
            match s {
                ExportSet::Resolution(v) => x.resolution = v,
                ExportSet::Fps(v) => x.fps = v,
                ExportSet::Codec(v) => x.codec = v,
                ExportSet::Quality(v) => x.quality = v,
                ExportSet::Container(v) => x.container = v,
                ExportSet::Audio(v) => x.sound = v,
                ExportSet::Blur(v) => x.motion_blur.enabled = v,
                ExportSet::Keys(v) => x.keys = v,
                ExportSet::Shutter(v) => x.motion_blur.shutter = v,
                ExportSet::BlurQuality(v) => x.motion_blur.quality = v,
            }
            Task::none()
        }
        EdMsg::SaveOpen => {
            if e.export.is_some() || e.timeline.clips.is_empty() {
                return Task::none();
            }
            e.stop();
            let source = e.timeline.clips[0].source.clone();
            let item = app.library.iter().find(|i| i.path == source);
            let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Edit".into());
            let base = library::sibling_path(&app.config.storage.clips_dir.join(format!("{stem}.x")), Some("edit"), render::extension(&e.timeline));
            let name = base.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(stem);
            app.drawers.remove(&crate::app::Drawer::Save);
            e.save.open(SaveDraft { place: Place::Cinder, was: Place::Cinder, mov: false, name, folder: item.and_then(|i| i.folder.clone()), new_folder: None }, app.skin);
            iced::widget::operation::focus(iced::widget::Id::new("save-name"))
        }
        EdMsg::SavePlace(place) => {
            if place == Place::Over && over_target(app).is_err() {
                return Task::none();
            }
            if let Some(d) = app.editor.save.as_mut().filter(|d| d.place != place) {
                (d.was, d.place) = (d.place, place);
                app.kick(crate::app::Anim::SavePlace, 240);
            }
            Task::none()
        }
        EdMsg::SaveFormat(container, mov) => {
            e.timeline.export.container = container;
            if let Some(d) = e.save.as_mut() {
                d.mov = mov;
            }
            Task::none()
        }
        EdMsg::SaveName(v) => {
            if let Some(d) = e.save.as_mut() {
                d.name = v.chars().take(120).collect();
            }
            Task::none()
        }
        EdMsg::SaveFolder(f) => {
            if let Some(d) = e.save.as_mut() {
                d.folder = f;
                d.new_folder = None;
            }
            Task::none()
        }
        EdMsg::SaveNewFolder(f) => {
            let mut opened = false;
            if let Some(d) = e.save.as_mut() {
                opened = d.new_folder.is_none() && f.is_some();
                d.new_folder = f.map(|n| n.chars().take(60).collect());
            }
            if opened { iced::widget::operation::focus(iced::widget::Id::new("save-folder")) } else { Task::none() }
        }
        EdMsg::SaveClose => {
            e.save.close(app.skin);
            Task::none()
        }
        EdMsg::Export => {
            if e.export.is_some() || e.timeline.clips.is_empty() || save_problem(app).is_some() {
                return Task::none();
            }
            let Some(d) = app.editor.save.as_ref() else { return Task::none() };
            if d.place != Place::Elsewhere {
                return start_export(app, None);
            }
            // The popup waits for a place: without one, nothing happened.
            let name = format!("{}.{}", cinder_core::template::sanitize(d.name.trim()), save_extension(d, &app.editor.timeline));
            Task::perform(pick_save("Save the edit", name), |r| ed(EdMsg::ExportTo(r)))
        }
        EdMsg::ExportTo(Ok(Some(to))) => {
            if e.export.is_some() || e.timeline.clips.is_empty() {
                return Task::none();
            }
            let Some(d) = e.save.as_ref() else { return Task::none() };
            match file_for(&to, save_extension(d, &e.timeline), &e.timeline) {
                Ok(to) => return start_export(app, Some(to)),
                Err(why) => app.toast(ToastKind::Error, "Choose another name", &why, None),
            }
            Task::none()
        }
        EdMsg::ExportTo(Ok(None)) => Task::none(),
        EdMsg::ExportTo(Err(err)) => {
            app.toast(ToastKind::Error, "Could not open the file picker", &err, None);
            Task::none()
        }
        EdMsg::ExportProgress(p) => {
            if let Some(job) = e.export.as_mut() {
                job.progress = p;
            }
            Task::none()
        }
        EdMsg::Exported(res) => {
            e.export.close(app.skin);
            match res {
                Ok(Saved { path, elsewhere: true, .. }) => {
                    app.toast(ToastKind::Clip, "Edit saved", &path.display().to_string(), Some(path));
                    // (It may be a folder Cinder watches.)
                    return app.refresh_library();
                }
                Ok(Saved { path, original: None, folder, .. }) => {
                    let place = folder.map(|f| format!(" in {f}")).unwrap_or_default();
                    app.toast(ToastKind::Clip, "Saved as a new clip", &format!("{}{place}", library::file_name(&path)), Some(path));
                    return app.refresh_library();
                }
                // The edit is the clip now: go on from what was saved. The
                // old steps were about the original, which is in the trash.
                Ok(Saved { path, original: Some(original), .. }) => {
                    let mut fresh = Timeline::default();
                    fresh.export = e.timeline.export.clone();
                    // Burned in once is enough.
                    fresh.export.keys = false;
                    e.reopened = None;
                    e.overwritten = Some((path.clone(), std::mem::replace(&mut e.timeline, fresh)));
                    forget_file(e, &path);
                    app.overwritten(original);
                    return Task::batch([probe(path), app.refresh_library()]);
                }
                Err(err) if err.contains("cancel") => app.toast(ToastKind::Info, "Saving cancelled", "Nothing was changed.", None),
                Err(err) => app.toast(ToastKind::Error, "Could not save the edit", &err, None),
            }
            Task::none()
        }
        EdMsg::CancelExport => {
            if let Some(job) = e.export.as_ref() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            Task::none()
        }
    };
    let e = &mut app.editor;
    if changed {
        save(&e.timeline);
        e.sync_mix();
        e.clamp_scroll();
    }
    if restart && e.playing.is_some() {
        e.clamp_playhead();
        if e.playhead < e.timeline.duration() - 0.05 {
            start_play(e);
        } else {
            e.stop();
        }
    }
    if redraw_lanes {
        e.revision += 1;
    }
    task
}

/// Bring the playhead into the selected transition, so it is seen; while
/// playing, playback goes on.
fn show_transition(e: &mut EditorState) -> Task<Message> {
    if e.playing.is_some() {
        return Task::none();
    }
    let spans = e.timeline.transitions();
    if let Some(s) = spans.iter().find(|s| e.selected == Some(s.id))
        && !(s.start..s.end).contains(&e.playhead) {
            e.playhead = (s.start + s.end) / 2.0;
            e.reveal();
        }
    want_frame(e, e.playhead)
}

/// Select a text and put the cursor in its field, with the words selected so
/// that typing replaces them.
fn edit_text(e: &mut EditorState, id: u64) -> Task<Message> {
    e.select_only(Some(id));
    e.panel = Panel::Clip;
    e.sync_typing();
    if let Some(y) = &mut e.typing {
        y.content.perform(text_editor::Action::SelectAll);
    }
    iced::widget::operation::focus(iced::widget::Id::new("text-words"))
}

/// Play from the playhead with the timeline as it is now. Restarting while
/// already playing takes over from the running playback.
fn start_play(e: &mut EditorState) {
    let Some(p) = e.previewer.clone() else { return };
    let token = e.next_token();
    e.playing = Some(token);
    e.play_clock = None;
    // Sound as the export mixes it, following the live mixer; how loud it
    // plays is the listening volume, set at the output.
    let audio = Some(Arc::new(AudioPlan::with_live(&e.timeline, 1.0, e.live_mix.clone())));
    p.0.send(player::Request::Play { segments: Arc::new(player::segments(&e.timeline)), from: e.playhead, token, audio });
}

/// Set the preview's listening volume from the settings.
pub fn apply_listen(config: &Config) {
    let ed = &config.editor;
    cinder_engine::media::preview_audio::set_listen_gain(if ed.preview_muted { 0.0 } else { ed.preview_volume });
}

fn save(tl: &Timeline) {
    if let Err(err) = tl.save(&project_path()) {
        tracing::warn!(%err, "could not save the timeline");
    }
}

/// Load stills and waveforms for any source that lacks them.
pub fn load_assets(e: &mut EditorState) -> Task<Message> {
    let mut wanted: Vec<(PathBuf, u32, f64)> = Vec::new();
    for c in &e.timeline.clips {
        if !e.assets.contains_key(&c.source) && e.assets_pending.insert(c.source.clone()) {
            wanted.push((c.source.clone(), c.audio_tracks, c.source_duration));
        }
    }
    for m in &e.timeline.music {
        if !e.assets.contains_key(&m.source) && e.assets_pending.insert(m.source.clone()) {
            wanted.push((m.source.clone(), 0, m.source_duration));
        }
    }
    Task::batch(wanted.into_iter().map(|(path, tracks, duration)| {
        let p = path.clone();
        Task::perform(
            blocking(move || {
                let mut a = SourceAssets { aspect: 16.0 / 9.0, keys: cinder_core::overlay::KeyTrack::load(&p), ..Default::default() };
                if tracks > 0 || thumbs::info(&p).map(|i| i.width > 0).unwrap_or(false) {
                    // About one still every two seconds, 12 to 80 in all.
                    let n = ((duration / 2.0).ceil() as usize).clamp(12, 80);
                    let times: Vec<f64> = (0..n).map(|i| duration * (i as f64 + 0.5) / n as f64).collect();
                    let stills = thumbs::stills(&p, &times, 64, false).map_err(|e| e.to_string())?;
                    if let Some(s) = stills.first() {
                        a.aspect = s.width as f32 / s.height.max(1) as f32;
                    }
                    a.stills = stills.into_iter().map(|s| (s.at, Handle::from_rgba(s.width, s.height, s.rgba))).collect();
                    a.stills.sort_by(|x, y| x.0.total_cmp(&y.0));
                    for k in 0..tracks as usize {
                        a.waves.push(thumbs::waveform(&p, k, WAVE_RATE).unwrap_or_default());
                    }
                } else {
                    a.waves.push(thumbs::waveform(&p, 0, WAVE_RATE).unwrap_or_default());
                }
                Ok(a)
            }),
            move |res| ed(EdMsg::Assets(path.clone(), res)),
        )
    }))
}

/// Hide app tracks that stay silent in every clip (Cinder gives each listed
/// app a track whether it played or not). Decided once every clip's
/// waveforms are in; a track that has sound anywhere stays.
fn mark_silent(e: &mut EditorState) {
    const QUIET: f32 = 0.003; // about -50 dB
    let tl = &e.timeline;
    let mut silent = vec![false; tl.lanes.len()];
    for (k, lane) in tl.lanes.iter().enumerate() {
        if !cinder_core::timeline::hides_when_silent(&lane.name) {
            continue;
        }
        let mut known = true;
        let mut loud = false;
        for c in tl.clips.iter().filter(|c| (k as u32) < c.audio_tracks) {
            match e.assets.get(&c.source).and_then(|a| a.waves.get(k)) {
                Some(w) => loud |= w.iter().any(|v| v.abs() > QUIET),
                None => known = false,
            }
        }
        silent[k] = known && !loud;
    }
    for (l, s) in e.timeline.lanes.iter_mut().zip(silent) {
        l.silent = s;
    }
}

fn probe(path: PathBuf) -> Task<Message> {
    let p = path.clone();
    Task::perform(blocking(move || thumbs::info(&p).map_err(|e| e.to_string())), move |res| ed(EdMsg::Probed(path.clone(), res)))
}

/// Show the frame at timeline time `t`. The previewer works on the newest
/// request only, so this can be called for every mouse move while scrubbing.
fn want_frame(e: &mut EditorState, t: f64) -> Task<Message> {
    if e.timeline.clips.is_empty() {
        e.frame = None;
        return Task::none();
    }
    match e.previewer.clone() {
        Some(p) => {
            let token = e.next_token();
            // A clip being trimmed shows its own edge, not a transition's mix.
            let segments = player::segments(&e.timeline);
            let segments = if e.trim_preview.is_some() { player::plain(segments) } else { segments };
            p.0.send(player::Request::Show { segments: Arc::new(segments), at: t, token });
        }
        None => e.pending_show = Some(t),
    }
    Task::none()
}

/// Stop playing, as something else is about to.
pub fn pause(e: &mut EditorState) {
    e.stop();
}

/// Leaving the Editor: stop playback, end the previewer thread (its decoders
/// and hardware surfaces go with it) and drop the viewer's frame.
pub fn release(e: &mut EditorState) {
    // A drag can't end once its canvas is gone.
    e.dragging = false;
    e.resume_after_drag = false;
    e.trim_preview = None;
    e.settle();
    e.stop();
    e.previewer = None;
    e.frame = None;
    e.pending_show = None;
}

/// Previewer frames are decoded at most this tall. Frames up to 4K stay at
/// their own size (the GPU scales them smoothly), and nothing depends on the
/// window, so resizing never restarts playback.
const PREVIEW_MAX_HEIGHT: u32 = 2160;

/// The Editor's previewer thread, alive only while this subscription is.
pub fn previewer_subscription(_app: &Cinder) -> Subscription<Message> {
    Subscription::run_with(PREVIEW_MAX_HEIGHT, |max_h| previewer_stream(*max_h)).map(Message::Ed)
}

fn previewer_stream(max_height: u32) -> impl iced::futures::Stream<Item = EdMsg> + use<> {
    iced::stream::channel(4, async move |mut out| {
        // Two frames in flight at most: the queue between the decoder and
        // the UI stays tiny however fast the decoder is.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<player::Output>(2);
        let previewer = player::Previewer::spawn(max_height, 240.0, move |o| tx.blocking_send(o).is_ok());
        let _ = out.send(EdMsg::PreviewerReady(PreviewerHandle(Arc::new(previewer)))).await;
        while let Some(o) = rx.recv().await {
            if out.send(EdMsg::Preview(o)).await.is_err() {
                break;
            }
        }
    })
}

/// The clip an edit can be saved over: the only one it is made of, if it is
/// in the Library. Otherwise, why not.
pub fn over_target(app: &Cinder) -> Result<PathBuf, &'static str> {
    let tl = &app.editor.timeline;
    let first = tl.clips.first().map(|c| &c.source).ok_or("There is no clip to overwrite.")?;
    if tl.clips.iter().any(|c| c.source != *first) {
        return Err("This edit joins several clips, so there isn't one to overwrite.");
    }
    if tl.export.preset == ExportPreset::AudioOnly {
        return Err("Only the sound is being saved. Pick another preset to overwrite the clip.");
    }
    if !first.extension().and_then(|x| x.to_str()).is_some_and(|x| ["mkv", "mp4", "mov"].contains(&x.to_ascii_lowercase().as_str())) {
        return Err("Cinder can't write this kind of file. Save a new clip instead.");
    }
    if !app.library.iter().any(|i| i.path == *first) {
        return Err("This file isn't in your Library, so Cinder won't replace it.");
    }
    Ok(first.clone())
}

fn new_clip_path(config: &Config, name: &str, tl: &Timeline) -> PathBuf {
    config.storage.clips_dir.join(format!("{}.{}", cinder_core::template::sanitize(name.trim()), render::extension(tl)))
}

/// The ending of the file the popup would make.
fn save_extension(d: &SaveDraft, tl: &Timeline) -> &'static str {
    match render::extension(tl) {
        "mp4" if d.mov && d.place == Place::Elsewhere => "mov",
        ext => ext,
    }
}

/// The file chosen in the desktop's dialog, with the ending of its kind. Not
/// one the edit is made from, nor one the dialog didn't ask about.
fn file_for(chosen: &Path, ext: &str, tl: &Timeline) -> Result<PathBuf, String> {
    let to = if chosen.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        chosen.to_path_buf()
    } else {
        // Another kind's ending makes way; "v1.2" has none.
        let other = chosen.extension().is_some_and(|e| ["mp4", "mkv", "mov", "m4a"].iter().any(|k| e.eq_ignore_ascii_case(k)));
        let mut to = if other { chosen.with_extension("") } else { chosen.to_path_buf() }.into_os_string();
        to.push(format!(".{ext}"));
        let to = PathBuf::from(to);
        if to.exists() {
            return Err(format!("{} already exists.", library::file_name(&to)));
        }
        to
    };
    let same = |p: &PathBuf| *p == to || p.canonicalize().is_ok_and(|p| to.canonicalize().is_ok_and(|t| p == t));
    if tl.clips.iter().map(|c| &c.source).chain(tl.music.iter().map(|m| &m.source)).any(same) {
        return Err("This edit is made from that file, so it can't be saved over it here.".into());
    }
    Ok(to)
}

/// Make the edit as the popup says; `to` is the file, for one somewhere else.
fn start_export(app: &mut Cinder, to: Option<PathBuf>) -> Task<Message> {
    let over = over_target(app).ok();
    let e = &mut app.editor;
    let Some(d) = e.save.take(app.skin) else { return Task::none() };
    e.stop();
    let mut tl = e.timeline.clone();
    let over = over.filter(|_| d.place == Place::Over);
    // Saved over a clip, it stays the same kind of file.
    if let Some(p) = &over {
        tl.export.container = if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mkv")) { Container::Mkv } else { Container::Mp4 };
    }
    let elsewhere = to.is_some();
    let output = over.clone().or(to).unwrap_or_else(|| new_clip_path(&app.config, &d.name, &tl));
    // Made aside, so the original is untouched until all of it is there.
    let made = match &over {
        Some(p) => p.with_file_name(format!(".cinder-save-{}.{}", std::process::id(), render::extension(&tl))),
        None => output.clone(),
    };
    let a = app.skin.accent;
    let accent = ((a.r * 255.0) as u32) << 16 | ((a.g * 255.0) as u32) << 8 | (a.b * 255.0) as u32;
    let overlay = app.config.overlay.clone();
    // Of the first clip: an edit is still of that game.
    let game = app.library.iter().find(|i| i.path == tl.clips[0].source).map(|i| i.game.clone()).unwrap_or_default();
    let new_folder = d.new_folder.as_ref().map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    // One that is there already, whatever its capitals, is that one.
    let folder = new_folder.map(|n| app.folders.iter().find(|f| f.eq_ignore_ascii_case(&n)).cloned().unwrap_or(n)).or(d.folder);
    let config = app.config.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    e.export.open(ExportJob { progress: 0.0, cancel: cancel.clone(), output: output.clone(), over: over.is_some() }, app.skin);
    let (keep, to) = (tl.clone(), made.clone());
    // Off the UI thread: it reads key tracks and looks through fonts.
    let plan = move || {
        let burn = render::Burn { overlay, accent, titles: crate::titles::for_export(&tl) };
        render::plan_with(&tl, &to, Some(&burn))
    };
    run_export(plan, cancel, move || {
        if elsewhere {
            return Ok(Saved { path: output, original: None, elsewhere: true, folder: None });
        }
        finish_save(&config, &keep, &made, &output, over.is_some(), folder, game)
    })
}

/// What keeps the Save popup from saving, if anything does.
pub fn save_problem(app: &Cinder) -> Option<&'static str> {
    let d = app.editor.save.as_ref()?;
    match d.place {
        Place::Over => return over_target(app).err(),
        // Its name is asked for next.
        Place::Elsewhere => return None,
        Place::Cinder => {}
    }
    if cinder_core::template::sanitize(d.name.trim()).is_empty() {
        return Some("Give it a name.");
    }
    if new_clip_path(&app.config, &d.name, &app.editor.timeline).exists() {
        return Some("A clip with this name already exists.");
    }
    None
}

/// The edit is made: put it where it belongs, with its keys, game and folder.
fn finish_save(config: &Config, tl: &Timeline, made: &Path, output: &Path, over: bool, folder: Option<String>, game: String) -> Result<Saved, String> {
    use cinder_core::overlay::{joined, KeyTrack, Placement};
    // Read before the original moves away. Burned in, they aren't needed.
    let tracks: Vec<Option<KeyTrack>> = if tl.export.keys { Vec::new() } else { tl.clips.iter().map(|c| KeyTrack::load(&c.source)).collect() };
    let mut db = library::open_db(&library::db_path()).map_err(|e| e.to_string());
    let item = db.as_ref().ok().and_then(|db| library::items(db).ok()).and_then(|all| all.into_iter().find(|i| i.path == output));
    let original = if over {
        match library::replace_file(output, made) {
            Ok(t) => Some(t),
            Err(e) => {
                let _ = std::fs::remove_file(made);
                return Err(e);
            }
        }
    } else {
        None
    };
    let mut at = 0.0;
    let mut pieces = Vec::new();
    for (c, k) in tl.clips.iter().zip(&tracks) {
        if let Some(keys) = k {
            pieces.push(Placement { keys, src_in: c.in_s as f32, src_out: c.out_s as f32, at: at as f32, speed: c.speed as f32 });
        }
        at += c.duration();
    }
    if !pieces.is_empty() {
        let _ = joined(&pieces).save(output);
    }
    // The file is saved whatever the Library's notes say.
    if let Ok(db) = &mut db {
        let noted = (|| -> rusqlite::Result<()> {
            library::sync(db, config)?;
            match &item {
                Some(i) if over => {
                    library::set_meta(db, output, &library::Meta::of(i))?;
                    library::set_starred(db, output, i.starred)?;
                }
                _ => library::set_game_if_empty(db, output, &game)?,
            }
            let folder = if over { item.as_ref().and_then(|i| i.folder.as_deref()) } else { folder.as_deref() };
            if let Some(f) = folder {
                library::add_folder(db, f)?;
                library::set_folder(db, output, Some(f))?;
            }
            Ok(())
        })();
        if let Err(e) = noted {
            tracing::warn!("the saved edit's details: {e}");
        }
    }
    Ok(Saved { path: output.to_path_buf(), original, elsewhere: false, folder: folder.filter(|_| !over) })
}

/// The file at `path` is another one now: nothing about the old one is kept.
fn forget_file(e: &mut EditorState, path: &Path) {
    e.stop();
    e.undo.clear();
    e.redo.clear();
    e.select_only(None);
    e.playhead = 0.0;
    e.frame = None;
    e.assets.remove(path);
    e.assets_pending.remove(path);
    e.revision += 1;
    // Its open file is the old one.
    if let Some(p) = &e.previewer {
        p.0.send(player::Request::Release);
    }
}

/// A file was renamed: the edit, and every step of its history, follows it.
pub fn moved(e: &mut EditorState, from: &Path, to: &Path) -> Task<Message> {
    let mut any = false;
    for tl in e.undo.iter_mut().chain(&mut e.redo).chain(&mut e.before).chain(&mut e.reopened).chain([&mut e.timeline]) {
        any |= tl.rename_source(from, to);
    }
    if let Some(a) = e.assets.remove(from) {
        e.assets.insert(to.to_path_buf(), a);
    }
    if !any {
        return Task::none();
    }
    e.revision += 1;
    save(&e.timeline);
    load_assets(e)
}

pub fn uses(tl: &Timeline, path: &Path) -> bool {
    tl.clips.iter().any(|c| c.source == path) || tl.music.iter().any(|m| m.source == path)
}

/// Whether the timeline holds work on the edit saved over `path`, done
/// after it was saved.
pub fn worked_on_since(e: &EditorState, path: &Path) -> bool {
    let plain = |tl: &Timeline| {
        let mut tl = tl.clone();
        tl.export = Default::default();
        // Found out later, not work.
        tl.lanes.iter_mut().for_each(|l| l.silent = false);
        tl
    };
    uses(&e.timeline, path) && e.reopened.as_ref().is_none_or(|r| plain(r) != plain(&e.timeline))
}

/// The clip an edit was saved over came back from the trash. Work done since
/// goes on with the saved edit, now at `kept`; without any, the edit is back
/// as it was before it was saved.
pub fn original_is_back(app: &mut Cinder, kept: Option<PathBuf>) -> Task<Message> {
    let e = &mut app.editor;
    let Some((path, before)) = e.overwritten.take() else { return Task::none() };
    e.reopened = None;
    if let Some(kept) = kept {
        for tl in e.undo.iter_mut().chain(&mut e.redo).chain([&mut e.timeline]) {
            tl.rename_source(&path, &kept);
        }
        e.stop();
        if let Some(a) = e.assets.remove(&path) {
            e.assets.insert(kept.clone(), a);
        }
        save(&e.timeline);
        app.toast(ToastKind::Info, "Your edit is kept too", &format!("You went on editing it, so it is now {}.", library::file_name(&kept)), Some(kept));
        let e = &mut app.editor;
        return Task::batch([load_assets(e), want_frame(e, e.playhead)]);
    }
    // Something else is being edited by now: left alone.
    if !e.timeline.is_empty() && !uses(&e.timeline, &path) {
        e.assets.remove(&path);
        return Task::none();
    }
    forget_file(e, &path);
    e.timeline = before;
    save(&e.timeline);
    e.sync_mix();
    Task::batch([load_assets(e), want_frame(e, 0.0)])
}

/// While trimming, show the frame at the edge being moved.
fn preview_source(e: &mut EditorState, id: u64, head: bool) -> Task<Message> {
    let Some(i) = e.timeline.index_of(id) else { return Task::none() };
    let start = e.timeline.start_of(i);
    let t = if head { start } else { start + e.timeline.clips[i].duration() - 0.001 };
    want_frame(e, t.max(0.0))
}

fn run_export(plan: impl FnOnce() -> Result<render::RenderPlan, String> + Send + 'static, cancel: Arc<AtomicBool>, finish: impl FnOnce() -> Result<Saved, String> + Send + 'static) -> Task<Message> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
    std::thread::Builder::new()
        .name("cinder-export".into())
        .spawn(move || {
            let mut last = -1.0f32;
            let plan = match plan() {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.blocking_send(ed(EdMsg::Exported(Err(e))));
                    return;
                }
            };
            tracing::info!(graph = %plan.graph, "export");
            let res = render::run(
                &plan,
                |p| {
                    // A UI update per half percent is plenty.
                    if p - last >= 0.005 || p >= 1.0 {
                        last = p;
                        let _ = tx.try_send(ed(EdMsg::ExportProgress(p)));
                    }
                },
                &cancel,
            );
            let _ = tx.blocking_send(ed(EdMsg::Exported(res.and_then(|()| finish()))));
        })
        .expect("spawn export thread");
    Task::run(receiver_stream(rx), |m| m)
}

fn receiver_stream<T: Send + 'static>(rx: tokio::sync::mpsc::Receiver<T>) -> impl iced::futures::Stream<Item = T> + Send + 'static {
    iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
}

/// Ask the desktop's file chooser for videos or audio to import. Runs on the
/// shared portal runtime (see `cinder_engine::dbus`).
async fn pick_files() -> Result<Vec<PathBuf>, String> {
    cinder_engine::dbus::spawn(async {
        use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
        cinder_engine::dbus::ensure_registered().await;
        let request = SelectedFiles::open_file()
            .title("Import into the Editor")
            .modal(true)
            .multiple(true)
            .filter(FileFilter::new("Video and audio").mimetype("video/*").mimetype("audio/*"))
            .filter(FileFilter::new("Video").mimetype("video/*"))
            .filter(FileFilter::new("Audio").mimetype("audio/*"))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        match request.response() {
            Ok(files) => Ok(files.uris().iter().filter_map(|u| file_uri_to_path(u.as_str())).collect()),
            // Closing the dialog is not an error.
            Err(ashpd::Error::Response(_)) => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
}

/// Ask where to save a file, called `name` to begin with. None if the
/// person thought better of it.
pub async fn pick_save(title: &'static str, name: String) -> Result<Option<PathBuf>, String> {
    cinder_engine::dbus::spawn(async move {
        use ashpd::desktop::file_chooser::SelectedFiles;
        cinder_engine::dbus::ensure_registered().await;
        let request = SelectedFiles::save_file().title(title).modal(true).current_name(name.as_str()).send().await.map_err(|e| e.to_string())?;
        match request.response() {
            Ok(files) => Ok(files.uris().first().and_then(|u| file_uri_to_path(u.as_str()))),
            Err(ashpd::Error::Response(_)) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
}

/// `file:///a%20b.mkv` to `/a b.mkv`.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        out.push(bytes[i]);
        i += 1;
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

pub fn is_media(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("mkv" | "mp4" | "mov" | "webm" | "avi" | "m4v" | "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_decode() {
        assert_eq!(file_uri_to_path("file:///home/u/My%20Clip.mkv"), Some(PathBuf::from("/home/u/My Clip.mkv")));
        assert_eq!(file_uri_to_path("file:///a/%E2%9C%93.flac"), Some(PathBuf::from("/a/✓.flac")));
        assert_eq!(file_uri_to_path("https://x"), None);
    }

    #[test]
    fn a_file_somewhere_else_is_never_one_of_the_edits_own() {
        let dir = std::env::temp_dir().join(format!("cinder-save-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mkv");
        std::fs::write(&clip, "x").unwrap();
        std::fs::write(dir.join("taken.mp4"), "x").unwrap();
        let mut tl = Timeline::default();
        tl.add_clip(clip.clone(), 5.0, 1280, 720, 60.0, 1);
        assert!(file_for(&clip, "mkv", &tl).is_err());
        assert!(file_for(&dir.join(".").join("clip.mkv"), "mkv", &tl).is_err());
        assert_eq!(file_for(&clip, "mov", &tl).unwrap(), dir.join("clip.mov"));
        assert_eq!(file_for(&dir.join("v1.2"), "mov", &tl).unwrap(), dir.join("v1.2.mov"));
        assert!(file_for(&dir.join("taken"), "mp4", &tl).is_err(), "nobody was asked about that one");
        assert!(file_for(&dir.join("taken.mp4"), "mp4", &tl).is_ok(), "this one they were");
        let _ = std::fs::remove_dir_all(dir);
    }
}
