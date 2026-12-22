//! The clip popup: a capture played in the app with a seeker, its title,
//! tags, game and folder, its actions and a quick trim. Sharing and
//! converting have a popup of their own, which takes this one's place.
//!
//! It has a decoder of its own (the Editor's player, given a one-clip
//! timeline), which exists only while the popup is open.
//!
//! The seek bar shows the clip's loudness so loud moments stand out, and a
//! file with separate tracks can have each muted: heard at once, drawn in
//! the seek bar, and left out of what is shared.

use crate::app::{blocking, Anim, Cinder, Message, ToastKind};
use crate::library::{self, LibraryItem};
use cinder_core::cleanup::MediaKind;
use cinder_core::timeline::{hides_when_silent, is_master, mix_lanes_of, shown_lanes_of, Timeline};
use cinder_engine::media::frame::VideoFrame;
use cinder_engine::media::preview_audio::{AudioPlan, LiveMix, MixParams};
use cinder_engine::media::thumbs::MediaInfo;
use cinder_engine::media::mux::ConvertTarget;
use cinder_engine::media::{mux, player, thumbs};
use crate::transitions::Layer;
use iced::time::Instant;
use iced::{Subscription, Task};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Pictures are decoded at their own size up to 4K, like the Editor's: the
/// GPU scales them to the popup or the screen. Scaling down on the CPU first
/// cost sharpness (a 1440p clip went to 1080p and back up in fullscreen)
/// and CPU time.
const MAX_HEIGHT: u32 = 2160;

#[derive(Clone)]
pub struct Handle(Arc<player::Previewer>);

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handle")
    }
}

/// The quick trim's kept range, in seconds of the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trim {
    pub a: f64,
    pub b: f64,
    /// Play the range over and over.
    pub looping: bool,
    pub busy: bool,
}

/// The popup that takes the clip's place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sheet {
    Share,
    Convert { target: ConvertTarget, elsewhere: bool },
}

/// The file for chats: the clip itself, or a copy that fits. (None while
/// one would have to be made, which is only done when asked.)
#[derive(Debug, Clone)]
pub enum Share {
    Working {
        /// Tells this copy's messages from an earlier, cancelled one's.
        id: u64, progress: f32, cancel: Arc<AtomicBool> },
    /// Ready to post.
    Ready { path: PathBuf, bytes: u64, poor: bool },
    Failed(String),
}

/// What can be typed into the popup in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Game,
    Note,
}

/// The field being typed in, and the one for a new tag.
pub const EDIT_INPUT: &str = "viewer-edit";
pub const TAG_INPUT: &str = "viewer-tag";

pub struct Viewer {
    pub path: PathBuf,
    pub info: Option<MediaInfo>,
    tl: Timeline,
    pub frame: Option<Arc<VideoFrame>>,
    /// When the first frame came: it fades in over the still.
    seen: Option<Instant>,
    pub playhead: f64,
    pub playing: Option<u64>,
    /// It was playing when it was closed: it leaves looking as it did.
    left_playing: bool,
    play_clock: Option<(Instant, f64)>,
    token: u64,
    previewer: Option<Handle>,
    live: Arc<LiveMix>,
    pub trim: Option<Trim>,
    pub share: Option<Share>,
    pub sheet: Layer<Sheet>,
    /// Opened for the sheet alone, so it closes with it.
    direct: bool,
    /// The share file can be dragged out of the window; its picture.
    pub draggable: bool,
    drag_picture: Option<crate::drag_out::Picture>,
    /// "New link" was pressed once: the old one stops, so it asks.
    pub renew_asked: bool,
    pub edit: Option<(Field, String)>,
    /// The tags to choose from are unfolded.
    pub tagging: Layer<()>,
    pub tag_draft: String,
    /// What to go straight to once the file is read.
    then: Option<Pane>,
    /// The picture fills the screen, with the controls along the bottom.
    pub fullscreen: bool,
    /// Loudness of each audio track (linear RMS per slice), once read.
    levels: Option<Levels>,
    /// What the seek bar draws: the loudness of the tracks being heard,
    /// 0..1 per slice.
    pub wave: Option<Arc<Vec<f32>>>,
}

/// Per audio track, its loudness per slice of the clip.
pub type Levels = Arc<Vec<Vec<f32>>>;

/// Seconds the first frame takes to come in.
const FRAME_IN: f32 = 0.18;

/// Below this RMS level (-80 dB) a track counts as silent.
const SILENT: f32 = 1e-4;

/// The loudness of recently opened clips, so stepping back and forth
/// doesn't read files again.
static LEVELS: Mutex<Vec<(PathBuf, std::time::SystemTime, Levels)>> = Mutex::new(Vec::new());
const LEVELS_KEPT: usize = 16;

fn cached_levels(path: &std::path::Path) -> Option<Levels> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let cache = LEVELS.lock().ok()?;
    cache.iter().find(|(p, m, _)| p == path && *m == modified).map(|(_, _, l)| l.clone())
}

fn remember_levels(path: &std::path::Path, levels: Levels) {
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else { return };
    if let Ok(mut cache) = LEVELS.lock() {
        cache.retain(|(p, _, _)| p != path);
        cache.push((path.to_path_buf(), modified, levels));
        if cache.len() > LEVELS_KEPT {
            cache.remove(0);
        }
    }
}

/// What the popup can open straight onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Trim,
    Share,
    /// The share popup, with a public link being made.
    Link,
    /// Typing a new title.
    Rename,
    /// Start playing straight away.
    Play,
}

