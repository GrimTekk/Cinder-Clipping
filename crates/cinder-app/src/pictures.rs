//! The pictures on Home and in the Library: a small still for every
//! capture, a sharp one for those on screen, and the clip itself playing
//! while the pointer is on it.
//!
//! - **Sharp stills on demand.** A card asks for its own when it comes near
//!   the screen, and only the last [`SHARP_KEPT`] are kept, so a library of
//!   thousands costs no more than a few dozen pictures.
//! - **Hover plays, silently and at normal speed.** One decoder serves every
//!   card. The video draws itself frame by frame without the app rebuilding
//!   its page, and the decoder is closed soon after the pointer is gone.

use crate::app::{Cinder, Message};
use crate::style::Skin;
use crate::video::{self, Look, Surface};
use cinder_core::cleanup::MediaKind;
use cinder_core::timeline::Timeline;
use cinder_engine::media::frame::VideoFrame;
use cinder_engine::media::player::{self, Previewer, Request, Segment};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{mouse, overlay, renderer, Clipboard, Shell, Widget};
use iced::widget::image::Handle;
use iced::widget::{canvas, shader, stack};
use iced::{window, Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Task, Theme, Vector};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---- sharp stills -----------------------------------------------------------------

/// How many sharp stills stay in memory (about 1.3 MB each).
const SHARP_KEPT: usize = 48;

/// At most this many are read or made at once, apart from the queue of
/// small stills, which can be long.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

/// How long a picture takes to come in over the one before it.
const FADE: Duration = Duration::from_millis(200);

pub struct Sharp {
    pub handle: Handle,
    height: u32,
    at: Instant,
}

impl Sharp {
    pub fn opacity(&self, now: Instant, motion: f32) -> f32 {
        if motion <= 0.0 { 1.0 } else { ease(now.saturating_duration_since(self.at), FADE) }
    }
}

#[derive(Default)]
pub struct Stills {
    kept: HashMap<PathBuf, Sharp>,
    /// Least recently wanted first.
    order: VecDeque<PathBuf>,
    pending: HashSet<(PathBuf, u32)>,
}

impl Stills {
    pub fn get(&self, path: &Path) -> Option<&Sharp> {
        self.kept.get(path)
    }

    pub fn forget(&mut self, path: &Path) {
        self.kept.remove(path);
        self.order.retain(|p| p != path);
    }

    /// Whether one is still coming in.
    pub fn is_animating(&self, now: Instant) -> bool {
        self.kept.values().any(|s| now.saturating_duration_since(s.at) < FADE)
    }

    fn touch(&mut self, path: &Path) {
        self.order.retain(|p| p != path);
        self.order.push_back(path.to_path_buf());
    }

    /// Whether a still of `height` has to be made for `path`.
    fn want(&mut self, path: &Path, height: u32) -> bool {
        if self.kept.get(path).is_some_and(|s| s.height >= height) {
            self.touch(path);
            return false;
        }
        self.pending.insert((path.to_path_buf(), height))
    }

    fn ready(&mut self, path: PathBuf, height: u32, handle: Option<Handle>) {
        self.pending.remove(&(path.clone(), height));
        let Some(handle) = handle else { return };
        // A larger one may have come first.
        if self.kept.get(&path).is_some_and(|s| s.height >= height) {
            return;
        }
        self.touch(&path);
        self.kept.insert(path, Sharp { handle, height, at: Instant::now() });
        while self.order.len() > SHARP_KEPT {
            if let Some(old) = self.order.pop_front() {
                self.kept.remove(&old);
            }
        }
    }
}

/// The sharp still a picture `height` tall needs on a screen of `scale`, if
/// the small one isn't enough for it.
pub fn sharp_height(height: f32, scale: f32) -> Option<u32> {
    let [card, large] = crate::library::SHARP_H;
    (height >= 130.0).then_some(if height * scale <= card as f32 { card } else { large })
}

// ---- playing under the pointer ------------------------------------------------------

/// The pointer rests this long on a picture before it plays, so crossing
/// the page starts nothing.
const REST: Duration = Duration::from_millis(160);

/// The decoder is closed this long after the last picture played.
const IDLE: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(8) };

const PLAY_FPS: f64 = 60.0;

struct Decoder {
    height: u32,
    player: Previewer,
    /// The playback that has reached its end.
    ended: Arc<AtomicU64>,
}

impl Decoder {
    fn open(height: u32) -> Self {
        let ended = Arc::new(AtomicU64::new(0));
        let flag = ended.clone();
        let player = Previewer::spawn(height, PLAY_FPS, move |o| {
            match o {
                player::Output::Ended { token } => flag.store(token, Ordering::Relaxed),
                player::Output::Error { message, .. } => tracing::debug!("hover preview: {message}"),
                _ => {}
            }
            true
        });
        Self { height, player, ended }
    }
}

