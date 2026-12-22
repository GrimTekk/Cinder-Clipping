//! How things in Cinder come and go: popups and menus that stay on screen
//! while they leave, panels that fade, sections that unfold, bars that
//! glide. Everything that opens or closes goes through here, so it all
//! moves alike and follows the motion setting.

use crate::style::Skin;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad, Renderer as _};
use iced::advanced::widget::{tree, Operation, Tree};
use iced::advanced::{mouse, overlay, Clipboard, Shell, Widget};
use iced::time::Instant;
use iced::widget::container;
use iced::{window, Background, Border, Color, Element, Event, Length, Rectangle, Shadow, Size, Theme, Vector};
use std::time::Duration;

type Renderer = iced::Renderer;

/// A number easing from where it is to where it should be.
#[derive(Debug, Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    over: Duration,
}

impl Tween {
    fn still(at: f32) -> Self {
        Self { from: at, to: at, start: Instant::now(), over: Duration::ZERO }
    }

    /// Head for `to` from wherever it is now, so turning back half way
    /// never jumps.
    fn go(&mut self, to: f32, over: Duration, now: Instant) {
        *self = Self { from: self.at(now), to, start: now, over };
    }

    fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.over
    }

    /// Eased out: quick to start, soft to land.
    fn at(&self, now: Instant) -> f32 {
        if self.done(now) {
            return self.to;
        }
        let x = now.saturating_duration_since(self.start).as_secs_f32() / self.over.as_secs_f32();
        self.from + (self.to - self.from) * (1.0 - (1.0 - x).powi(3))
    }
}

/// A popup, menu or dialog that may be open. To the app it is an
/// `Option`: closed is `None` at once. What it showed is kept a moment
/// longer, only to be drawn while it fades away.
pub struct Layer<T> {
    open: Option<T>,
    leaving: Option<T>,
    shown: Tween,
    /// Milliseconds to come in and to leave.
    ms: (u64, u64),
}

/// What a [`Layer`] has on screen.
pub struct Shown<'a, T> {
    pub it: &'a T,
    /// 0.0 (not there) to 1.0 (all there).
    pub t: f32,
    /// On its way out: drawn, but no longer there to click.
    pub leaving: bool,
}

impl<T> Layer<T> {
    /// Leaving is quicker than arriving: it is in the way by then.
    pub fn new(enter_ms: u64, leave_ms: u64) -> Self {
        Self { open: None, leaving: None, shown: Tween::still(0.0), ms: (enter_ms, leave_ms) }
    }

    /// A dialog in the middle of the window.
    pub fn dialog() -> Self {
        Self::new(220, 160)
    }

    /// A menu or list at the pointer.
    pub fn menu() -> Self {
        Self::new(150, 110)
    }

    /// Open it, or show `it` instead of what it shows now.
    pub fn open(&mut self, it: T, skin: Skin) {
        if self.open.is_none() {
            self.shown = Tween::still(0.0);
            self.shown.go(1.0, skin.ms(self.ms.0), Instant::now());
        }
        self.open = Some(it);
        self.leaving = None;
    }

    pub fn open_now(&mut self, it: T) {
        self.open = Some(it);
        self.leaving = None;
        self.shown = Tween::still(1.0);
    }

    pub fn close(&mut self, skin: Skin) {
        if let Some(was) = self.open.take() {
            self.leave(was, skin);
        }
    }

    pub fn close_now(&mut self) {
        self.open = None;
        self.leaving = None;
        self.shown = Tween::still(0.0);
    }

    /// Close it and have what it held.
    pub fn take(&mut self, skin: Skin) -> Option<T>
    where
        T: Clone,
    {
        let was = self.open.take()?;
        self.leave(was.clone(), skin);
        Some(was)
    }

    fn leave(&mut self, was: T, skin: Skin) {
        let over = skin.ms(self.ms.1);
        self.shown.go(0.0, over, Instant::now());
        self.leaving = (!over.is_zero()).then_some(was);
    }

    pub fn as_ref(&self) -> Option<&T> {
        self.open.as_ref()
    }

    pub fn as_mut(&mut self) -> Option<&mut T> {
        self.open.as_mut()
    }

    pub fn is_some(&self) -> bool {
        self.open.is_some()
    }