impl Viewer {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            info: None,
            tl: Timeline::default(),
            frame: None,
            seen: None,
            playhead: 0.0,
            playing: None,
            left_playing: false,
            play_clock: None,
            token: 0,
            previewer: None,
            live: Arc::new(LiveMix::default()),
            trim: None,
            share: None,
            sheet: Layer::new(280, 220),
            direct: false,
            draggable: false,
            drag_picture: None,
            renew_asked: false,
            edit: None,
            tagging: Layer::new(220, 180),
            tag_draft: String::new(),
            then: None,
            fullscreen: false,
            levels: None,
            wave: None,
        }
    }

    /// The tracks the popup offers to mute and solo: the separate tracks
    /// of a file that has more than one (Master is their mix, so it isn't
    /// offered).
    pub fn track_lanes(&self) -> Vec<usize> {
        let shown = shown_lanes_of(&self.tl.lanes);
        if shown.len() < 2 { Vec::new() } else { shown }
    }

    pub fn lane(&self, k: usize) -> Option<&cinder_core::timeline::Lane> {
        self.tl.lanes.get(k)
    }

    /// Whether lane `k` is being heard (not muted, and soloed if any is).
    pub fn lane_heard(&self, k: usize) -> bool {
        mix_lanes_of(&self.tl.lanes, true).contains(&k)
    }

    /// Whether the track had any sound at all (unknown until read: yes).
    pub fn lane_has_sound(&self, k: usize) -> bool {
        self.levels.as_ref().and_then(|l| l.get(k)).is_none_or(|v| v.iter().any(|&x| x > SILENT))
    }

    /// Whether a track is muted: the sound differs from the file's.
    pub fn custom_mix(&self) -> bool {
        self.tl.lanes.iter().any(|l| l.muted || l.solo)
    }

    /// The audio tracks a chat copy keeps, when not all of them.
    pub fn picked_tracks(&self) -> Option<Vec<usize>> {
        self.custom_mix().then(|| mix_lanes_of(&self.tl.lanes, true))
    }

    /// Names of the tracks being heard, for the share pane.
    pub fn heard_names(&self) -> Vec<String> {
        mix_lanes_of(&self.tl.lanes, true).into_iter().filter_map(|k| self.tl.lanes.get(k)).map(|l| l.title().to_string()).collect()
    }

    /// Apply mutes and solos to the sound and the seek bar.
    fn mix_changed(&mut self) {
        self.live.set(MixParams::of(&self.tl));
        self.wave = self.heard_wave();
    }

    /// The loudness of what is heard: the Master track while every track
    /// plays (it is their mix), else the heard tracks added up.
    fn heard_wave(&self) -> Option<Arc<Vec<f32>>> {
        let levels = self.levels.as_ref()?;
        let lanes = &self.tl.lanes;
        let n = levels.first()?.len();
        let master = (0..lanes.len()).find(|&i| is_master(lanes, i));
        let tracks: Vec<&Vec<f32>> = match master {
            Some(m) if !self.custom_mix() => levels.get(m).into_iter().collect(),
            _ => mix_lanes_of(lanes, true).into_iter().filter_map(|k| levels.get(k)).collect(),
        };
        // Unrelated sounds add up in power.
        Some(Arc::new((0..n).map(|i| thumbs::level_height(tracks.iter().map(|v| v.get(i).copied().unwrap_or(0.0).powi(2)).sum::<f32>().sqrt())).collect()))
    }

    /// The loudness has been read: hide app tracks that never made a sound
    /// and draw the seek bar.
    fn set_levels(&mut self, levels: Levels) {
        for (k, lane) in self.tl.lanes.iter_mut().enumerate() {
            if hides_when_silent(&lane.name) && levels.get(k).is_some_and(|v| v.iter().all(|&x| x <= SILENT)) {
                lane.silent = true;
            }
        }
        self.levels = Some(levels);
        self.mix_changed();
    }

    pub fn duration(&self) -> f64 {
        self.info.as_ref().map(|i| i.duration).unwrap_or(0.0)
    }

    pub fn is_video(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.width > 0)
    }

    fn next_token(&mut self) -> u64 {
        self.token += 1;
        self.token
    }

    fn show(&mut self, t: f64) {
        self.playhead = t.clamp(0.0, self.duration());
        if self.tl.clips.is_empty() {
            return;
        }
        if let Some(p) = self.previewer.clone() {
            let token = self.next_token();
            p.0.send(player::Request::Show { segments: Arc::new(player::segments(&self.tl)), at: self.playhead, token });
        }
    }

    fn play(&mut self, from: f64) {
        let Some(p) = self.previewer.clone() else { return };
        if self.tl.clips.is_empty() {
            return;
        }
        let token = self.next_token();
        self.playing = Some(token);
        self.play_clock = None;
        self.playhead = from;
        let audio = Some(Arc::new(AudioPlan::with_live(&self.tl, 1.0, self.live.clone())));
        p.0.send(player::Request::Play { segments: Arc::new(player::segments(&self.tl)), from, token, audio });
    }

    /// Whether to draw it as playing.
    pub fn looks_playing(&self) -> bool {
        self.playing.is_some() || self.left_playing
    }

    fn stop(&mut self) {
        if self.playing.take().is_some()
            && let Some(p) = &self.previewer
        {
            p.0.send(player::Request::Stop);
        }
        self.play_clock = None;
    }

    /// Show the frame due on screen and move the playhead with the clock
    /// while playing; loop the trim range.
    pub fn tick(&mut self, now: Instant) {
        if let (Some(token), Some(p)) = (self.playing, &self.previewer)
            && let Some((due, frame)) = p.0.queue().take(token, player::present_by(now))
        {
            // The first frame starts the clock; the sound started with it.
            if self.play_clock.is_none() {
                self.play_clock = Some((due, frame.at));
            }
            self.set_frame(frame);
        }
        if self.playing.is_some()
            && let Some((at, t0)) = self.play_clock
        {
            self.playhead = (t0 + now.saturating_duration_since(at).as_secs_f64()).min(self.duration());
            if let Some(t) = self.trim.filter(|t| t.looping)
                && self.playhead >= t.b
            {
                self.play(t.a);
            }
        }
    }

    /// The copy being made is not wanted any more.
    fn drop_copy(&self) {
        if let Some(Share::Working { cancel, .. }) = &self.share {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn set_frame(&mut self, frame: Arc<VideoFrame>) {
        self.frame = Some(frame);
        self.seen.get_or_insert_with(Instant::now);
    }

    /// How far the picture has come in over the still, 0 to 1.
    pub fn frame_in(&self, now: Instant, motion: f32) -> f32 {
        let since = self.seen.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        if motion <= 0.0 { 1.0 } else { (since / FRAME_IN).min(1.0) }
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        self.playing.is_some()
            || self.seen.is_some_and(|t| now.saturating_duration_since(t).as_secs_f32() < FRAME_IN) || self.sheet.is_animating(now) || self.tagging.is_animating(now)
    }

    pub fn sweep(&mut self, now: Instant) {
        self.sheet.sweep(now);
        self.tagging.sweep(now);
    }
}

#[derive(Debug, Clone)]
pub enum ViewMsg {
    Close,
    /// Fill the screen with the picture, or go back to the popup.
    Fullscreen(bool),
    /// Open a capture straight onto something.
    OpenWith(PathBuf, Pane),
    /// The previous (-1) or next (+1) capture in the list.
    Step(i32),
    Probed(PathBuf, Result<MediaInfo, String>),
    Ready(Handle),
    Out(player::Output),
    TogglePlay,
    Seek(f64),
    /// The loudness of the clip's tracks has been read.
    Levels(PathBuf, Result<Levels, String>),
    /// Mute or unmute one audio track.
    TrackMute(usize),
    TrimOpen,
    TrimClose,
    TrimRange(f64, f64),
    TrimLoop,
    /// Keep the range: over the original, or as a new clip.
    TrimSave(bool),
    /// Whether it replaced the original, the original, and the result.
    TrimDone(PathBuf, Result<(PathBuf, Option<library::Trashed>), String>),
    ShareOpen,
    /// Make a copy that fits a chat, and stop making it.
    ShareMake,
    ShareStop,
    /// Which copy (see `Share::Working`), and how far it is.
    ShareProgress(u64, f32),
    ShareDone(u64, Result<(PathBuf, u64, bool), String>),
    ShareCopy,
    ShareCopied(bool),
    /// A link of its own for the clip again, and the old one stopped.
    RenewLink,
    /// Whether files can be dragged out here, and what to carry along.
    DragReady(bool, Option<crate::drag_out::Picture>),
    DragKeepUp,
    DragOut,
    ConvertOpen,
    ConvertSet(ConvertTarget, bool),
    ConvertStart,
    /// Where to save the converted clip, once chosen.
    ConvertTo(PathBuf, ConvertTarget, Result<Option<PathBuf>, String>),
    SheetClose,
    Edit(Field),
    EditInput(String),
    EditDone,
    EditCancel,
    Tagging(bool),
    TagInput(String),
    TagAdd,
    TagToggle(String),
    /// Show everything with this tag.
    TagFind(String),
}

fn msg(m: ViewMsg) -> Message {
    Message::View(m)
}

/// The decoder, while the popup is open.
pub fn subscription(app: &Cinder) -> Subscription<Message> {
    if app.viewer.is_none() {
        return Subscription::none();
    }
    let decoder = Subscription::run_with(MAX_HEIGHT, |h| stream(*h)).map(Message::View);
    if app.viewer.as_ref().is_some_and(|v| v.draggable && v.sheet.is_some()) {
        let drag = iced::time::every(std::time::Duration::from_secs(1)).map(|_| msg(ViewMsg::DragKeepUp));
        return Subscription::batch([decoder, drag]);
    }
    decoder
}

fn stream(max_height: u32) -> impl iced::futures::Stream<Item = ViewMsg> + use<> {
    use iced::futures::SinkExt;
    iced::stream::channel(4, async move |mut out| {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<player::Output>(2);
        let previewer = player::Previewer::spawn(max_height, 240.0, move |o| tx.blocking_send(o).is_ok());
        let _ = out.send(ViewMsg::Ready(Handle(Arc::new(previewer)))).await;
        while let Some(o) = rx.recv().await {
            if out.send(ViewMsg::Out(o)).await.is_err() {
                break;
            }
        }
    })
}

/// Put the trimmed file `made` in the place of `clip`, which goes to the
/// trash with its overlay keys. If that fails the clip is as it was.
fn replace_with_trim(clip: &std::path::Path, made: &std::path::Path) -> Result<library::Trashed, String> {
    use cinder_core::overlay::sidecar;
    let original = library::replace_file(clip, made).inspect_err(|_| {
        let _ = std::fs::remove_file(made);
        let _ = std::fs::remove_file(sidecar(made));
    })?;
    if sidecar(made).exists() {
        let _ = std::fs::rename(sidecar(made), sidecar(clip));
    }
    Ok(original)
}

/// The clip was renamed: the popup goes on with it under its new name.
pub fn moved(app: &mut Cinder, from: &std::path::Path, to: &std::path::Path) {
    let Some(v) = app.viewer.as_mut().filter(|v| v.path == from) else { return };
    v.path = to.to_path_buf();
    v.tl.rename_source(from, to);
    if let Some(Share::Ready { path, .. }) = &mut v.share
        && path == from
    {
        *path = to.to_path_buf();
    }
}

/// The file being shown is another one now: read it again.
pub fn reread(app: &mut Cinder) -> Task<Message> {
    let Some(v) = app.viewer.as_ref() else { return Task::none() };
    if let Some(p) = &v.previewer {
        p.0.send(player::Request::Release);
    }
    let path = v.path.clone();
    open(app, path)
}

/// Open the popup on `path`.
pub fn open(app: &mut Cinder, path: PathBuf) -> Task<Message> {
    let handle = app.viewer.as_mut().and_then(|v| v.previewer.take());
    // What was being typed is kept.
    let typed = settle(app);
    if let Some(v) = app.viewer.as_mut() {
        v.stop();
        v.drop_copy();
    }
    let full = app.viewer.as_ref().is_some_and(|v| v.fullscreen);
    let mut v = Viewer::new(path.clone());
    v.previewer = handle;
    v.fullscreen = full;
    app.hover.leave();
    app.viewer.open(v, app.skin);
    let p = path.clone();
    let probe = Task::perform(blocking(move || cinder_engine::media::thumbs::info(&p).map_err(|e| e.to_string())), move |r| msg(ViewMsg::Probed(path.clone(), r)));
    Task::batch([typed, probe])
}

/// Change what is said about a capture: shown at once, then written down.
fn change_meta(app: &mut Cinder, path: &std::path::Path, change: impl FnOnce(&mut library::Meta)) -> Task<Message> {
    let mut change = Some(change);
    app.change_meta(&[path.to_path_buf()], |m| {
        if let Some(change) = change.take() {
            change(m);
        }
    })
}

/// Keep what is being typed, if anything.
fn settle(app: &mut Cinder) -> Task<Message> {
    let Some(v) = app.viewer.as_mut() else { return Task::none() };
    let Some((field, words)) = v.edit.take() else { return Task::none() };
    let path = v.path.clone();
    let words = words.trim().to_string();
    // The name shown may be made up from the file's: not a title then.
    let shown = app.library.iter().find(|i| i.path == path).map(|i| i.display_title()).unwrap_or_default();
    change_meta(app, &path, |m| match field {
        Field::Title if words == shown => {}
        Field::Title => m.title = words,
        Field::Game => m.game = words,
        Field::Note => m.notes = words,
    })
}

/// The Share popup is open: show what there is for a chat already.
fn open_share(app: &mut Cinder) -> Task<Message> {
    let limit = app.config.storage.share_limit_bytes();
    let window = app.window;
    let Some(v) = app.viewer.as_mut() else { return Task::none() };
    v.drop_copy();
    // A link is one click away now. (Not from tests: it is a real one.)
    if !cfg!(test) {
        cinder_engine::link::warm();
    }
    let ready = v.info.as_ref().and_then(|i| crate::chat_copy::already(&v.path, i, limit, v.picked_tracks().as_deref()));
    v.share = ready.map(|r| Share::Ready { bytes: std::fs::metadata(&r.path).map_or(0, |m| m.len()), path: r.path, poor: r.poor });
    let item = app.library.iter().find(|i| app.viewer.as_ref().is_some_and(|v| v.path == i.path)).cloned();
    window.map_or_else(Task::none, |w| listen_for_drag(w, item))
}

/// Make a copy of the clip that fits a chat.
fn make_copy(app: &mut Cinder) -> Task<Message> {
    let limit = app.config.storage.share_limit_bytes();
    let Some(v) = app.viewer.as_mut() else { return Task::none() };
    v.drop_copy();
    static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = COPIES.fetch_add(1, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    v.share = Some(Share::Working { id, progress: 0.0, cancel: cancel.clone() });
    let src = v.path.clone();
    let picked = v.picked_tracks();
    let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
    let copy = std::thread::Builder::new().name("cinder-share".into()).spawn(move || {
        let mut last = -1.0;
        let res = crate::chat_copy::prepare_watched(&src, limit, picked.as_deref(), &cancel, |p| {
            if p - last >= 0.01 || p >= 1.0 {
                last = p;
                let _ = tx.try_send(msg(ViewMsg::ShareProgress(id, p)));
            }
        });
        let res = res.map(|r| (r.path.clone(), std::fs::metadata(&r.path).map(|m| m.len()).unwrap_or(0), r.poor));
        let _ = tx.blocking_send(msg(ViewMsg::ShareDone(id, res)));
    });
    if let Err(e) = copy {
        v.share = Some(Share::Failed(e.to_string()));
        return Task::none();
    }
    Task::run(iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) }), |m| m)
}

