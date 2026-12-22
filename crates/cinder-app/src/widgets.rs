//! Small custom widgets that give Cinder its feel: buttons whose hover and
//! press states ease in and out, a pill that slides between options, and an
//! animated switch. Each asks for redraws only while it is moving.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{tree, Operation, Tree};
use iced::advanced::{mouse, overlay, svg, Clipboard, Shell, Widget};
use iced::animation::Easing;
use iced::time::Instant;
use iced::widget::button;
use iced::{window, Animation, Background, Border, Color, Element, Event, Length, Padding, Rectangle, Shadow, Size, Theme, Vector};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// How far along each interaction is, 0.0 to 1.0, for styles to blend with.
#[derive(Debug, Clone, Copy, Default)]
pub struct Interaction {
    pub hover: f32,
    pub press: f32,
    pub selected: f32,
    pub disabled: bool,
}

type StyleFn<'a> = Box<dyn Fn(Interaction) -> button::Style + 'a>;

/// A button with eased hover, press and selected states.
pub struct Pressable<'a, Message, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    on_press: Option<Message>,
    /// Sent the moment the button goes down (before the click), e.g. to
    /// start dragging.
    on_down: Option<Message>,
    width: Length,
    height: Length,
    padding: Padding,
    selected: bool,
    speed: f32,
    style: StyleFn<'a>,
}

struct PressState {
    hover: Animation<bool>,
    press: Animation<bool>,
    selected: Animation<bool>,
    pressed: bool,
}

pub fn pressable<'a, Message, Renderer>(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Pressable<'a, Message, Renderer> {
    Pressable {
        content: content.into(),
        on_press: None,
        on_down: None,
        width: Length::Shrink,
        height: Length::Shrink,
        padding: Padding::new(8.0),
        selected: false,
        speed: 1.0,
        style: Box::new(|_| button::Style::default()),
    }
}

impl<'a, Message, Renderer> Pressable<'a, Message, Renderer> {
    pub fn on_press(mut self, m: Message) -> Self {
        self.on_press = Some(m);
        self
    }
    pub fn on_down(mut self, m: Message) -> Self {
        self.on_down = Some(m);
        self
    }
    pub fn on_press_maybe(mut self, m: Option<Message>) -> Self {
        self.on_press = m;
        self
    }
    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }
    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }
    pub fn padding(mut self, p: impl Into<Padding>) -> Self {
        self.padding = p.into();
        self
    }
    pub fn selected(mut self, s: bool) -> Self {
        self.selected = s;
        self
    }
    /// Animation speed multiplier; 0 turns easing off.
    pub fn speed(mut self, s: f32) -> Self {
        self.speed = s;
        self
    }
    pub fn style(mut self, f: impl Fn(Interaction) -> button::Style + 'a) -> Self {
        self.style = Box::new(f);
        self
    }

    fn ms(&self, base: u64) -> Duration {
        Duration::from_millis((base as f32 * self.speed) as u64)
    }
}

impl<'a, Message: Clone + 'a, Renderer: iced::advanced::Renderer + 'a> Widget<Message, Theme, Renderer> for Pressable<'a, Message, Renderer> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PressState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PressState {
            hover: Animation::new(false).duration(self.ms(140)).easing(Easing::EaseOut),
            press: Animation::new(false).duration(self.ms(90)).easing(Easing::EaseOut),
            selected: Animation::new(self.selected).duration(self.ms(200)).easing(Easing::EaseOutCubic),
            pressed: false,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::padded(limits, self.width, self.height, self.padding, |limits| {
            self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
        })
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        let now = Instant::now();
        let st = tree.state.downcast_mut::<PressState>();
        let over = cursor.is_over(layout.bounds()) && self.on_press.is_some();