    pub fn is_none(&self) -> bool {
        self.open.is_none()
    }

    pub fn shown(&self, now: Instant) -> Option<Shown<'_, T>> {
        let t = self.shown.at(now);
        match (&self.open, &self.leaving) {
            (Some(it), _) => Some(Shown { it, t, leaving: false }),
            (None, Some(it)) if t > 0.0 => Some(Shown { it, t, leaving: true }),
            _ => None,
        }
    }

    pub fn is_animating(&self, now: Instant) -> bool {
        !self.shown.done(now) || self.leaving.is_some()
    }

    /// Let go of what has left.
    pub fn sweep(&mut self, now: Instant) {
        if self.shown.done(now) {
            self.leaving = None;
        }
    }
}

// ---- appearing in place -----------------------------------------------------------

/// Wraps something that appears, or leaves. Its layout and its place in the
/// widget tree are the same at every `t`, so nothing jumps and what is
/// being typed or scrolled in it stays as it is.
pub struct Reveal<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    t: f32,
    /// Pixels it rises into place.
    lift: f32,
    /// The colour behind it, which its contents come out of.
    veil: Color,
    /// The panel it is on, if it brings its own: that fades too.
    panel: Option<container::Style>,
    inert: bool,
}

/// `content` coming out of the surface it is on, `veil`.
pub fn reveal<'a, Message>(content: impl Into<Element<'a, Message, Theme, Renderer>>, t: f32, lift: f32, veil: Color) -> Reveal<'a, Message> {
    Reveal { content: content.into(), t: t.clamp(0.0, 1.0), lift, veil, panel: None, inert: false }
}

/// A floating panel, really see-through on its way in and out: first the
/// panel, then what is on it.
pub fn panel<'a, Message>(content: impl Into<Element<'a, Message, Theme, Renderer>>, t: f32, lift: f32, skin: Skin) -> Reveal<'a, Message> {
    Reveal { panel: Some(skin.popover()(&Theme::Dark)), ..reveal(content, t, lift, skin.popover_bg()) }
}

/// Something that covers the whole window, fading over what is behind it.
pub fn screen<'a, Message>(content: impl Into<Element<'a, Message, Theme, Renderer>>, t: f32, lift: f32, bg: Color) -> Reveal<'a, Message> {
    Reveal { panel: Some(container::Style { background: Some(bg.into()), ..container::Style::default() }), ..reveal(content, t, lift, bg) }
}

/// `content`, unless `on`: then it is only a picture of itself, that no
/// click, key or focus reaches.
pub fn inert<'a, Message>(content: impl Into<Element<'a, Message, Theme, Renderer>>, on: bool) -> Reveal<'a, Message> {
    Reveal { inert: on, ..reveal(content, 1.0, 0.0, Color::TRANSPARENT) }
}

/// How much of the panel, and of what is on it, shows at `t`.
fn phases(t: f32) -> (f32, f32) {
    ((t / 0.45).min(1.0), ((t - 0.45) / 0.55).max(0.0))
}

impl<'a, Message> Widget<Message, Theme, Renderer> for Reveal<'a, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        if !self.inert {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        if !self.inert {
            self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if self.inert { mouse::Interaction::None } else { self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer) }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let bounds = layout.bounds();
        let (panel, content) = if self.panel.is_some() { phases(self.t) } else { (1.0, self.t) };
        let style = renderer::Style { text_color: self.panel.and_then(|p| p.text_color).unwrap_or(style.text_color) };
        let radius = self.panel.map(|p| p.border.radius).unwrap_or_default();
        let paint = |renderer: &mut Renderer| {
            if let Some(p) = self.panel {
                let faint = |c: Color| Color { a: c.a * panel, ..c };
                renderer.fill_quad(
                    Quad {
                        bounds,
                        border: Border { color: faint(p.border.color), ..p.border },
                        shadow: Shadow { color: faint(p.shadow.color), ..p.shadow },
                        snap: true,
                    },
                    p.background.map_or(Background::Color(Color::TRANSPARENT), |b| b.scale_alpha(panel)),
                );
            }
            let child = |renderer: &mut Renderer| self.content.as_widget().draw(&tree.children[0], renderer, theme, &style, layout, cursor, viewport);
            if content >= 1.0 {
                child(renderer);
            } else if content > 0.0
                && let Some(seen) = bounds.intersection(viewport)
            {
                renderer.with_layer(seen, child);
                // A layer of its own: over the text and pictures too.
                renderer.with_layer(seen, |renderer| {
                    // (Inside the panel's border, which is there already.)
                    let inset = self.panel.map_or(0.0, |p| p.border.width);
                    renderer.fill_quad(
                        Quad { bounds: bounds.shrink(inset), border: Border { radius, ..Border::default() }, ..Quad::default() },
                        Color { a: self.veil.a * (1.0 - content), ..self.veil },
                    );
                });
            }
        };
        let rise = (1.0 - self.t) * self.lift;
        if rise > 0.0 { renderer.with_translation(Vector::new(0.0, rise), paint) } else { paint(renderer) }
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.inert { None } else { self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation) }
    }
}

