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
use cinder_core::config::{Config, Container};
use cinder_core::timeline::{AudioMode, BlurQuality, ExportCodec, ExportQuality, Resolution, Timeline};
use cinder_engine::media::frame::VideoFrame;
use cinder_engine::media::{player, render, thumbs};
use iced::futures::SinkExt;
use iced::widget::image::Handle;
use iced::{Subscription, Task};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Waveform resolution: peaks per second of source.
pub const WAVE_RATE: u32 = 25;
/// Undo depth.
const HISTORY: usize = 100;

/// Stills and audio outlines of one source file.
#[derive(Debug, Clone, Default)]
pub struct SourceAssets {
    /// (source time, still), in time order.
    pub stills: Vec<(f64, Handle)>,
    pub aspect: f32,
    /// One outline per audio stream, `WAVE_RATE` peaks per second.
    pub waves: Vec<Vec<f32>>,
}

impl SourceAssets {
    pub fn still_at(&self, t: f64) -> Option<&Handle> {
        let i = self.stills.partition_point(|(at, _)| *at <= t);
        self.stills.get(i.saturating_sub(1)).map(|(_, h)| h)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Clip,
    Export,
}

pub struct ExportJob {
    pub progress: f32,
    pub cancel: Arc<AtomicBool>,
    pub output: PathBuf,
}

/// The previewer thread, shared with the UI as a cheap handle.
#[derive(Clone)]
pub struct PreviewerHandle(Arc<player::Previewer>);

impl std::fmt::Debug for PreviewerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreviewerHandle")
    }
}

pub struct EditorState {
    pub timeline: Timeline,
    undo: Vec<Timeline>,
    redo: Vec<Timeline>,
    pub playhead: f64,
    pub selected: Option<u64>,
    /// 1 fits the whole timeline in view.
    pub zoom: f32,
    pub snap: bool,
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
    pub assets: HashMap<PathBuf, SourceAssets>,
    assets_pending: HashSet<PathBuf>,
    pub export: Option<ExportJob>,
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
            zoom: 1.0,
            snap: true,
            panel: Panel::Clip,
            frame: None,
            previewer: None,
            token: 0,
            pending_show: None,
            playing: None,
            assets: HashMap::new(),
            assets_pending: HashSet::new(),
            export: None,
            add_open: false,
        }
    }
}