        if !shell.is_event_captured() {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                    st.pressed = true;
                    if let Some(m) = &self.on_down {
                        shell.publish(m.clone());
                    }
                    shell.capture_event();
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if st.pressed => {
                    st.pressed = false;
                    if over
                        && let Some(m) = &self.on_press {
                            shell.publish(m.clone());
                        }
                    shell.capture_event();
                }
                _ => {}
            }
        }

        let mut changed = false;
        if st.hover.value() != over {
            st.hover.go_mut(over, now);
            changed = true;
        }
        let pressed = st.pressed && over;
        if st.press.value() != pressed {
            st.press.go_mut(pressed, now);
            changed = true;
        }
        if st.selected.value() != self.selected {
            st.selected.go_mut(self.selected, now);
            changed = true;
        }
        let moving = st.hover.is_animating(now) || st.press.is_animating(now) || st.selected.is_animating(now);
        if changed || (moving && matches!(event, Event::Window(window::Event::RedrawRequested(_)))) {
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let now = Instant::now();
        let st = tree.state.downcast_ref::<PressState>();
        let i = Interaction {
            hover: st.hover.interpolate(0.0, 1.0, now),
            press: st.press.interpolate(0.0, 1.0, now),
            selected: st.selected.interpolate(0.0, 1.0, now),
            disabled: self.on_press.is_none(),
        };
        let style = (self.style)(i);
        let bounds = layout.bounds();
        if style.background.is_some() || style.border.width > 0.0 || style.shadow.color.a > 0.0 {
            renderer.fill_quad(
                Quad { bounds, border: style.border, shadow: style.shadow, snap: true },
                style.background.unwrap_or(Background::Color(Color::TRANSPARENT)),
            );
        }
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            &renderer::Style { text_color: style.text_color },
            layout.children().next().unwrap(),
            cursor,
            viewport,
        );
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) && self.on_press.is_some() {
            return mouse::Interaction::Pointer;
        }
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

impl<'a, Message: Clone + 'a, Renderer: iced::advanced::Renderer + 'a> From<Pressable<'a, Message, Renderer>> for Element<'a, Message, Theme, Renderer> {
    fn from(p: Pressable<'a, Message, Renderer>) -> Self {
        Element::new(p)
    }
}

// ---- sliding pill -------------------------------------------------------------

/// Wraps a row or column of options and draws a highlight under the selected
/// one. When the selection changes the highlight glides to the new option,
/// following its position and size.
pub struct PillTrack<'a, Message, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    index: Option<usize>,
    background: Background,
    border: Border,
    shadow: Shadow,
    speed: f32,
}

pub fn pill_track<'a, Message, Renderer>(content: impl Into<Element<'a, Message, Theme, Renderer>>, index: Option<usize>) -> PillTrack<'a, Message, Renderer> {
    PillTrack {
        content: content.into(),
        index,
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        shadow: Shadow::default(),
        speed: 1.0,
    }
}

impl<'a, Message, Renderer> PillTrack<'a, Message, Renderer> {
    pub fn background(mut self, b: impl Into<Background>) -> Self {
        self.background = b.into();
        self
    }
    pub fn border(mut self, b: Border) -> Self {
        self.border = b;
        self
    }
    pub fn shadow(mut self, s: Shadow) -> Self {
        self.shadow = s;
        self
    }
    pub fn speed(mut self, s: f32) -> Self {
        self.speed = s;
        self
    }
}

struct TrackState {
    index: Option<usize>,
    from: Option<Rectangle>,
    progress: Animation<f32>,
    shown: Animation<bool>,
}

/// Bounds of option `i`, relative to the track's own origin.
fn option_rect(layout: Layout<'_>, i: usize) -> Option<Rectangle> {
    let origin = layout.bounds();
    let content = layout.children().next()?;
    let b = content.children().nth(i)?.bounds();
    Some(Rectangle { x: b.x - origin.x, y: b.y - origin.y, ..b })
}