/// Whether this desktop lets files be dragged out of the window.
fn listen_for_drag(window: iced::window::Id, item: Option<LibraryItem>) -> Task<Message> {
    use iced::window::raw_window_handle::RawDisplayHandle;
    let display = iced::window::run(window, |w| match w.display_handle().map(|h| h.as_raw()) {
        Ok(RawDisplayHandle::Wayland(h)) => Some(h.display.as_ptr() as usize),
        _ => None,
    });
    display.then(move |display| {
        let Some(display) = display else { return Task::none() };
        let item = item.clone();
        // Not on the window's own thread: it waits for the desktop's answer.
        Task::perform(
            blocking(move || {
                let picture = item.as_ref().and_then(library::thumbnail).and_then(|(w, h, px)| {
                    let img = image::RgbaImage::from_raw(w, h, px)?;
                    let small = image::imageops::thumbnail(&img, 200, (200 * h / w.max(1)).max(1));
                    Some((small.width(), small.height(), small.into_raw()))
                });
                // SAFETY: the connection of Cinder's windows is open until it quits.
                Ok((unsafe { crate::drag_out::listen(display as *mut _) }, picture))
            }),
            |r: Result<_, String>| r.map_or(Message::Noop, |(ok, picture)| msg(ViewMsg::DragReady(ok, picture))),
        )
    })
}