impl<'a, Message: 'a> From<Reveal<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: Reveal<'a, Message>) -> Self {
        Element::new(w)
    }
}

// ---- unfolding --------------------------------------------------------------------

/// A section that unfolds to exactly as tall as what is in it, so short and
/// long ones move alike and nothing jumps at the end.
pub struct Fold<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    t: f32,
}

/// `content`, from nothing (`t` 0) to all of it (1).
pub fn fold<'a, Message>(content: impl Into<Element<'a, Message, Theme, Renderer>>, t: f32) -> Fold<'a, Message> {
    Fold { content: content.into(), t: t.clamp(0.0, 1.0) }
}

impl<Message> Fold<'_, Message> {
    fn shut(&self) -> bool {
        self.t < 0.001
    }
}

impl<'a, Message> Widget<Message, Theme, Renderer> for Fold<'a, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let width = limits.max().width;
        if self.shut() {
            return layout::Node::with_children(Size::new(width, 0.0), vec![layout::Node::new(Size::ZERO)]);
        }
        let all = layout::Limits::new(Size::ZERO, Size::new(width, f32::INFINITY));
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &all);
        let height = child.size().height * self.t;
        layout::Node::with_children(Size::new(width, height), vec![child])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        if !self.shut() {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        if self.shut() {
            return;
        }
        let cursor = if self.t < 1.0 && !cursor.is_over(layout.bounds()) { mouse::Cursor::Unavailable } else { cursor };
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if self.shut() || !cursor.is_over(layout.bounds()) {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        if self.shut() {
            return;
        }
        let child = layout.children().next().unwrap();
        let draw = |renderer: &mut Renderer| self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child, cursor, viewport);
        if self.t >= 1.0 {
            draw(renderer);
        } else if let Some(clip) = layout.bounds().intersection(viewport) {
            renderer.with_layer(clip, draw);
        }
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        if self.shut() {
            return None;
        }
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Fold<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: Fold<'a, Message>) -> Self {
        Element::new(w)
    }
}

// ---- found ------------------------------------------------------------------------

/// Lights up around what a search led to. It takes no room of its own, and
/// is there unlit all along, so lighting up disturbs nothing.
pub struct Spot<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    glow: Option<f32>,
    /// How far the light reaches past the content.
    reach: f32,
    skin: Skin,
}

/// `content`, known by `label` in [`Skin::spot`].
pub fn spot<'a, Message>(skin: Skin, label: &str, reach: f32, content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Spot<'a, Message> {
    let (key, glow) = skin.spot;
    let glow = (glow > 0.0 && key == crate::style::spot_key(label)).then_some(glow);
    Spot { content: content.into(), glow, reach, skin }
}

impl<'a, Message> Widget<Message, Theme, Renderer> for Spot<'a, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        if self.glow.is_some() {
            operation.container(Some(&iced::advanced::widget::Id::new(crate::find::SPOT)), layout.bounds());
        }
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        if let Some(glow) = self.glow {
            let accent = self.skin.accent;
            renderer.fill_quad(
                Quad {
                    bounds: layout.bounds().expand(self.reach),
                    border: Border { color: Color { a: 0.75 * glow, ..accent }, width: 1.5, radius: self.skin.radius.into() },
                    shadow: self.skin.fx(Shadow { color: Color { a: 0.35 * glow, ..accent }, offset: Vector::ZERO, blur_radius: 14.0 }),
                    snap: true,
                },
                Color { a: 0.1 * glow, ..accent },
            );
        }
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Spot<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: Spot<'a, Message>) -> Self {
        Element::new(w)
    }
}

