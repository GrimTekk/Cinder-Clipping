//! The clip popup: a capture played in the app with a seeker, its details
//! and actions, a quick trim, and a copy that fits a chat app's size limit.
//!
//! It has a decoder of its own (the Editor's player, given a one-clip
//! timeline), which exists only while the popup is open.

use crate::app::{blocking, Cinder, Message, ToastKind};
use crate::library::{self, LibraryItem};
use cinder_core::cleanup::MediaKind;
use cinder_core::timeline::Timeline;
use cinder_engine::media::frame::VideoFrame;
use cinder_engine::media::preview_audio::{AudioPlan, LiveMix};
use cinder_engine::media::thumbs::MediaInfo;
use cinder_engine::media::{mux, player, share};
use iced::time::Instant;
use iced::{Subscription, Task};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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

/// Making a copy for chat.
#[derive(Debug, Clone)]
pub enum Share {
    /// Too big as it is: how the copy would look, and replace or keep both?
    Ask { fit: share::Fit, limit_mb: u32 },
    Working { progress: f32, cancel: Arc<AtomicBool> },
    /// Ready to post.
    Ready { path: PathBuf, bytes: u64 },
}

pub struct Viewer {
    pub path: PathBuf,
    pub info: Option<MediaInfo>,
    tl: Timeline,
    pub frame: Option<Arc<VideoFrame>>,
    pub playhead: f64,
    pub playing: Option<u64>,
    play_clock: Option<(Instant, f64)>,
    token: u64,
    previewer: Option<Handle>,
    live: Arc<LiveMix>,
    pub trim: Option<Trim>,
    pub share: Option<Share>,
    /// Title, game, tags and the file shown under the player.
    pub details: bool,
    /// Go straight to trimming or sharing once the file is read.
    then: Option<Pane>,
    /// The picture fills the screen, with the controls along the bottom.
    pub fullscreen: bool,
}

/// What the popup can open straight onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Trim,
    Share,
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
            playhead: 0.0,
            playing: None,
            play_clock: None,
            token: 0,
            previewer: None,
            live: Arc::new(LiveMix::default()),
            trim: None,
            share: None,
            details: false,
            then: None,
            fullscreen: false,
        }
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
            self.frame = Some(frame);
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

    pub fn busy(&self) -> bool {
        self.playing.is_some() || matches!(self.share, Some(Share::Working { .. }))
    }
}

#[derive(Debug, Clone)]
pub enum ViewMsg {
    Close,
    /// Fill the screen with the picture, or go back to the popup.
    Fullscreen(bool),
    /// Open a capture straight onto its trim or share pane.
    OpenWith(PathBuf, Pane),
    /// The previous (-1) or next (+1) capture in the list.
    Step(i32),
    Probed(PathBuf, Result<MediaInfo, String>),
    Ready(Handle),
    Out(player::Output),
    TogglePlay,
    Seek(f64),
    Details(bool),
    TrimOpen,
    TrimClose,
    TrimRange(f64, f64),
    TrimLoop,
    /// Keep the range: over the original, or as a new clip.
    TrimSave(bool),
    TrimDone(bool, Result<PathBuf, String>),
    ShareOpen,
    /// Make the copy: replacing the original, or as a new clip.
    ShareMake(bool),
    ShareProgress(f32),
    ShareDone(bool, Result<(PathBuf, u64), String>),
    ShareCancel,
    ShareCopy,
    ShareClose,
}

fn msg(m: ViewMsg) -> Message {
    Message::View(m)
}