fn lerp_rect(a: Rectangle, b: Rectangle, t: f32) -> Rectangle {
    let l = |x: f32, y: f32| x + (y - x) * t;
    Rectangle { x: l(a.x, b.x), y: l(a.y, b.y), width: l(a.width, b.width), height: l(a.height, b.height) }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> Widget<Message, Theme, Renderer> for PillTrack<'a, Message, Renderer> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<TrackState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(TrackState {
            index: self.index,
            from: None,
            progress: Animation::new(1.0),
            shown: Animation::new(self.index.is_some()),
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(child.size(), vec![child])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
        let now = Instant::now();
        let st = tree.state.downcast_mut::<TrackState>();
        let ms = Duration::from_millis((280.0 * self.speed) as u64);
        let mut changed = false;
        // (With nothing selected it fades out where it is.)
        if self.index.is_some() && st.index != self.index {
            // Start from wherever the pill is drawn right now.
            let current = st.index.and_then(|i| option_rect(layout, i)).map(|to| match st.from {
                Some(from) => lerp_rect(from, to, st.progress.interpolate_with(|v| v, now)),
                None => to,
            });
            st.from = if st.shown.value() { current } else { None };
            st.progress = Animation::new(0.0).duration(ms).easing(Easing::EaseOutCubic).go(1.0, now);
            st.index = self.index;
            changed = true;
        }
        if st.shown.value() != self.index.is_some() {
            st.shown = st.shown.clone().duration(ms / 2).go(self.index.is_some(), now);
            changed = true;
        }
        let moving = st.progress.is_animating(now) || st.shown.is_animating(now);
        if changed || (moving && matches!(event, Event::Window(window::Event::RedrawRequested(_)))) {
            shell.request_redraw();
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let now = Instant::now();
        let st = tree.state.downcast_ref::<TrackState>();
        let alpha = st.shown.interpolate(0.0, 1.0, now);
        if let (Some(i), true) = (st.index, alpha > 0.0)
            && let Some(to) = option_rect(layout, i) {
                let r = match st.from {
                    Some(from) => lerp_rect(from, to, st.progress.interpolate_with(|v| v, now)),
                    None => to,
                };
                let o = layout.bounds();
                let fade = |c: Color| Color { a: c.a * alpha, ..c };
                let background = match self.background {
                    Background::Color(c) => Background::Color(fade(c)),
                    other => other,
                };
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle { x: o.x + r.x, y: o.y + r.y, ..r },
                        border: Border { color: fade(self.border.color), ..self.border },
                        shadow: Shadow { color: fade(self.shadow.color), ..self.shadow },
                        snap: false,
                    },
                    background,
                );
            }
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout.children().next().unwrap(), cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> From<PillTrack<'a, Message, Renderer>> for Element<'a, Message, Theme, Renderer> {
    fn from(p: PillTrack<'a, Message, Renderer>) -> Self {
        Element::new(p)
    }
}

// ---- artwork ------------------------------------------------------------------

/// The window's scale, as f32 bits, for [`Artwork`] to land on real pixels.
static SCALE: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

pub fn set_scale(scale: f32) {
    SCALE.store(scale.to_bits(), Ordering::Relaxed);
}

/// An icon or logo drawn pixel for pixel.
///
/// The renderer rasterises an SVG to whole pixels, then copies it without
/// smoothing onto a box rounded to the pixel grid. At fractional scales, or
/// between pixels, that box is often one pixel smaller than the picture, and
/// the row or column left out is the middle one: the "i" of an info icon all
/// but vanishes. Here the box is always exactly as large as the picture.
pub struct Artwork {
    handle: svg::Handle,
    size: Size,
    tint: Option<Color>,
    opacity: f32,
    turn: f32,
}

pub fn artwork(handle: svg::Handle, width: f32, height: f32) -> Artwork {
    Artwork { handle, size: Size::new(width, height), tint: None, opacity: 1.0, turn: 0.0 }
}