fn neighbours(app: &Cinder, path: &PathBuf, by: i32) -> Option<PathBuf> {
    let items: Vec<&LibraryItem> = app.visible_items();
    let i = items.iter().position(|it| &it.path == path)? as i32 + by;
    items.get(usize::try_from(i).ok()?).map(|it| it.path.clone())
}

/// The window is gone: nothing left to watch. What was being typed is kept.
pub fn window_closed(app: &mut Cinder) -> Task<Message> {
    let typed = settle(app);
    if let Some(v) = app.viewer.as_mut() {
        v.stop();
        v.drop_copy();
        crate::drag_out::rest();
        app.viewer.close_now();
    }
    typed
}

pub fn update(app: &mut Cinder, m: ViewMsg) -> Task<Message> {
    match m {
        ViewMsg::OpenWith(path, pane) => {
            app.select_item(Some(path.clone()));
            let t = open(app, path);
            let skin = app.skin;
            if let Some(v) = app.viewer.as_mut() {
                match pane {
                    // Nothing of the clip's own popup is seen first.
                    Pane::Share | Pane::Link => {
                        v.direct = true;
                        v.sheet = Layer::new(280, 220);
                        v.sheet.open_now(Sheet::Share);
                    }
                    Pane::Rename => return Task::batch([t, update(app, ViewMsg::Edit(Field::Title))]),
                    _ => v.sheet.close(skin),
                }
                v.then = Some(pane);
            }
            return t;
        }
        ViewMsg::Fullscreen(on) => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            v.fullscreen = on;
            return match app.window {
                Some(id) => iced::window::set_mode(id, if on { iced::window::Mode::Fullscreen } else { iced::window::Mode::Windowed }),
                None => Task::none(),
            };
        }
        ViewMsg::Close => {
            let typed = settle(app);
            let was_full = app.viewer.as_ref().is_some_and(|v| v.fullscreen);
            if let Some(v) = app.viewer.as_mut() {
                v.left_playing = v.playing.is_some();
                v.stop();
                v.drop_copy();
                crate::drag_out::rest();
            }
            // (A full screen one goes with the full screen.)
            if was_full { app.viewer.close_now() } else { app.viewer.close(app.skin) }
            if was_full && let Some(id) = app.window {
                return Task::batch([typed, iced::window::set_mode(id, iced::window::Mode::Windowed)]);
            }
            return typed;
        }
        ViewMsg::Step(by) => {
            let Some(path) = app.viewer.as_ref().and_then(|v| neighbours(app, &v.path, by)) else { return Task::none() };
            app.select_item(Some(path.clone()));
            return open(app, path);
        }
        ViewMsg::Probed(path, res) => {
            let Some(v) = app.viewer.as_mut().filter(|v| v.path == path) else { return Task::none() };
            match res {
                Ok(info) => {
                    v.tl = Timeline::default();
                    if info.width > 0 {
                        let id = v.tl.add_clip(path.clone(), info.duration, info.width, info.height, info.fps, info.audio_tracks);
                        v.tl.set_audio_names(id, info.audio_titles.clone());
                    }
                    // The seek bar's loudness: remembered, or read in the
                    // background (a fraction of a second for a clip).
                    let load = match (info.audio_tracks, cached_levels(&path)) {
                        (0, _) => Task::none(),
                        (_, Some(l)) => {
                            v.set_levels(l);
                            Task::none()
                        }
                        _ => {
                            // About 1500 slices whatever the length; at most 50 a second.
                            let per_second = (1500.0 / info.duration.max(1.0)).clamp(1.0, 50.0) as u32;
                            let p = path.clone();
                            Task::perform(blocking(move || thumbs::loudness(&p, per_second).map(Arc::new).map_err(|e| e.to_string())), {
                                let path = path.clone();
                                move |r| msg(ViewMsg::Levels(path.clone(), r))
                            })
                        }
                    };
                    v.info = Some(info);
                    v.show(0.0);
                    match v.then.take() {
                        Some(Pane::Trim) => return Task::batch([load, update(app, ViewMsg::TrimOpen)]),
                        Some(Pane::Link) => {
                            app.cloudflared = cinder_engine::link::cloudflared().is_some();
                            let make = if app.cloudflared && !app.links.contains_key(&path) { crate::links::update(app, crate::links::LinkMsg::Make(path, None)) } else { Task::none() };
                            return Task::batch([load, open_share(app), make]);
                        }
                        Some(Pane::Share) => {
                            app.cloudflared = cinder_engine::link::cloudflared().is_some();
                            return Task::batch([load, open_share(app)]);
                        }
                        // The decoder may still be starting: it plays once ready.
                        Some(Pane::Play) if v.previewer.is_none() => v.then = Some(Pane::Play),
                        Some(Pane::Play) => v.play(0.0),
                        Some(Pane::Rename) | None => {}
                    }
                    return load;
                }
                Err(e) => {
                    if v.sheet.is_some() {
                        v.share = Some(Share::Failed("The clip can't be read.".into()));
                    }
                    app.toast(ToastKind::Error, "Could not read this file", &e, None);
                }
            }
        }
        ViewMsg::Ready(h) => {
            if let Some(v) = app.viewer.as_mut() {
                v.previewer = Some(h);
                let at = v.playhead;
                if v.then == Some(Pane::Play) && !v.tl.clips.is_empty() {
                    v.then = None;
                    v.play(at);
                } else {
                    v.show(at);
                }
            }
        }
        ViewMsg::Out(o) => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            match o {
                // Playback frames come through the queue (see `tick`).
                player::Output::Frame { token, frame } => {
                    if token == v.token && v.playing.is_none() {
                        v.set_frame(frame);
                    }
                }
                player::Output::Ended { token } if v.playing == Some(token) => {
                    v.playing = None;
                    v.play_clock = None;
                    match v.trim.filter(|t| t.looping) {
                        Some(t) => v.play(t.a),
                        None => v.playhead = v.duration(),
                    }
                }
                player::Output::Error { message, .. } => tracing::warn!("clip player: {message}"),
                _ => {}
            }
        }
        ViewMsg::TogglePlay => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            if v.playing.is_some() {
                v.stop();
            } else {
                let end = v.trim.map(|t| t.b).unwrap_or(v.duration());
                let start = v.trim.map(|t| t.a).unwrap_or(0.0);
                let from = if v.playhead >= end - 0.05 || v.playhead < start { start } else { v.playhead };
                v.play(from);
            }
        }
        ViewMsg::Seek(t) => {
            if let Some(v) = app.viewer.as_mut() {
                let was = v.playing.is_some();
                v.stop();
                if was {
                    v.play(t.clamp(0.0, v.duration()));
                } else {
                    v.show(t);
                }
            }
        }
        ViewMsg::Levels(path, res) => match res {
            Ok(levels) => {
                remember_levels(&path, levels.clone());
                if let Some(v) = app.viewer.as_mut().filter(|v| v.path == path) {
                    v.set_levels(levels);
                }
            }
            // The seek bar just stays plain.
            Err(e) => tracing::info!("no loudness for {}: {e}", path.display()),
        },
        ViewMsg::TrackMute(k) => {
            if let Some(v) = app.viewer.as_mut()
                && let Some(lane) = v.tl.lanes.get_mut(k)
            {
                lane.muted = !lane.muted;
                v.mix_changed();
            }
        }
        ViewMsg::TrimOpen => {
            if let Some(v) = app.viewer.as_mut().filter(|v| v.is_video()) {
                v.stop();
                v.tagging.close(app.skin);
                v.trim = Some(Trim { a: 0.0, b: v.duration(), looping: false, busy: false });
                app.kick(crate::app::Anim::ViewerPane, 220);
            }
        }
        ViewMsg::TrimClose => {
            if let Some(v) = app.viewer.as_mut() {
                v.stop();
                v.trim = None;
            }
        }
        ViewMsg::TrimRange(a, b) => {
            if let Some(v) = app.viewer.as_mut()
                && let Some(t) = v.trim.as_mut()
            {
                let d = v.info.as_ref().map(|i| i.duration).unwrap_or(0.0);
                let (a, b) = (a.clamp(0.0, d), b.clamp(0.0, d));
                // At least half a second kept.
                let moved_start = (a - t.a).abs() > 1e-6;
                if b - a >= 0.5 {
                    t.a = a;
                    t.b = b;
                }
                let at = if moved_start { t.a } else { t.b };
                v.stop();
                v.show(at);
            }
        }
        ViewMsg::TrimLoop => {
            if let Some(v) = app.viewer.as_mut()
                && let Some(t) = v.trim.as_mut()
            {
                t.looping = !t.looping;
                let (on, a) = (t.looping, t.a);
                if on {
                    v.play(a);
                } else {
                    v.stop();
                }
            }
        }
        ViewMsg::TrimSave(replace) => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            // The Editor's cuts are places in the file as it is now.
            if replace && crate::editor::uses(&app.editor.timeline, &v.path) {
                app.toast(ToastKind::Info, "This clip is open in the Editor", "Replacing it would move the cuts in your edit. Save the trim as a new clip instead.", None);
                return Task::none();
            }
            let Some(t) = v.trim.as_mut().filter(|t| !t.busy) else { return Task::none() };
            t.busy = true;
            let (a, b) = (t.a, t.b);
            v.stop();
            let src = v.path.clone();
            let from = src.clone();
            return Task::perform(
                blocking(move || {
                    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("mkv").to_string();
                    let out = library::sibling_path(&src, Some("trimmed"), &ext);
                    mux::trim(&src, &out, a, b).map_err(|e| e.to_string())?;
                    // The overlay's keys follow the cut.
                    if let Some(keys) = cinder_core::overlay::KeyTrack::load(&src) {
                        let _ = keys.slice(a as f32, b as f32).save(&out);
                    }
                    if replace {
                        let original = replace_with_trim(&src, &out)?;
                        return Ok((src, Some(original)));
                    }
                    Ok((out, None))
                }),
                move |r| msg(ViewMsg::TrimDone(from.clone(), r)),
            );
        }
        ViewMsg::TrimDone(src, res) => {
            // The popup may have moved on to another clip, or be gone.
            let still_here = app.viewer.as_ref().is_some_and(|v| v.path == src);
            if still_here && let Some(t) = app.viewer.as_mut().and_then(|v| v.trim.as_mut()) {
                t.busy = false;
            }
            match res {
                Ok((out, original)) => {
                    let replace = original.is_some();
                    match original {
                        // The toast has the Undo that brings the whole clip back.
                        Some(t) => {
                            app.editor.replaced_elsewhere(&out);
                            app.overwritten(t);
                            // Its open file is the old one.
                            if let Some(p) = app.viewer.as_ref().and_then(|v| v.previewer.as_ref()) {
                                p.0.send(player::Request::Release);
                            }
                        }
                        None => app.toast(ToastKind::Clip, "Saved the trimmed clip", &library::file_name(&out), Some(out.clone())),
                    }
                    let config = app.config.clone();
                    let to = out.clone();
                    let carry = app.library_op_pub(move |db| library::carry_over(db, &config, &src, &to));
                    app.thumbs.remove(&out);
                    // A link shows the clip as it was; what was cut off may be why.
                    let carry = if replace { Task::batch([carry, crate::links::drop_link(app, &out)]) } else { carry };
                    if !still_here {
                        return carry;
                    }
                    // Show what was kept.
                    app.select_item(Some(out.clone()));
                    let reopen = open(app, out);
                    return Task::batch([carry, reopen]);
                }
                Err(e) => app.toast(ToastKind::Error, "Could not trim", &e, None),
            }
        }
        ViewMsg::ShareOpen => {
            app.cloudflared = cinder_engine::link::cloudflared().is_some();
            let typed = settle(app);
            let skin = app.skin;
            let Some(v) = app.viewer.as_mut().filter(|v| v.info.is_some()) else { return typed };
            v.stop();
            v.trim = None;
            v.renew_asked = false;
            v.sheet.open(Sheet::Share, skin);
            return Task::batch([typed, open_share(app)]);
        }
        ViewMsg::ShareMake => {
            app.kick(Anim::ShareStep, 260);
            return make_copy(app);
        }
        ViewMsg::ShareStop => {
            if let Some(v) = app.viewer.as_mut() {
                v.drop_copy();
                v.share = None;
                app.kick(Anim::ShareStep, 260);
            }
        }
        ViewMsg::ShareProgress(of, p) => {
            if let Some(Share::Working { id, progress, .. }) = app.viewer.as_mut().and_then(|v| v.share.as_mut())
                && *id == of
            {
                *progress = p;
            }
        }
        ViewMsg::ShareDone(of, res) => {
            let Some(v) = app.viewer.as_mut().filter(|v| matches!(v.share, Some(Share::Working { id, .. }) if id == of)) else { return Task::none() };
            match res {
                Ok((path, bytes, poor)) => {
                    v.share = Some(Share::Ready { path, bytes, poor });
                    app.kick(Anim::ShareStep, 260);
                    // It was made to be pasted. (A test leaves the real clipboard be.)
                    if !cfg!(test) {
                        return update(app, ViewMsg::ShareCopy);
                    }
                }
                Err(e) if e == mux::CANCELLED => {}
                Err(e) => {
                    v.share = Some(Share::Failed(e));
                    app.kick(Anim::ShareStep, 260);
                }
            }
        }
        ViewMsg::ShareCopy => {
            if let Some(Share::Ready { path, .. }) = app.viewer.as_ref().and_then(|v| v.share.clone()) {
                return Task::perform(blocking(move || Ok(cinder_engine::screenshot::copy_file_to_clipboard(&path))), |r| msg(ViewMsg::ShareCopied(r == Ok(true))));
            }
        }
        ViewMsg::ShareCopied(true) => app.toast(ToastKind::Info, "Copied", "Paste it into Discord with Ctrl V", None),
        ViewMsg::ShareCopied(false) => app.toast(ToastKind::Error, "Could not copy the file", "Drag it from its folder instead", None),
        ViewMsg::RenewLink => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            if !v.renew_asked {
                v.renew_asked = true;
                return Task::none();
            }
            v.renew_asked = false;
            let (path, tracks) = (v.path.clone(), v.picked_tracks());
            let stop = crate::links::drop_link(app, &path);
            // (In turn: the new one takes the old one's place.)
            return stop.chain(Task::done(Message::Link(crate::links::LinkMsg::Make(path, tracks))));
        }
        ViewMsg::DragReady(ok, picture) => {
            match app.viewer.as_mut().filter(|v| v.sheet.is_some()) {
                Some(v) => {
                    v.draggable = ok;
                    v.drag_picture = picture;
                }
                None => crate::drag_out::rest(),
            }
        }
        ViewMsg::DragKeepUp => crate::drag_out::keep_up(),
        ViewMsg::DragOut => {
            use iced::window::raw_window_handle::RawWindowHandle;
            let Some(window) = app.window else { return Task::none() };
            let Some(v) = app.viewer.as_ref().filter(|v| v.draggable) else { return Task::none() };
            let Some(Share::Ready { path, .. }) = v.share.clone() else { return Task::none() };
            let picture = v.drag_picture.clone();
            return iced::window::run(window, move |w| {
                if let Ok(RawWindowHandle::Wayland(h)) = w.window_handle().map(|h| h.as_raw()) {
                    // SAFETY: the window is open: it is lent for this call.
                    unsafe { crate::drag_out::start(h.surface.as_ptr(), &path, picture) };
                }
            })
            .discard();
        }
        ViewMsg::ConvertOpen => {
            let typed = settle(app);
            let skin = app.skin;
            if let Some(v) = app.viewer.as_mut().filter(|v| v.is_video()) {
                v.stop();
                v.trim = None;
                let mp4 = v.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
                v.sheet.open(Sheet::Convert { target: if mp4 { ConvertTarget::Mp4Share } else { ConvertTarget::Mp4 }, elsewhere: false }, skin);
            }
            return typed;
        }
        ViewMsg::ConvertSet(target, elsewhere) => {
            if let Some(s) = app.viewer.as_mut().and_then(|v| v.sheet.as_mut()) {
                *s = Sheet::Convert { target, elsewhere };
            }
        }
        ViewMsg::ConvertStart => {
            let Some(v) = app.viewer.as_ref() else { return Task::none() };
            let Some(Sheet::Convert { target, elsewhere }) = v.sheet.as_ref().copied() else { return Task::none() };
            let path = v.path.clone();
            if !elsewhere {
                return app.update(Message::Convert(path, target, None));
            }
            let name = format!("{}.{}", path.file_stem().unwrap_or_default().to_string_lossy(), target.extension());
            return Task::perform(crate::editor::pick_save("Save the converted clip", name), move |r| msg(ViewMsg::ConvertTo(path.clone(), target, r)));
        }
        ViewMsg::ConvertTo(path, target, Ok(Some(to))) => return app.update(Message::Convert(path, target, Some(to))),
        ViewMsg::ConvertTo(_, _, Ok(None)) => {}
        ViewMsg::ConvertTo(_, _, Err(e)) => app.toast(ToastKind::Error, "Could not open the file picker", &e, None),
        ViewMsg::SheetClose => {
            let skin = app.skin;
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            if v.direct {
                return update(app, ViewMsg::Close);
            }
            v.drop_copy();
            v.draggable = false;
            v.sheet.close(skin);
            crate::drag_out::rest();
        }
        ViewMsg::Edit(field) => {
            let typed = settle(app);
            let Some(v) = app.viewer.as_mut() else { return typed };
            let Some(item) = app.library.iter().find(|i| i.path == v.path) else { return typed };
            let now = match field {
                Field::Title => item.display_title(),
                Field::Game => item.game.clone(),
                Field::Note => item.notes.clone(),
            };
            v.edit = Some((field, now));
            return Task::batch([typed, iced::widget::operation::focus(EDIT_INPUT), iced::widget::operation::select_all(EDIT_INPUT)]);
        }
        ViewMsg::EditInput(s) => {
            if let Some((field, words)) = app.viewer.as_mut().and_then(|v| v.edit.as_mut()) {
                *words = s.chars().take(if *field == Field::Note { 500 } else { 120 }).collect();
            }
        }
        ViewMsg::EditDone => return settle(app),
        ViewMsg::EditCancel => {
            if let Some(v) = app.viewer.as_mut() {
                v.edit = None;
            }
        }
        ViewMsg::Tagging(on) => {
            let skin = app.skin;
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            v.tag_draft.clear();
            if on {
                v.tagging.open((), skin);
                return iced::widget::operation::focus(TAG_INPUT);
            }
            v.tagging.close(skin);
        }
        ViewMsg::TagInput(s) => {
            if let Some(v) = app.viewer.as_mut() {
                v.tag_draft = s.replace(',', "").chars().take(40).collect();
            }
        }
        ViewMsg::TagAdd => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            let (tag, path) = (std::mem::take(&mut v.tag_draft), v.path.clone());
            // Typing one it has already doesn't take it off.
            let has = app.library.iter().any(|i| i.path == path && i.tags.iter().any(|t| t.eq_ignore_ascii_case(tag.trim())));
            if !has {
                return change_meta(app, &path, |m| m.tags = library::toggle_tag(&m.tags, &tag));
            }
        }
        ViewMsg::TagToggle(tag) => {
            let Some(path) = app.viewer.as_ref().map(|v| v.path.clone()) else { return Task::none() };
            return change_meta(app, &path, |m| m.tags = library::toggle_tag(&m.tags, &tag));
        }
        ViewMsg::TagFind(tag) => {
            let kind = kind_of(app);
            let close = update(app, ViewMsg::Close);
            let go = app.update(Message::SelectTab(crate::app::Tab::for_kind(kind.unwrap_or(MediaKind::Clip))));
            return Task::batch([close, go, app.update(Message::LibrarySearch(tag))]);
        }
    }
    Task::none()
}