/// The decoder, while the popup is open.
pub fn subscription(app: &Cinder) -> Subscription<Message> {
    if app.viewer.is_none() {
        return Subscription::none();
    }
    Subscription::run_with(MAX_HEIGHT, |h| stream(*h)).map(Message::View)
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

/// Open the popup on `path`.
pub fn open(app: &mut Cinder, path: PathBuf) -> Task<Message> {
    let handle = app.viewer.as_mut().and_then(|v| v.previewer.take());
    if let Some(v) = app.viewer.as_mut() {
        v.stop();
    }
    let full = app.viewer.as_ref().is_some_and(|v| v.fullscreen);
    let mut v = Viewer::new(path.clone());
    v.previewer = handle;
    v.fullscreen = full;
    app.viewer = Some(v);
    app.kick(crate::app::Anim::Viewer, 260);
    let p = path.clone();
    Task::perform(blocking(move || cinder_engine::media::thumbs::info(&p).map_err(|e| e.to_string())), move |r| msg(ViewMsg::Probed(path.clone(), r)))
}

fn neighbours(app: &Cinder, path: &PathBuf, by: i32) -> Option<PathBuf> {
    let items: Vec<&LibraryItem> = app.visible_items();
    let i = items.iter().position(|it| &it.path == path)? as i32 + by;
    items.get(usize::try_from(i).ok()?).map(|it| it.path.clone())
}

/// The limit chosen for chat copies, in bytes.
fn limit_bytes(app: &Cinder) -> u64 {
    app.config.storage.share_limit_mb.max(1) as u64 * 1024 * 1024
}

pub fn update(app: &mut Cinder, m: ViewMsg) -> Task<Message> {
    match m {
        ViewMsg::OpenWith(path, pane) => {
            app.select_item(Some(path.clone()));
            let t = open(app, path);
            if let Some(v) = app.viewer.as_mut() {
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
            let was_full = app.viewer.as_ref().is_some_and(|v| v.fullscreen);
            if let Some(v) = app.viewer.as_mut() {
                v.stop();
                if let Some(Share::Working { cancel, .. }) = &v.share {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            app.viewer = None;
            if was_full && let Some(id) = app.window {
                return iced::window::set_mode(id, iced::window::Mode::Windowed);
            }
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
                        let id = v.tl.add_clip(path, info.duration, info.width, info.height, info.fps, info.audio_tracks);
                        v.tl.set_audio_names(id, info.audio_titles.clone());
                    }
                    v.info = Some(info);
                    v.show(0.0);
                    match v.then.take() {
                        Some(Pane::Trim) => return update(app, ViewMsg::TrimOpen),
                        Some(Pane::Share) => return update(app, ViewMsg::ShareOpen),
                        Some(Pane::Play) => v.play(0.0),
                        None => {}
                    }
                }
                Err(e) => app.toast(ToastKind::Error, "Could not read this file", &e, None),
            }
        }
        ViewMsg::Ready(h) => {
            if let Some(v) = app.viewer.as_mut() {
                v.previewer = Some(h);
                let at = v.playhead;
                v.show(at);
            }
        }
        ViewMsg::Out(o) => {
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            match o {
                // Playback frames come through the queue (see `tick`).
                player::Output::Frame { token, frame } => {
                    if token == v.token && v.playing.is_none() {
                        v.frame = Some(frame);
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
        ViewMsg::Details(on) => {
            if let Some(v) = app.viewer.as_mut() {
                v.details = on;
            }
        }
        ViewMsg::TrimOpen => {
            if let Some(v) = app.viewer.as_mut().filter(|v| v.is_video()) {
                v.stop();
                v.share = None;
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
            let Some(t) = v.trim.as_mut().filter(|t| !t.busy) else { return Task::none() };
            t.busy = true;
            let (a, b) = (t.a, t.b);
            v.stop();
            let src = v.path.clone();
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
                        std::fs::rename(&out, &src).map_err(|e| e.to_string())?;
                        if let Some(k) = cinder_core::overlay::KeyTrack::load(&out) {
                            let _ = k.save(&src);
                            let _ = std::fs::remove_file(cinder_core::overlay::sidecar(&out));
                        }
                        return Ok(src);
                    }
                    Ok(out)
                }),
                move |r| msg(ViewMsg::TrimDone(replace, r)),
            );
        }
        ViewMsg::TrimDone(replace, res) => {
            let src = app.viewer.as_ref().map(|v| v.path.clone());
            if let Some(t) = app.viewer.as_mut().and_then(|v| v.trim.as_mut()) {
                t.busy = false;
            }
            match res {
                Ok(out) => {
                    app.toast(ToastKind::Clip, if replace { "Trimmed" } else { "Saved the trimmed clip" }, &library::file_name(&out), Some(out.clone()));
                    let config = app.config.clone();
                    let (from, to) = (src.unwrap_or_else(|| out.clone()), out.clone());
                    let carry = app.library_op_pub(move |db| library::carry_over(db, &config, &from, &to));
                    // Show what was kept.
                    app.thumbs.remove(&out);
                    app.select_item(Some(out.clone()));
                    let reopen = open(app, out);
                    return Task::batch([carry, reopen]);
                }
                Err(e) => app.toast(ToastKind::Error, "Could not trim", &e, None),
            }
        }
        ViewMsg::ShareOpen => {
            let limit = limit_bytes(app);
            let mb = app.config.storage.share_limit_mb;
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            let Some(info) = v.info.clone() else { return Task::none() };
            v.stop();
            v.trim = None;
            if share::fits_already(&v.path, &info, limit) {
                let bytes = std::fs::metadata(&v.path).map(|m| m.len()).unwrap_or(0);
                v.share = Some(Share::Ready { path: v.path.clone(), bytes });
            } else {
                v.share = Some(Share::Ask { fit: share::plan(info.duration, info.height, info.fps, limit), limit_mb: mb });
            }
            app.kick(crate::app::Anim::ViewerPane, 220);
        }
        ViewMsg::ShareMake(replace) => {
            let limit = limit_bytes(app);
            let Some(v) = app.viewer.as_mut() else { return Task::none() };
            let Some(info) = v.info.clone() else { return Task::none() };
            let cancel = Arc::new(AtomicBool::new(false));
            v.share = Some(Share::Working { progress: 0.0, cancel: cancel.clone() });
            let src = v.path.clone();
            let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
            std::thread::Builder::new()
                .name("cinder-share".into())
                .spawn(move || {
                    let out = library::sibling_path(&src, Some("share"), "mp4");
                    let mut last = -1.0;
                    let res = share::make(&src, &out, &info, limit, &cancel, |p| {
                        if p - last >= 0.01 || p >= 1.0 {
                            last = p;
                            let _ = tx.try_send(msg(ViewMsg::ShareProgress(p)));
                        }
                    });
                    let res = res.and_then(|bytes| {
                        if replace {
                            // The original goes to Cinder's trash, so it can
                            // still be put back.
                            library::move_to_trash(&src).map_err(|e| e.to_string())?;
                        }
                        Ok((out, bytes))
                    });
                    let _ = tx.blocking_send(msg(ViewMsg::ShareDone(replace, res)));
                })
                .expect("spawn share thread");
            return Task::run(iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) }), |m| m);
        }
        ViewMsg::ShareProgress(p) => {
            if let Some(Share::Working { progress, .. }) = app.viewer.as_mut().and_then(|v| v.share.as_mut()) {
                *progress = p;
            }
        }
        ViewMsg::ShareCancel => {
            if let Some(v) = app.viewer.as_mut() {
                if let Some(Share::Working { cancel, .. }) = &v.share {
                    cancel.store(true, Ordering::Relaxed);
                }
                v.share = None;
            }
        }
        ViewMsg::ShareDone(replace, res) => match res {
            Ok((out, bytes)) => {
                let from = app.viewer.as_ref().map(|v| v.path.clone()).unwrap_or_else(|| out.clone());
                let config = app.config.clone();
                let o2 = out.clone();
                let carry = app.library_op_pub(move |db| library::carry_over(db, &config, &from, &o2));
                if let Some(v) = app.viewer.as_mut() {
                    if replace {
                        v.path = out.clone();
                    }
                    v.share = Some(Share::Ready { path: out.clone(), bytes });
                }
                if replace {
                    app.select_item(Some(out.clone()));
                }
                return carry;
            }
            Err(e) => {
                if let Some(v) = app.viewer.as_mut() {
                    v.share = None;
                }
                if e != "Cancelled" {
                    app.toast(ToastKind::Error, "Could not make the copy", &e, None);
                }
            }
        },
        ViewMsg::ShareCopy => {
            if let Some(Share::Ready { path, .. }) = app.viewer.as_ref().and_then(|v| v.share.clone()) {
                if cinder_engine::screenshot::copy_file_to_clipboard(&path) {
                    app.toast(ToastKind::Info, "Copied", "Paste it into Discord with Ctrl V", None);
                } else {
                    app.toast(ToastKind::Error, "Could not copy the file", "Drag it from its folder instead", None);
                }
            }
        }
        ViewMsg::ShareClose => {
            if let Some(v) = app.viewer.as_mut() {
                v.share = None;
            }
        }
    }
    Task::none()
}

/// Whether the open capture is a video (screenshots show as a picture).
pub fn kind_of(app: &Cinder) -> Option<MediaKind> {
    let v = app.viewer.as_ref()?;
    app.library.iter().find(|i| i.path == v.path).map(|i| i.kind)
}