impl Artwork {
    /// Draw it all in one colour, as see-through as that is.
    pub fn tint(mut self, color: Color) -> Self {
        // The renderer takes only the hue from a tint.
        self.tint = Some(Color { a: 1.0, ..color });
        self.opacity = color.a;
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    /// Turned clockwise about its middle, in radians.
    pub fn turned(mut self, by: f32) -> Self {
        self.turn = by;
        self
    }
}

/// Where `length` starting at `from` is drawn: whole pixels, centred on it.
fn on_pixels(from: f32, length: f32, scale: f32) -> (f32, f32) {
    let n = (length * scale).round().max(1.0);
    let start = (from * scale + (length * scale - n) / 2.0).round();
    // A hair under n, so the picture isn't made a pixel larger; and off the
    // half pixels that scrolling could put it on, which round either way.
    ((start + 0.1) / scale, (n - 0.002) / scale)
}

impl<Message, Renderer: renderer::Renderer + svg::Renderer> Widget<Message, Theme, Renderer> for Artwork {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size.width), Length::Fixed(self.size.height))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, self.size.width, self.size.height)
    }

    fn draw(&self, _tree: &Tree, renderer: &mut Renderer, _theme: &Theme, _style: &renderer::Style, layout: Layout<'_>, _cursor: mouse::Cursor, _viewport: &Rectangle) {
        let b = layout.bounds();
        let scale = f32::from_bits(SCALE.load(Ordering::Relaxed));
        let ((x, width), (y, height)) = (on_pixels(b.x, b.width, scale), on_pixels(b.y, b.height, scale));
        let bounds = Rectangle { x, y, width, height };
        renderer.draw_svg(svg::Svg { handle: self.handle.clone(), color: self.tint, rotation: iced::Radians(self.turn), opacity: self.opacity }, bounds, bounds);
    }
}

impl<'a, Message: 'a, Renderer: renderer::Renderer + svg::Renderer + 'a> From<Artwork> for Element<'a, Message, Theme, Renderer> {
    fn from(a: Artwork) -> Self {
        Element::new(a)
    }
}

// ---- star ---------------------------------------------------------------------

/// The Favourites star: it fills with colour and gives a small jump when
/// it is lit, and lets go more quietly.
pub struct Star {
    on: bool,
    size: f32,
    off: Color,
    lit: Color,
    speed: f32,
}

pub fn star(on: bool, size: f32, off: Color, lit: Color, speed: f32) -> Star {
    Star { on, size, off, lit, speed }
}

impl<Message, Renderer: renderer::Renderer + svg::Renderer> Widget<Message, Theme, Renderer> for Star {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Animation<bool>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Animation::new(self.on).duration(Duration::from_millis((360.0 * self.speed) as u64)).easing(Easing::EaseOutCubic))
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size), Length::Fixed(self.size))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, self.size, self.size)
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, _layout: Layout<'_>, _cursor: mouse::Cursor, _renderer: &Renderer, _clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, _viewport: &Rectangle) {
        let st = tree.state.downcast_mut::<Animation<bool>>();
        let now = Instant::now();
        if st.value() != self.on {
            st.go_mut(self.on, now);
            shell.request_redraw();
        } else if st.is_animating(now) && matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            shell.request_redraw();
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _theme: &Theme, _style: &renderer::Style, layout: Layout<'_>, _cursor: mouse::Cursor, _viewport: &Rectangle) {
        use crate::icons::Icon;
        let st = tree.state.downcast_ref::<Animation<bool>>();
        let t = st.interpolate(0.0_f32, 1.0, Instant::now());
        let jump = (t * std::f32::consts::PI).sin() * if self.on { 0.32 } else { -0.14 };
        let c = layout.bounds().center();
        let side = self.size * (1.0 + jump);
        let b = Rectangle { x: c.x - side / 2.0, y: c.y - side / 2.0, width: side, height: side };
        let mut put = |icon: Icon, color: Color, opacity: f32| {
            renderer.draw_svg(svg::Svg { handle: icon.handle(), color: Some(Color { a: 1.0, ..color }), rotation: iced::Radians(0.0), opacity }, b, b);
        };
        if t > 0.0 {
            put(Icon::StarFilled, self.lit, t);
        }
        if t < 1.0 {
            put(Icon::Star, self.off, self.off.a * (1.0 - t));
        }
    }
}

impl<'a, Message: 'a, Renderer: renderer::Renderer + svg::Renderer + 'a> From<Star> for Element<'a, Message, Theme, Renderer> {
    fn from(s: Star) -> Self {
        Element::new(s)
    }
}

// ---- switch -------------------------------------------------------------------

/// An on/off switch whose knob slides and whose track fades to the accent.
pub struct Switch<'a, Message> {
    value: bool,
    on_toggle: Option<Box<dyn Fn(bool) -> Message + 'a>>,
    on: Color,
    off: Color,
    knob: Color,
    speed: f32,
}