/// One clip playing on its card. The card's widgets share it, and take its
/// frames as they are drawn.
pub struct Playback {
    id: u64,
    path: PathBuf,
    decoder: Arc<Decoder>,
    segments: Arc<Vec<Segment>>,
    /// Where it starts, and starts again.
    from: f64,
    length: f64,
    now: Mutex<Showing>,
}

struct Showing {
    frame: Option<Arc<VideoFrame>>,
    /// Coming in or leaving: from, to, since. Comes in with its first frame.
    fade: (f32, f32, Instant),
    leaving: bool,
}

impl Showing {
    fn alpha(&self, at: Instant) -> f32 {
        let (from, to, since) = self.fade;
        from + (to - from) * ease(at.saturating_duration_since(since), FADE)
    }

    fn head_for(&mut self, to: f32, at: Instant) {
        if self.fade.1 != to {
            self.fade = (self.alpha(at), to, at);
        }
    }
}

impl Playback {
    fn play(&self) {
        self.decoder.player.send(Request::Play { segments: self.segments.clone(), from: self.from, token: self.id, audio: None });
    }

    fn leave(&self, at: Instant) {
        let mut s = self.now.lock().expect("hover preview");
        s.leaving = true;
        s.head_for(0.0, at);
    }

    fn come_back(&self, at: Instant) {
        let mut s = self.now.lock().expect("hover preview");
        s.leaving = false;
        if s.frame.is_some() {
            s.head_for(1.0, at);
        }
    }

    fn gone(&self, at: Instant) -> bool {
        let s = self.now.lock().expect("hover preview");
        s.leaving && (s.frame.is_none() || s.alpha(at) <= 0.0)
    }

    /// Take the frame due on screen; at the end, start again.
    fn tick(&self, at: Instant) {
        if self.decoder.ended.compare_exchange(self.id, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.play();
        }
        if let Some((_, frame)) = self.decoder.player.queue().take(self.id, player::present_by(at)) {
            let mut s = self.now.lock().expect("hover preview");
            s.frame = Some(frame);
            if !s.leaving {
                s.head_for(1.0, at);
            }
        }
    }

    /// Where the frame on screen is from, and how solid it is.
    #[cfg(test)]
    pub fn showing(&self) -> Option<(f64, f32)> {
        let s = self.now.lock().unwrap();
        s.frame.as_ref().map(|f| (f.at, s.alpha(Instant::now())))
    }

    /// The video, and how far it is along the bottom.
    pub fn view<'a>(self: &Arc<Self>, skin: Skin, radius: f32) -> Element<'a, Message> {
        stack![
            shader::Shader::new(Moving { play: self.clone(), radius }).width(Length::Fill).height(Length::Fill),
            canvas::Canvas::new(Along { play: self.clone(), accent: skin.accent, inset: radius.max(6.0) }).width(Length::Fill).height(Length::Fill),
        ]
        .into()
    }
}

struct Moving {
    play: Arc<Playback>,
    radius: f32,
}

impl shader::Program<Message> for Moving {
    type State = ();
    type Primitive = video::Primitive;

    fn update(&self, _: &mut (), event: &Event, _: Rectangle, _: mouse::Cursor) -> Option<shader::Action<Message>> {
        let Event::Window(window::Event::RedrawRequested(at)) = event else { return None };
        self.play.tick(*at);
        Some(shader::Action::request_redraw())
    }

    fn draw(&self, _: &(), _: mouse::Cursor, _: Rectangle) -> video::Primitive {
        let s = self.play.now.lock().expect("hover preview");
        let look = Look { radius: self.radius, alpha: s.alpha(Instant::now()), cover: true, ..Look::default() };
        video::Primitive::new(Surface::Hover(self.play.id), s.frame.clone(), look)
    }
}

/// The thin line that says how far along it is.
struct Along {
    play: Arc<Playback>,
    accent: Color,
    inset: f32,
}

impl canvas::Program<Message> for Along {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let (at, alpha) = {
            let s = self.play.now.lock().expect("hover preview");
            (s.frame.as_ref().map(|f| f.at), s.alpha(Instant::now()))
        };
        let Some(at) = at else { return Vec::new() };
        let mut f = canvas::Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width - 2.0 * self.inset, 2.5);
        let y = bounds.height - h - 3.0;
        let done = (w * (at / self.play.length.max(0.1)) as f32).clamp(h, w.max(h));
        for (len, color) in [(w, Color { a: 0.35 * alpha, ..Color::WHITE }), (done, Color { a: alpha, ..self.accent })] {
            f.fill(&canvas::Path::rounded_rectangle(Point::new(self.inset, y), Size::new(len, h), (h / 2.0).into()), color);
        }
        vec![f.into_geometry()]
    }
}