// ---- one panel turning into another -------------------------------------------------

/// A centred panel that glides from one content's size to another's, the
/// first fading out of it and the second in.
pub struct Morph<'a, Message> {
    /// The two contents.
    of: [Element<'a, Message, Theme, Renderer>; 2],
    /// How far the second has taken over, and how far the whole is in.
    over: f32,
    t: f32,
    /// The one that is there to be used.
    active: usize,
    lift: f32,
    look: container::Style,
    veil: Color,
}

pub fn morph<'a, Message>(from: Element<'a, Message, Theme, Renderer>, to: Element<'a, Message, Theme, Renderer>, over: f32, second: bool, t: f32, skin: Skin) -> Morph<'a, Message> {
    Morph { of: [from, to], over: over.clamp(0.0, 1.0), t: t.clamp(0.0, 1.0), active: usize::from(second), lift: 14.0, look: skin.popover()(&Theme::Dark), veil: skin.popover_bg() }
}

fn between(a: Rectangle, b: Rectangle, t: f32) -> Rectangle {
    let m = |a: f32, b: f32| a + (b - a) * t;
    Rectangle { x: m(a.x, b.x), y: m(a.y, b.y), width: m(a.width, b.width), height: m(a.height, b.height) }
}

impl<Message> Widget<Message, Theme, Renderer> for Morph<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        self.of.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.of);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let all = limits.max();
        let nodes = self.of.iter_mut().zip(&mut tree.children).map(|(c, tree)| {
            let n = c.as_widget_mut().layout(tree, renderer, &limits.loose());
            let s = n.size();
            n.move_to(iced::Point::new(((all.width - s.width) / 2.0).max(0.0), ((all.height - s.height) / 2.0).max(0.0)))
        });
        layout::Node::with_children(all, nodes.collect())
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let i = self.active;
        self.of[i].as_widget_mut().operate(&mut tree.children[i], layout.children().nth(i).unwrap(), renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        let i = self.active;
        self.of[i].as_widget_mut().update(&mut tree.children[i], event, layout.children().nth(i).unwrap(), cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        let i = self.active;
        self.of[i].as_widget().mouse_interaction(&tree.children[i], layout.children().nth(i).unwrap(), cursor, viewport, renderer)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let at: Vec<Layout<'_>> = layout.children().collect();
        let bounds = between(at[0].bounds(), at[1].bounds(), self.over);
        let (panel, content) = phases(self.t);
        let p = self.look;
        let style = renderer::Style { text_color: p.text_color.unwrap_or(style.text_color) };
        // Whose turn it is, and how much of it shows.
        let (i, part) = if self.over < 0.5 { (0, 1.0 - self.over * 2.0) } else { (1, self.over * 2.0 - 1.0) };
        let shows = content * part;
        let paint = |renderer: &mut Renderer| {
            let faint = |c: Color| Color { a: c.a * panel, ..c };
            renderer.fill_quad(
                Quad { bounds, border: Border { color: faint(p.border.color), ..p.border }, shadow: Shadow { color: faint(p.shadow.color), ..p.shadow }, snap: true },
                p.background.map_or(Background::Color(Color::TRANSPARENT), |b| b.scale_alpha(panel)),
            );
            let child = |renderer: &mut Renderer| self.of[i].as_widget().draw(&tree.children[i], renderer, theme, &style, at[i], cursor, viewport);
            if shows >= 1.0 {
                child(renderer);
            } else if shows > 0.0 {
                let inside = bounds.shrink(p.border.width);
                renderer.with_layer(inside, child);
                renderer.with_layer(inside, |renderer| {
                    renderer.fill_quad(Quad { bounds: inside, border: Border { radius: p.border.radius, ..Border::default() }, ..Quad::default() }, Color { a: self.veil.a * (1.0 - shows), ..self.veil });
                });
            }
        };
        let rise = (1.0 - self.t) * self.lift;
        if rise > 0.0 { renderer.with_translation(Vector::new(0.0, rise), paint) } else { paint(renderer) }
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let i = self.active;
        self.of[i].as_widget_mut().overlay(&mut tree.children[i], layout.children().nth(i).unwrap(), renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Morph<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: Morph<'a, Message>) -> Self {
        Element::new(w)
    }
}

// ---- progress ---------------------------------------------------------------------

/// A bar that glides to each new value, and rests once it is there.
pub struct Bar {
    value: f32,
    height: f32,
    fill: Background,
    track: Color,
    over: Duration,
}

struct BarState(Tween);

pub fn bar(skin: Skin, value: f32, height: f32, fill: Background, track: Color) -> Bar {
    Bar { value: if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }, height, fill, track, over: skin.ms(260) }
}

