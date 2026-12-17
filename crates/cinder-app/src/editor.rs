//! The Editor tab's state and its update logic: a timeline with undo, a
//! viewer fed by single-frame decodes or real-time playback, per-source
//! stills and waveforms for the lanes, and background exports.

use crate::app::{blocking, Cinder, Message, Tab, ToastKind};
use crate::library;
use cinder_core::config::{Config, Container};
use cinder_core::timeline::{AudioMode, BlurQuality, ExportCodec, ExportQuality, Resolution, Timeline};
use cinder_engine::media::{player, render, thumbs};
use iced::widget::image::Handle;
use iced::Task;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Height of viewer frames, in pixels.
const VIEW_H: u32 = 360;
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
    pub frame: Option<Handle>,
    frame_busy: bool,
    frame_want: Option<f64>,
    playing: Option<(u64, Arc<AtomicBool>)>,
    play_gen: u64,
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
            frame_busy: false,
            frame_want: None,
            playing: None,
            play_gen: 0,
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
        if let Some((_, flag)) = self.playing.take() {
            flag.store(true, Ordering::Relaxed);
        }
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
    FrameReady(f64, Option<Handle>),
    TogglePlay,
    PlayFrame(u64, f64, Handle),
    PlayEnded(u64),
    JumpCut(i32),
    Step(f64),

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
        EdMsg::FrameReady(t, handle) => {
            e.frame_busy = false;
            if e.playing.is_none()
                && let Some(h) = handle {
                    e.frame = Some(h);
                }
            match e.frame_want.take() {
                Some(next) if (next - t).abs() > 1e-6 => want_frame(e, next),
                _ => Task::none(),
            }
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
            e.play_gen += 1;
            let flag = Arc::new(AtomicBool::new(false));
            e.playing = Some((e.play_gen, flag.clone()));
            play(e.play_gen, player::segments(&e.timeline), e.playhead, flag)
        }
        EdMsg::PlayFrame(run, at, h) => {
            if e.playing.as_ref().is_some_and(|(g, _)| *g == run) {
                e.playhead = at;
                e.frame = Some(h);
            }
            Task::none()
        }
        EdMsg::PlayEnded(run) => {
            if e.playing.as_ref().is_some_and(|(g, _)| *g == run) {
                e.playing = None;
            }
            Task::none()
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

/// Show the frame at timeline time `t`, decoding at most one at a time and
/// skipping to the latest request.
fn want_frame(e: &mut EditorState, t: f64) -> Task<Message> {
    if e.frame_busy {
        e.frame_want = Some(t);
        return Task::none();
    }
    let Some(hit) = e.timeline.locate(t) else {
        e.frame = None;
        return Task::none();
    };
    e.frame_busy = true;
    let path = e.timeline.clips[hit.index].source.clone();
    let at = hit.source;
    Task::perform(
        blocking(move || thumbs::frame_at(&path, at, VIEW_H).map_err(|e| e.to_string())),
        move |res| ed(EdMsg::FrameReady(t, res.ok().map(|f| Handle::from_rgba(f.width, f.height, f.rgba)))),
    )
}

/// While trimming, show the frame at the edge being moved.
fn preview_source(e: &mut EditorState, id: u64, head: bool) -> Task<Message> {
    let Some(i) = e.timeline.index_of(id) else { return Task::none() };
    let start = e.timeline.start_of(i);
    let t = if head { start } else { start + e.timeline.clips[i].duration() - 0.001 };
    want_frame(e, t.max(0.0))
}

fn play(run: u64, segments: Vec<player::Segment>, from: f64, stop: Arc<AtomicBool>) -> Task<Message> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Message>(2);
    std::thread::Builder::new()
        .name("cinder-player".into())
        .spawn(move || {
            let res = player::play(&segments, from, VIEW_H, 30.0, &stop, |f| tx.blocking_send(ed(EdMsg::PlayFrame(run, f.at, Handle::from_rgba(f.width, f.height, f.rgba)))).is_ok());
            if let Err(err) = res {
                tracing::warn!(%err, "preview playback stopped");
            }
            let _ = tx.blocking_send(ed(EdMsg::PlayEnded(run)));
        })
        .expect("spawn player thread");
    Task::run(receiver_stream(rx), |m| m)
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

/// Ask the desktop's file chooser for videos or audio to import.
async fn pick_files() -> Result<Vec<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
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