#[derive(Default)]
pub struct Hover {
    /// The picture under the pointer, and the visit it is there on.
    over: Option<(PathBuf, u64)>,
    playing: Vec<Arc<Playback>>,
    decoder: Option<Arc<Decoder>>,
    /// Close the decoder as soon as nothing plays, not a while later.
    closing: bool,
    visits: u64,
}

impl Hover {
    /// What plays on the picture of `path`.
    pub fn on(&self, path: &Path) -> Option<&Arc<Playback>> {
        self.playing.iter().rev().find(|p| p.path == path)
    }

    /// Fade out whatever plays: something else has the window now.
    pub fn leave(&mut self) {
        (self.over, self.closing) = (None, true);
        let at = Instant::now();
        self.playing.iter().for_each(|p| p.leave(at));
    }

    pub fn is_animating(&self) -> bool {
        self.closing || self.playing.iter().any(|p| p.now.lock().expect("hover preview").leaving)
    }

    pub fn sweep(&mut self, at: Instant) {
        let before = self.playing.len();
        self.playing.retain(|p| !p.gone(at));
        if self.playing.is_empty()
            && before > 0
            && let Some(d) = &self.decoder
        {
            d.player.send(Request::Stop);
        }
        if self.closing && self.playing.is_empty() {
            (self.decoder, self.closing) = (None, false);
        }
    }

    fn start(&mut self, path: PathBuf, segments: Vec<Segment>, from: f64, length: f64, height: u32) {
        let at = Instant::now();
        self.closing = false;
        self.playing.iter().for_each(|p| p.leave(at));
        let decoder = match &self.decoder {
            Some(d) if d.height == height => d.clone(),
            _ => self.decoder.insert(Arc::new(Decoder::open(height))).clone(),
        };
        let play = Playback {
            id: self.visits,
            path,
            decoder,
            segments: Arc::new(segments),
            from,
            length,
            now: Mutex::new(Showing { frame: None, fade: (0.0, 0.0, at), leaving: false }),
        };
        play.play();
        self.playing.push(Arc::new(play));
    }
}

#[derive(Debug, Clone)]
pub enum PicMsg {
    /// A picture came near the screen, and wants a still this tall.
    Want(PathBuf, u32),
    Ready(PathBuf, u32, Option<Handle>),
    Enter(PathBuf),
    Exit(PathBuf),
    /// The pointer has rested on it.
    Rested(u64),
    /// Nothing has played for a while.
    Idle(u64),
    /// The window isn't the one in use any more.
    Away,
}

fn msg(m: PicMsg) -> Message {
    Message::Pic(m)
}

fn later(after: Duration, m: PicMsg) -> Task<Message> {
    Task::perform(async move { tokio::time::sleep(after).await }, move |()| msg(m.clone()))
}

pub fn update(app: &mut Cinder, m: PicMsg) -> Task<Message> {
    match m {
        PicMsg::Want(path, height) => {
            let Some(item) = app.library.iter().find(|i| i.path == path) else { return Task::none() };
            if !app.stills.want(&path, height) {
                return Task::none();
            }
            let item = item.clone();
            return Task::perform(
                async move {
                    let _permit = SLOTS.acquire().await;
                    tokio::task::spawn_blocking(move || crate::library::still(&item, height)).await.ok().flatten()
                },
                move |t| msg(PicMsg::Ready(path.clone(), height, t.map(|(w, h, rgba)| Handle::from_rgba(w, h, rgba)))),
            );
        }
        PicMsg::Ready(path, height, handle) => app.stills.ready(path, height, handle),
        PicMsg::Enter(path) => {
            app.hover.visits += 1;
            let visit = app.hover.visits;
            app.hover.over = Some((path.clone(), visit));
            // Back before it had gone: it simply goes on.
            if let Some(p) = app.hover.playing.last().filter(|p| p.path == path) {
                p.come_back(Instant::now());
                return Task::none();
            }
            return later(REST, PicMsg::Rested(visit));
        }
        PicMsg::Rested(visit) => {
            let Some((path, _)) = app.hover.over.clone().filter(|(_, v)| *v == visit) else { return Task::none() };
            if app.viewer.is_some() || app.lib_drag.is_some() {
                return Task::none();
            }
            let Some(item) = app.library.iter().find(|i| i.path == path && i.is_video()) else { return Task::none() };
            let Some(length) = item.duration.filter(|d| *d > 0.2) else { return Task::none() };
            let mut tl = Timeline::default();
            tl.add_clip(path.clone(), length, item.width, item.height, 60.0, 0);
            // A recording can start with minutes of menus: from its still on.
            let from = if item.kind == MediaKind::Session { length / 4.0 } else { 0.0 };
            let height = if app.scale > 1.25 { 720 } else { 540 };
            app.hover.start(path, player::segments(&tl), from, length, height);
        }
        PicMsg::Exit(path) => {
            // (The next picture may have been entered first.)
            if app.hover.over.as_ref().is_some_and(|(p, _)| *p == path) {
                app.hover.over = None;
            }
            if let Some(p) = app.hover.on(&path) {
                p.leave(Instant::now());
            }
            return later(IDLE, PicMsg::Idle(app.hover.visits));
        }
        PicMsg::Idle(visit) => {
            if app.hover.visits == visit && app.hover.over.is_none() && app.hover.playing.is_empty() {
                app.hover.decoder = None;
            }
        }
        PicMsg::Away => app.hover.leave(),
    }
    Task::none()
}