impl<Message> Widget<Message, Theme, Renderer> for Bar {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<BarState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(BarState(Tween::still(self.value)))
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, Length::Fill, self.height)
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, _cursor: mouse::Cursor, _renderer: &Renderer, _clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, _viewport: &Rectangle) {
        let st = &mut tree.state.downcast_mut::<BarState>().0;
        let now = Instant::now();
        if st.to != self.value {
            // Steps too small to see need no frames of their own.
            if (st.to - self.value).abs() * layout.bounds().width < 1.0 && st.done(now) {
                *st = Tween::still(self.value);
            } else {
                st.go(self.value, self.over, now);
            }
            shell.request_redraw();
        } else if !st.done(now) && matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            shell.request_redraw();
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _theme: &Theme, _style: &renderer::Style, layout: Layout<'_>, _cursor: mouse::Cursor, _viewport: &Rectangle) {
        let b = layout.bounds();
        let border = Border { radius: (self.height / 2.0).into(), ..Border::default() };
        renderer.fill_quad(Quad { bounds: b, border, ..Quad::default() }, self.track);
        let width = b.width * tree.state.downcast_ref::<BarState>().0.at(Instant::now());
        if width > 0.5 {
            renderer.fill_quad(Quad { bounds: Rectangle { width, ..b }, border, snap: false, ..Quad::default() }, self.fill);
        }
    }
}

impl<'a, Message: 'a> From<Bar> for Element<'a, Message, Theme, Renderer> {
    fn from(w: Bar) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skin(motion: f32) -> Skin {
        let c = cinder_core::Config::default();
        let mut s = Skin::new(&cinder_core::theme::ThemeDef::by_name(&c.appearance.theme, &[]), &c.appearance);
        s.motion = motion;
        s
    }

    #[test]
    fn a_closed_layer_is_gone_but_still_seen_leaving() {
        let mut l = Layer::dialog();
        let s = skin(1.0);
        assert!(l.shown(Instant::now()).is_none());
        l.open("a", s);
        let later = Instant::now() + Duration::from_secs(1);
        assert!(l.shown(later).is_some_and(|x| x.t == 1.0 && !x.leaving));
        // Half way in, turned back: it leaves from where it is.
        l.close(s);
        assert!(l.is_none(), "closed to the app at once");
        let now = Instant::now();
        assert!(l.shown(now).is_none_or(|x| x.leaving && x.t < 0.5));
        assert!(l.is_animating(now));
        assert!(l.shown(later).is_none());
        l.sweep(later);
        assert!(!l.is_animating(later) && l.leaving.is_none());
        // Opened again while leaving, only the new one shows.
        l.open_now("b");
        assert_eq!(l.take(s), Some("b"));
        assert!(l.shown(Instant::now()).is_some_and(|x| x.leaving && *x.it == "b" && x.t > 0.9));
        l.open("c", s);
        assert!(l.shown(later).is_some_and(|x| !x.leaving && *x.it == "c"));
    }

    #[test]
    fn without_motion_nothing_lingers() {
        let mut l = Layer::dialog();
        let s = skin(0.0);
        l.open(1, s);
        assert!(l.shown(Instant::now()).is_some_and(|x| x.t == 1.0));
        l.close(s);
        assert!(l.shown(Instant::now()).is_none() && !l.is_animating(Instant::now()));
    }

    #[test]
    fn a_panel_is_there_before_its_contents() {
        assert_eq!(phases(0.0), (0.0, 0.0));
        assert_eq!(phases(1.0), (1.0, 1.0));
        let (p, c) = phases(0.4);
        assert!(p > 0.8 && c == 0.0);
    }
}