pub fn switch<'a, Message>(value: bool, on: Color, off: Color, knob: Color) -> Switch<'a, Message> {
    Switch { value, on_toggle: None, on, off, knob, speed: 1.0 }
}

impl<'a, Message> Switch<'a, Message> {
    pub fn on_toggle(mut self, f: impl Fn(bool) -> Message + 'a) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }
    pub fn speed(mut self, s: f32) -> Self {
        self.speed = s;
        self
    }
}

const SWITCH_W: f32 = 36.0;
const SWITCH_H: f32 = 20.0;

struct SwitchState {
    on: Animation<bool>,
    hover: Animation<bool>,
}

impl<'a, Message, Renderer: iced::advanced::Renderer> Widget<Message, Theme, Renderer> for Switch<'a, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SwitchState>()
    }

    fn state(&self) -> tree::State {
        let ms = Duration::from_millis((180.0 * self.speed) as u64);
        tree::State::new(SwitchState {
            on: Animation::new(self.value).duration(ms).easing(Easing::EaseOutCubic),
            hover: Animation::new(false).duration(ms),
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(SWITCH_W), Length::Fixed(SWITCH_H))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, SWITCH_W, SWITCH_H)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let now = Instant::now();
        let st = tree.state.downcast_mut::<SwitchState>();
        let over = cursor.is_over(layout.bounds()) && self.on_toggle.is_some();
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event
            && over && !shell.is_event_captured() {
                if let Some(f) = &self.on_toggle {
                    shell.publish(f(!self.value));
                }
                shell.capture_event();
            }
        let mut changed = false;
        if st.on.value() != self.value {
            st.on.go_mut(self.value, now);
            changed = true;
        }
        if st.hover.value() != over {
            st.hover.go_mut(over, now);
            changed = true;
        }
        let moving = st.on.is_animating(now) || st.hover.is_animating(now);
        if changed || (moving && matches!(event, Event::Window(window::Event::RedrawRequested(_)))) {
            shell.request_redraw();
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _theme: &Theme, _style: &renderer::Style, layout: Layout<'_>, _cursor: mouse::Cursor, _viewport: &Rectangle) {
        let now = Instant::now();
        let st = tree.state.downcast_ref::<SwitchState>();
        let t = st.on.interpolate(0.0, 1.0, now);
        let h = st.hover.interpolate(0.0, 1.0, now);
        let b = layout.bounds();
        let mut track = crate::style::mix(self.off, self.on, t);
        track = crate::style::mix(track, Color::WHITE, 0.06 * h);
        if self.on_toggle.is_none() {
            track.a *= 0.45;
        }
        renderer.fill_quad(
            Quad { bounds: b, border: Border { radius: (SWITCH_H / 2.0).into(), ..Border::default() }, shadow: Shadow::default(), snap: true },
            Background::Color(track),
        );
        let pad = 2.0;
        let d = SWITCH_H - pad * 2.0;
        let x = b.x + pad + t * (SWITCH_W - pad * 2.0 - d);
        renderer.fill_quad(
            Quad {
                bounds: Rectangle { x, y: b.y + pad, width: d, height: d },
                border: Border { radius: (d / 2.0).into(), ..Border::default() },
                shadow: Shadow { color: Color { a: 0.25, ..Color::BLACK }, offset: Vector::new(0.0, 1.0), blur_radius: 3.0 },
                snap: false,
            },
            Background::Color(self.knob),
        );
    }

    fn mouse_interaction(&self, _tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _viewport: &Rectangle, _renderer: &Renderer) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) && self.on_toggle.is_some() { mouse::Interaction::Pointer } else { mouse::Interaction::default() }
    }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> From<Switch<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(s: Switch<'a, Message>) -> Self {
        Element::new(s)
    }
}

// ---- context menus --------------------------------------------------------------

type PointFn<'a, Message> = Box<dyn Fn(iced::Point) -> Message + 'a>;

thread_local! {
    /// Where the pointer is in the window. (The interface is on one thread.)
    static POINTER: std::cell::Cell<Option<iced::Point>> = const { std::cell::Cell::new(None) };
}