/// Whether the open capture is a video (screenshots show as a picture).
pub fn kind_of(app: &Cinder) -> Option<MediaKind> {
    let v = app.viewer.shown(app.now)?.it;
    app.library.iter().find(|i| i.path == v.path).map(|i| i.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clip with Master, Game, Mic and Discord tracks and known loudness.
    fn viewer() -> Viewer {
        let mut v = Viewer::new(PathBuf::from("/v/clip.mkv"));
        let id = v.tl.add_clip(v.path.clone(), 2.0, 1920, 1080, 60.0, 4);
        v.tl.set_audio_names(id, ["Master", "Game", "Mic", "Discord"].map(String::from).to_vec());
        // Master is the mix; Discord never made a sound.
        v.set_levels(Arc::new(vec![vec![0.5, 0.5], vec![0.4, 0.0], vec![0.0, 0.3], vec![0.0, 0.0]]));
        v
    }

    #[test]
    fn seek_bar_follows_what_is_heard() {
        let mut v = viewer();
        // Everything heard: the Master track as it is.
        assert_eq!(v.wave.as_deref().unwrap(), &[thumbs::level_height(0.5); 2]);
        assert_eq!(v.picked_tracks(), None, "an unchanged mix shares as it is");
        // Game muted: only the mic is left.
        v.tl.lanes[1].muted = true;
        v.mix_changed();
        assert_eq!(v.wave.as_deref().unwrap(), &[0.0, thumbs::level_height(0.3)]);
        assert_eq!(v.picked_tracks(), Some(vec![2]));
        assert!(!v.lane_heard(1) && v.lane_heard(2));
        // Soloing a track hears only it.
        v.tl.lanes[2].solo = true;
        v.mix_changed();
        assert_eq!(v.picked_tracks(), Some(vec![2]));
        assert_eq!(v.heard_names(), ["Mic"]);
    }

    #[test]
    fn silent_app_tracks_are_not_offered() {
        let v = viewer();
        assert_eq!(v.track_lanes(), vec![1, 2], "Master and the silent Discord track are left out");
        assert!(v.lane_has_sound(1) && !v.lane_has_sound(3));
    }
}