impl EditorState {
    pub fn is_playing(&self) -> bool {
        self.playing.is_some()
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Remember the timeline as it is, before an edit.
    fn checkpoint(&mut self) {
        self.undo.push(self.timeline.clone());
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn stop(&mut self) {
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
    Audio(AudioMode),
    Blur(bool),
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
    TogglePlay,
    JumpCut(i32),
    Step(f64),
    PreviewerReady(PreviewerHandle),
    Preview(player::Output),

    /// Run several edits in order (used by context menus).
    Batch(Vec<EdMsg>),
    /// Ripple-trim the clip under the playhead so it starts / ends there.
    TrimStartToPlayhead,
    TrimEndToPlayhead,

    Select(Option<u64>),
    Panel(Panel),
    /// Snapshot for undo at the start of a drag.
    Checkpoint,
    Split,
    Delete,
    Duplicate,
    Shift(isize),
    MoveClip(u64, usize),
    Speed(f64),
    TrimIn(u64, f64),
    TrimOut(u64, f64),
    NudgeIn(f64),
    NudgeOut(f64),
    MusicAt(u64, f64),
    MusicGain(u64, f32),
    LaneMute(usize),
    LaneGain(usize, f32),
    MusicMute,
    Undo,
    Redo,
    Clear,
    Zoom(f32),
    ToggleSnap,

    Set(ExportSet),
    Export,
    ExportProgress(f32),
    Exported(Result<PathBuf, String>),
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
            | EdMsg::Shift(_)
            | EdMsg::MoveClip(..)
            | EdMsg::Speed(_)
            | EdMsg::NudgeIn(_)
            | EdMsg::NudgeOut(_)
            | EdMsg::LaneMute(_)
            | EdMsg::MusicMute
            | EdMsg::Clear
            | EdMsg::Set(_)
    )
}

/// Edits sent continuously while dragging: autosaved, but the undo point was
/// taken when the drag began.
fn drags(msg: &EdMsg) -> bool {
    matches!(msg, EdMsg::TrimIn(..) | EdMsg::TrimOut(..) | EdMsg::MusicAt(..) | EdMsg::MusicGain(..) | EdMsg::LaneGain(..))
}

fn ed(msg: EdMsg) -> Message {
    Message::Ed(msg)
}

pub fn update(app: &mut Cinder, msg: EdMsg) -> Task<Message> {
    let e = &mut app.editor;
    if edits(&msg) {
        e.checkpoint();
    }
    let changed = edits(&msg) || drags(&msg);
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
            e.checkpoint();
            if info.width > 0 {
                let id = e.timeline.add_clip(path.clone(), info.duration, info.width, info.height, info.fps, info.audio_tracks);
                e.selected = Some(id);
            } else if info.audio_tracks > 0 {
                let id = e.timeline.add_music(path.clone(), info.duration, e.playhead);
                e.selected = Some(id);
            } else {
                e.undo.pop();
                app.toast(ToastKind::Error, "Nothing to edit in that file", &library::file_name(&path), None);
                return Task::none();
            }
            e.panel = Panel::Clip;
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
            Task::none()
        }

        EdMsg::Seek(t) => {
            e.stop();
            e.playhead = t;
            e.clamp_playhead();
            want_frame(e, e.playhead)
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
            if let Some(p) = e.previewer.clone() {
                let token = e.next_token();
                e.playing = Some(token);
                p.0.send(player::Request::Play { segments: Arc::new(player::segments(&e.timeline)), from: e.playhead, token });
            }
            Task::none()
        }
        EdMsg::PreviewerReady(handle) => {
            e.previewer = Some(handle);
            let at = e.pending_show.take().unwrap_or(e.playhead);
            want_frame(e, at)
        }
        EdMsg::Preview(out) => {
            match out {
                player::Output::Frame { token, frame } => {
                    if e.playing == Some(token) {
                        e.playhead = frame.at;
                        e.frame = Some(frame);
                    } else if token == e.token && e.playing.is_none() {
                        e.frame = Some(frame);
                    }
                }
                player::Output::Ended { token } => {
                    if e.playing == Some(token) {
                        e.playing = None;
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
        EdMsg::Batch(msgs) => {
            let tasks: Vec<Task<Message>> = msgs.into_iter().map(|m| update(app, m)).collect();
            return Task::batch(tasks);
        }
        EdMsg::TrimStartToPlayhead | EdMsg::TrimEndToPlayhead => {
            e.stop();
            let start = matches!(msg, EdMsg::TrimStartToPlayhead);
            let done = if start { e.timeline.trim_start_to(e.playhead) } else { e.timeline.trim_end_to(e.playhead) };
            match done {
                Some(id) => {
                    e.selected = Some(id);
                    // Keep the playhead on the cut: the clip's new start, or its new end.
                    if let Some((a, b)) = e.timeline.clip_span(id) {
                        e.playhead = if start { a } else { (b - 1e-3).max(a) };
                    }
                    e.clamp_playhead();
                    want_frame(e, e.playhead)
                }
                None => {
                    e.undo.pop();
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
            e.selected = id;
            if id.is_some() {
                e.panel = Panel::Clip;
            }
            Task::none()
        }
        EdMsg::Panel(p) => {
            e.panel = p;
            Task::none()
        }
        EdMsg::Checkpoint => {
            e.stop();
            e.checkpoint();
            Task::none()
        }
        EdMsg::Split => {
            e.stop();
            match e.timeline.split_at(e.playhead) {
                Some(id) => e.selected = Some(id),
                None => {
                    e.undo.pop();
                }
            }
            Task::none()
        }
        EdMsg::Delete => {
            if let Some(id) = e.selected.take() {
                e.stop();
                e.timeline.remove(id);
                e.clamp_playhead();
                want_frame(e, e.playhead)
            } else {
                e.undo.pop();
                Task::none()
            }
        }
        EdMsg::Duplicate => {
            if let Some(new) = e.selected.and_then(|id| e.timeline.duplicate(id)) {
                e.selected = Some(new);
            } else {
                e.undo.pop();
            }
            Task::none()
        }
        EdMsg::Shift(by) => {
            if !e.selected.is_some_and(|id| e.timeline.shift(id, by)) {
                e.undo.pop();
            }
            want_frame(e, e.playhead)
        }
        EdMsg::MoveClip(id, index) => {
            if !e.timeline.move_to(id, index) {
                e.undo.pop();
            }
            e.selected = Some(id);
            want_frame(e, e.playhead)
        }
        EdMsg::Speed(s) => {
            if let Some(id) = e.selected {
                e.timeline.set_speed(id, s);
                e.clamp_playhead();
            }
            Task::none()
        }
        EdMsg::TrimIn(id, t) => {
            e.timeline.set_in(id, t);
            e.clamp_playhead();
            preview_source(e, id, true)
        }
        EdMsg::TrimOut(id, t) => {
            e.timeline.set_out(id, t);
            e.clamp_playhead();
            preview_source(e, id, false)
        }
        EdMsg::NudgeIn(by) | EdMsg::NudgeOut(by) => {
            let head = matches!(msg, EdMsg::NudgeIn(_));
            let Some(id) = e.selected else { return Task::none() };
            if let Some(c) = e.timeline.clips.iter().find(|c| c.id == id) {
                if head { e.timeline.set_in(id, c.in_s + by) } else { e.timeline.set_out(id, c.out_s + by) }
            } else if let Some(m) = e.timeline.music.iter().find(|m| m.id == id) {
                if head { e.timeline.set_music_at(id, m.at + by) } else { e.timeline.set_out(id, m.out_s + by) }
            }
            e.clamp_playhead();
            preview_source(e, id, head)
        }
        EdMsg::MusicAt(id, at) => {
            e.timeline.set_music_at(id, at);
            Task::none()
        }
        EdMsg::MusicGain(id, g) => {
            e.timeline.set_music_gain(id, g);
            Task::none()
        }
        EdMsg::LaneMute(i) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                l.muted = !l.muted;
            }
            Task::none()
        }
        EdMsg::LaneGain(i, g) => {
            if let Some(l) = e.timeline.lanes.get_mut(i) {
                l.gain_db = g;
            }
            Task::none()
        }
        EdMsg::MusicMute => {
            e.timeline.music_lane.muted = !e.timeline.music_lane.muted;
            Task::none()
        }
        EdMsg::Undo | EdMsg::Redo => {
            let undo = matches!(msg, EdMsg::Undo);
            let (from, to) = if undo { (&mut e.undo, &mut e.redo) } else { (&mut e.redo, &mut e.undo) };
            if let Some(prev) = from.pop() {
                to.push(std::mem::replace(&mut e.timeline, prev));
                e.stop();
                e.clamp_playhead();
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
            e.selected = None;
            e.playhead = 0.0;
            e.frame = None;
            // Nothing left to show: close the files the previewer had open.
            if let Some(p) = &e.previewer {
                p.0.send(player::Request::Release);
            }
            Task::none()
        }
        EdMsg::Zoom(z) => {
            e.zoom = z.clamp(1.0, 40.0);
            Task::none()
        }
        EdMsg::ToggleSnap => {
            e.snap = !e.snap;
            Task::none()
        }

        EdMsg::Set(s) => {
            let x = &mut e.timeline.export;
            match s {
                ExportSet::Resolution(v) => x.resolution = v,
                ExportSet::Fps(v) => x.fps = v,
                ExportSet::Codec(v) => x.codec = v,
                ExportSet::Quality(v) => x.quality = v,
                ExportSet::Container(v) => x.container = v,
                ExportSet::Audio(v) => x.audio = v,
                ExportSet::Blur(v) => x.motion_blur.enabled = v,
                ExportSet::Shutter(v) => x.motion_blur.shutter = v,
                ExportSet::BlurQuality(v) => x.motion_blur.quality = v,
            }
            Task::none()
        }
        EdMsg::Export => {
            if e.export.is_some() || e.timeline.clips.is_empty() {
                return Task::none();
            }
            e.stop();
            let ext = match e.timeline.export.container {
                Container::Mkv => "mkv",
                Container::Mp4 => "mp4",
            };
            // Edits are clips: they go to the Clips folder, named after the first clip.
            let first = e.timeline.clips[0].source.file_name().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("Edit.mkv"));
            let output = library::sibling_path(&app.config.storage.clips_dir.join(first), Some("edit"), ext);
            let plan = match render::plan(&e.timeline, &output) {
                Ok(p) => p,
                Err(err) => {
                    app.toast(ToastKind::Error, "Nothing to export", &err, None);
                    return Task::none();
                }
            };
            tracing::info!(graph = %plan.graph, "export");
            let cancel = Arc::new(AtomicBool::new(false));
            e.export = Some(ExportJob { progress: 0.0, cancel: cancel.clone(), output });
            run_export(plan, cancel)
        }
        EdMsg::ExportProgress(p) => {
            if let Some(job) = &mut e.export {
                job.progress = p;
            }
            Task::none()
        }
        EdMsg::Exported(res) => {
            e.export = None;
            match res {
                Ok(out) => {
                    app.toast(ToastKind::Clip, "Edit exported", &library::file_name(&out), Some(out));
                    return app.refresh_library();
                }
                Err(err) if err.contains("cancel") => app.toast(ToastKind::Info, "Export cancelled", "Nothing was saved.", None),
                Err(err) => app.toast(ToastKind::Error, "Export failed", &err, None),
            }
            Task::none()
        }
        EdMsg::CancelExport => {
            if let Some(job) = &e.export {
                job.cancel.store(true, Ordering::Relaxed);
            }
            Task::none()
        }
    };
    if changed {
        save(&app.editor.timeline);
    }
    task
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
                let mut a = SourceAssets { aspect: 16.0 / 9.0, ..Default::default() };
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
            p.0.send(player::Request::Show { segments: Arc::new(player::segments(&e.timeline)), at: t, token });
        }
        None => e.pending_show = Some(t),
    }
    Task::none()
}

/// Leaving the Editor: stop playback, end the previewer thread (its decoders
/// and hardware surfaces go with it) and drop the viewer's frame.
pub fn release(e: &mut EditorState) {
    e.stop();
    e.previewer = None;
    e.frame = None;
    e.pending_show = None;
}

/// Previewer frames are decoded at most this tall: the viewer's size in
/// real pixels, in steps so a window resize doesn't restart the thread.
fn preview_height(app: &Cinder) -> u32 {
    let px = (app.window_height * app.scale).max(1.0);
    let step = 360.0;
    ((px / step).ceil() * step).clamp(720.0, 2160.0) as u32
}

/// The Editor's previewer thread, alive only while this subscription is.
pub fn previewer_subscription(app: &Cinder) -> Subscription<Message> {
    Subscription::run_with(preview_height(app), |max_h| previewer_stream(*max_h)).map(Message::Ed)
}

fn previewer_stream(max_height: u32) -> impl iced::futures::Stream<Item = EdMsg> + use<> {
    iced::stream::channel(4, async move |mut out| {
        // Two frames in flight at most: the queue between the decoder and
        // the UI stays tiny however fast the decoder is.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<player::Output>(2);
        let previewer = player::Previewer::spawn(max_height, 60.0, move |o| tx.blocking_send(o).is_ok());
        let _ = out.send(EdMsg::PreviewerReady(PreviewerHandle(Arc::new(previewer)))).await;
        while let Some(o) = rx.recv().await {
            if out.send(EdMsg::Preview(o)).await.is_err() {
                break;
            }
        }
    })
}

/// While trimming, show the frame at the edge being moved.
fn preview_source(e: &mut EditorState, id: u64, head: bool) -> Task<Message> {
    let Some(i) = e.timeline.index_of(id) else { return Task::none() };
    let start = e.timeline.start_of(i);
    let t = if head { start } else { start + e.timeline.clips[i].duration() - 0.001 };
    want_frame(e, t.max(0.0))
}

fn run_export(plan: render::RenderPlan, cancel: Arc<AtomicBool>) -> Task<Message> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
    std::thread::Builder::new()
        .name("cinder-export".into())
        .spawn(move || {
            let mut last = -1.0f32;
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
            let _ = tx.blocking_send(ed(EdMsg::Exported(res.map(|_| plan.output.clone()))));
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
}