/// Goes around the whole window and notes where the pointer is. Inside
/// something scrolled, widgets are told where it is on the content instead,
/// so a menu opened there would be off by as much as was scrolled.
pub struct WindowRoot<'a, Message, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
}

/// See [`WindowRoot`].
pub fn window_root<'a, Message, Renderer>(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> WindowRoot<'a, Message, Renderer> {
    WindowRoot { content: content.into() }
}

/// How far what is drawn is from where its layout says, given the pointer
/// as a widget is told it.
fn scrolled_by(pointer: iced::Point) -> Vector {
    POINTER.get().map_or(Vector::ZERO, |real| real - pointer)
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> Widget<Message, Theme, Renderer> for WindowRoot<'a, Message, Renderer> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        POINTER.set(cursor.position());
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> From<WindowRoot<'a, Message, Renderer>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: WindowRoot<'a, Message, Renderer>) -> Self {
        Element::new(w)
    }
}

/// Wraps content so a right-click (or, for ⋮ buttons, a left-click) asks
/// for a context menu at the cursor. Other events go to the content as
/// usual, so the content's own left-click behaviour is untouched.
pub struct ContextArea<'a, Message, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    on_right: Option<PointFn<'a, Message>>,
    on_left: Option<PointFn<'a, Message>>,
    /// Left-click reports the content's bounds (dropdowns open under them).
    on_left_rect: Option<Box<dyn Fn(Rectangle) -> Message + 'a>>,
}

/// See [`ContextArea`].
pub fn context_area<'a, Message, Renderer>(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> ContextArea<'a, Message, Renderer> {
    ContextArea { content: content.into(), on_right: None, on_left: None, on_left_rect: None }
}

impl<'a, Message, Renderer> ContextArea<'a, Message, Renderer> {
    /// Right-click opens the menu at the cursor (window coordinates).
    pub fn on_right(mut self, f: impl Fn(iced::Point) -> Message + 'a) -> Self {
        self.on_right = Some(Box::new(f));
        self
    }

    /// Left-click opens the menu (for ⋮ buttons).
    pub fn on_left(mut self, f: impl Fn(iced::Point) -> Message + 'a) -> Self {
        self.on_left = Some(Box::new(f));
        self
    }

    /// Left-click, with the content's bounds in window coordinates.
    pub fn on_left_rect(mut self, f: impl Fn(Rectangle) -> Message + 'a) -> Self {
        self.on_left_rect = Some(Box::new(f));
        self
    }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> Widget<Message, Theme, Renderer> for ContextArea<'a, Message, Renderer> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        // Claim the trigger before the content sees it, so an inner button
        // (or the card around a ⋮) doesn't also act on it.
        if let (Event::Mouse(mouse::Event::ButtonPressed(button)), Some(at)) = (event, cursor.position_over(layout.bounds())) {
            let handler = match button {
                mouse::Button::Right => self.on_right.as_ref(),
                mouse::Button::Left => self.on_left.as_ref(),
                _ => None,
            };
            let by = scrolled_by(at);
            if let Some(f) = handler {
                shell.publish(f(at + by));
                shell.capture_event();
                return;
            }
            if *button == mouse::Button::Left
                && let Some(f) = &self.on_left_rect
            {
                shell.publish(f(layout.bounds() + by));
                shell.capture_event();
                return;
            }
        }
        // A left-click trigger also swallows its release, so the card
        // underneath never sees a click.
        if let (Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)), true) = (event, (self.on_left.is_some() || self.on_left_rect.is_some()) && cursor.is_over(layout.bounds())) {
            shell.capture_event();
            return;
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        let inner = self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer);
        if self.on_left.is_some() && cursor.is_over(layout.bounds()) && inner == mouse::Interaction::default() {
            return mouse::Interaction::Pointer;
        }
        inner
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a, Renderer: iced::advanced::Renderer + 'a> From<ContextArea<'a, Message, Renderer>> for Element<'a, Message, Theme, Renderer> {
    fn from(w: ContextArea<'a, Message, Renderer>) -> Self {
        Element::new(w)
    }
}