fn ease(since: Duration, over: Duration) -> f32 {
    let x = (since.as_secs_f32() / over.as_secs_f32()).clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

// ---- a frame of the picture's own shape ----------------------------------------------

/// How wide a picture is for its height.
pub fn aspect_of(h: &Handle) -> Option<f32> {
    match h {
        Handle::Rgba { width, height, .. } if *height > 0 => Some(*width as f32 / *height as f32),
        _ => None,
    }
}

/// The largest size of `aspect` in `room`. One that nearly fills it does:
/// a sliver on either side would look like a mistake.
fn fitted(room: Size, aspect: f32) -> Size {
    let own = room.width / room.height.max(1.0);
    if !aspect.is_finite() || aspect <= 0.0 || (aspect / own - 1.0).abs() < 0.03 {
        room
    } else if aspect > own {
        Size::new(room.width, room.width / aspect)
    } else {
        Size::new(room.height * aspect, room.height)
    }
}

/// `content` in the shape of its picture, in the middle of the room there
/// is: no bars, and its rounded corners are the picture's own.
pub struct Framed<'a> {
    content: Element<'a, Message>,
    aspect: f32,
}

pub fn framed<'a>(content: impl Into<Element<'a, Message>>, aspect: f32) -> Framed<'a> {
    Framed { content: content.into(), aspect }
}

impl Widget<Message, Theme, Renderer> for Framed<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let room = limits.max();
        let size = fitted(room, self.aspect);
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(size, size));
        let at = Point::new(((room.width - size.width) / 2.0).round(), ((room.height - size.height) / 2.0).round());
        layout::Node::with_children(room, vec![child.move_to(at)])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout.children().next().unwrap(), cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

impl<'a> From<Framed<'a>> for Element<'a, Message> {
    fn from(w: Framed<'a>) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_take_the_pictures_shape() {
        let room = Size::new(1600.0, 900.0);
        assert_eq!(fitted(room, 16.0 / 9.0), room);
        assert_eq!(fitted(room, 1366.0 / 768.0), room, "as good as 16:9");
        assert_eq!(fitted(room, 2.0), Size::new(1600.0, 800.0));
        assert_eq!(fitted(room, 0.5), Size::new(450.0, 900.0));
        assert_eq!(fitted(room, f32::NAN), room);
    }

    #[test]
    fn keeps_only_the_latest_sharp_stills() {
        let mut s = Stills::default();
        let pic = || Some(Handle::from_rgba(1, 1, vec![0; 4]));
        let name = |i: usize| PathBuf::from(format!("/{i}"));
        assert!(s.want(&name(0), 432));
        assert!(!s.want(&name(0), 432), "asked for already");
        for i in 0..SHARP_KEPT {
            s.ready(name(i), 432, pic());
        }
        // Wanted again, so the next one out is the one after it.
        assert!(!s.want(&name(0), 432));
        s.ready(name(99), 432, pic());
        assert!(s.get(&name(0)).is_some() && s.get(&name(1)).is_none() && s.kept.len() == SHARP_KEPT);
        // A larger one replaces it; a smaller one that comes late doesn't.
        assert!(s.want(&name(0), 720));
        s.ready(name(0), 720, pic());
        s.ready(name(0), 432, pic());
        assert_eq!(s.get(&name(0)).unwrap().height, 720);
        // One that can't be made is asked for again another time.
        assert!(s.want(&name(200), 432));
        s.ready(name(200), 432, None);
        assert!(s.want(&name(200), 432));
    }

    #[test]
    fn small_pictures_need_no_sharp_still() {
        assert_eq!(sharp_height(112.0, 1.0), None);
        assert_eq!(sharp_height(191.0, 1.0), Some(432));
        assert_eq!(sharp_height(191.0, 2.0), Some(432));
        assert_eq!(sharp_height(440.0, 1.0), Some(720));
    }
}
