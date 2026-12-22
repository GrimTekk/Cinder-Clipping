//! The keystroke overlay: drawing it (Editor preview, layout canvas) and
//! its settings page, where widgets are added, dragged and resized.

use super::{button, hue, panel, setting, switch, El, Kind, Size};
use crate::app::{edit, Cinder, Message, SettingsPage, Tab};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use cinder_core::overlay::{age_fade, move_widget, resize_widget, settle, slot_fade, Part, Widget, WidgetKind, HISTORY_LIFE, HISTORY_SLOTS, IDLE};
use iced::border::Radius;
use iced::keyboard::{key::Named, Key, Modifiers};
use iced::mouse;
use iced::widget::canvas::{self, Frame, Path};
use iced::widget::{column, container, responsive, row, text, Canvas, Row};
use iced::{Color, Length, Point, Rectangle, Renderer, Size as Sz, Theme};

/// What is down right now and the latest presses, for drawing.
#[derive(Debug, Clone, Default)]
pub struct KeyState {
    pub down: Vec<u16>,
    /// (age in seconds, "Ctrl+C"), newest first.
    pub recent: Vec<(f32, String)>,
}

/// Where a `aspect`-shaped picture sits when fitted into `b`.
fn fitted(b: Sz, aspect: f32) -> Rectangle {
    let (w, h) = if b.width / b.height.max(1.0) > aspect { (b.height * aspect, b.height) } else { (b.width, b.width / aspect) };
    Rectangle::new(Point::new((b.width - w) / 2.0, (b.height - h) / 2.0), Sz::new(w, h))
}

/// Draw every widget over the picture at `pic`.
pub fn draw(frame: &mut Frame, skin: Skin, pic: Rectangle, widgets: &[Widget], keys: &KeyState) {
    let mut widgets = widgets.to_vec();
    settle(&mut widgets, pic.width / pic.height.max(1.0));
    let centred = |frame: &mut Frame, p: &Part, size: f32, color: Color, font: iced::Font| {
        frame.fill_text(canvas::Text {
            content: p.label.clone(),
            position: Point::new(pic.x + p.x + p.w / 2.0, pic.y + p.y + p.h / 2.0),
            color,
            size: size.into(),
            font,
            align_x: iced::widget::text::Alignment::Center,
            align_y: iced::alignment::Vertical::Center,
            ..canvas::Text::default()
        });
    };
    let fill = |frame: &mut Frame, p: &Part, color: Color| {
        let [top_left, top_right, bottom_right, bottom_left] = p.radius;
        frame.fill(&Path::rounded_rectangle(Point::new(pic.x + p.x, pic.y + p.y), Sz::new(p.w, p.h), Radius { top_left, top_right, bottom_right, bottom_left }), color);
    };
    let idle = Color::from_rgb8((IDLE >> 16) as u8, (IDLE >> 8) as u8, IDLE as u8);
    for wd in &widgets {
        let op = wd.opacity;
        match wd.kind {
            WidgetKind::History => {
                for (j, (age, combo)) in keys.recent.iter().take(HISTORY_SLOTS).enumerate() {
                    let fade = op * slot_fade(j) * age_fade(*age);
                    if fade <= 0.01 {
                        continue;
                    }
                    let pill = wd.pill(pic.width, pic.height, j, combo);
                    fill(frame, &pill, Color { a: 0.6 * fade, ..idle });
                    centred(frame, &pill, pill.text.max(6.0), Color { a: fade, ..Color::WHITE }, skin.weight(iced::font::Weight::Semibold));
                }
            }
            _ => {
                for part in wd.parts(pic.width, pic.height) {
                    let down = keys.down.contains(&part.code);
                    fill(frame, &part, if down { Color { a: op, ..skin.accent } } else { Color { a: 0.6 * op, ..idle } });
                    if !part.label.is_empty() {
                        centred(frame, &part, part.text.max(6.0), Color { a: op, ..if down { skin.on_accent } else { Color::WHITE } }, iced::Font::DEFAULT);
                    }
                }
            }
        }
    }
}

// ---- the Editor's preview ---------------------------------------------------------------

/// The overlay over the Editor's picture, as the export will burn it in.
pub struct Preview {
    pub skin: Skin,
    pub widgets: Vec<Widget>,
    pub keys: KeyState,
    pub aspect: f32,
}

impl canvas::Program<Message> for Preview {
    type State = ();
    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        draw(&mut frame, self.skin, fitted(bounds.size(), self.aspect), &self.widgets, &self.keys);
        vec![frame.into_geometry()]
    }
}

/// The preview layer for the Editor's viewer, when the export burns keys in.
pub fn editor_layer(app: &Cinder) -> Option<El<'_>> {
    let e = &app.editor;
    if !e.timeline.export.keys {
        return None;
    }
    let (track, src) = e.keys_at(e.playhead)?;
    let keys = KeyState { down: track.down_at(src), recent: track.recent(src, HISTORY_LIFE, HISTORY_SLOTS) };
    let (w, h) = e.timeline.output_size();
    Some(Canvas::new(Preview { skin: app.skin, widgets: app.config.overlay.widgets.clone(), keys, aspect: w as f32 / h.max(1) as f32 }).width(Length::Fill).height(Length::Fill).into())
}

// ---- the layout canvas ------------------------------------------------------------------

/// What a press on the layout canvas grabbed.
#[derive(Debug, Clone, Copy)]
enum Grab {
    /// Moving widget `i`, grabbed this far from its corner (fractions).
    Move(usize, f32, f32),
    /// Resizing widget `i` from its bottom-right corner.
    Resize(usize),
}

#[derive(Default)]
pub struct EditState {
    grab: Option<Grab>,
}

struct Layout<'a> {
    skin: Skin,
    widgets: &'a [Widget],
    selected: Option<usize>,
}

const ASPECT: f32 = 16.0 / 9.0;
const HANDLE: f32 = 12.0;

impl Layout<'_> {
    /// Example keys so every widget shows what it looks like in use.
    fn sample() -> KeyState {
        KeyState { down: vec![17, cinder_core::overlay::KEY_LEFTSHIFT, cinder_core::overlay::BTN_LEFT], recent: vec![(0.2, "R".into()), (0.8, "Ctrl+C".into()), (1.4, "E".into()), (1.9, "Shift+W".into())] }
    }

    fn hit(&self, pic: Rectangle, p: Point) -> Option<Grab> {
        // Topmost first; the selected widget's corner handle wins.
        for i in (0..self.widgets.len()).rev() {
            let (x, y, w, h) = self.widgets[i].rect(pic.width, pic.height);
            let (x, y) = (pic.x + x, pic.y + y);
            if self.selected == Some(i) && (p.x - (x + w)).abs() <= HANDLE && (p.y - (y + h)).abs() <= HANDLE {
                return Some(Grab::Resize(i));
            }
            if p.x >= x && p.x <= x + w && p.y >= y && p.y <= y + h {
                return Some(Grab::Move(i, (p.x - x) / pic.width, (p.y - y) / pic.height));
            }
        }
        None
    }
}

impl canvas::Program<Message> for Layout<'_> {
    type State = EditState;

    fn update(&self, state: &mut EditState, event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Message>> {
        let pic = fitted(bounds.size(), ASPECT);
        let iced::Event::Mouse(m) = event else { return None };
        match m {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let grab = self.hit(pic, p);
                state.grab = grab;
                let sel = grab.map(|g| match g {
                    Grab::Move(i, ..) | Grab::Resize(i) => i,
                });
                Some(canvas::Action::publish(Message::OverlaySelect(sel)).and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                let grab = state.grab?;
                let p = cursor.position_in(bounds)?;
                let (fx, fy) = ((p.x - pic.x) / pic.width, (p.y - pic.y) / pic.height);
                let i = match grab {
                    Grab::Move(i, ..) | Grab::Resize(i) => i,
                };
                let mut all = self.widgets.to_vec();
                let x = all.get(i)?.x;
                match grab {
                    Grab::Move(_, gx, gy) => move_widget(&mut all, i, fx - gx, fy - gy, ASPECT),
                    Grab::Resize(_) => resize_widget(&mut all, i, fx - x, ASPECT),
                }
                let wd = all.swap_remove(i);
                Some(canvas::Action::publish(Message::OverlayWidget(i, wd)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                state.grab.take()?;
                Some(canvas::Action::publish(Message::OverlaySaved).and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, _: &EditState, renderer: &Renderer, _: &Theme, bounds: Rectangle, cursor: mouse::Cursor) -> Vec<canvas::Geometry> {
        let skin = self.skin;
        let mut frame = Frame::new(renderer, bounds.size());
        let pic = fitted(bounds.size(), ASPECT);
        // A stand-in for a game: a picture with a faint grid, light enough for
        // the dark keys to show on it.
        frame.fill(&Path::rounded_rectangle(pic.position(), pic.size(), 8.0.into()), Color::from_rgb8(0x3A, 0x40, 0x52));
        let grid = canvas::Stroke::default().with_color(Color { a: 0.05, ..Color::WHITE }).with_width(1.0);
        for k in 1..8 {
            let x = pic.x + pic.width * k as f32 / 8.0;
            frame.stroke(&Path::line(Point::new(x, pic.y), Point::new(x, pic.y + pic.height)), grid);
        }
        for k in 1..5 {
            let y = pic.y + pic.height * k as f32 / 5.0;
            frame.stroke(&Path::line(Point::new(pic.x, y), Point::new(pic.x + pic.width, y)), grid);
        }
        draw(&mut frame, skin, pic, self.widgets, &Self::sample());
        let hover = cursor.position_in(bounds).and_then(|p| self.hit(pic, p));
        for (i, wd) in self.widgets.iter().enumerate() {
            let (x, y, w, h) = wd.rect(pic.width, pic.height);
            let (x, y) = (pic.x + x, pic.y + y);
            let sel = self.selected == Some(i);
            let hov = matches!(hover, Some(Grab::Move(j, ..) | Grab::Resize(j)) if j == i);
            if sel || hov {
                let c = if sel { skin.accent } else { Color { a: 0.5, ..Color::WHITE } };
                frame.stroke(&Path::rounded_rectangle(Point::new(x - 4.0, y - 4.0), Sz::new(w + 8.0, h + 8.0), 6.0.into()), canvas::Stroke::default().with_color(c).with_width(1.5));
            }
            if sel {
                frame.fill(&Path::circle(Point::new(x + w, y + h), HANDLE / 2.0), skin.accent);
                frame.fill(&Path::circle(Point::new(x + w, y + h), HANDLE / 2.0 - 2.5), Color::WHITE);
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(&self, state: &EditState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        match state.grab.or_else(|| cursor.position_in(bounds).and_then(|p| self.hit(fitted(bounds.size(), ASPECT), p))) {
            Some(Grab::Resize(_)) => mouse::Interaction::ResizingDiagonallyDown,
            Some(Grab::Move(..)) if state.grab.is_some() => mouse::Interaction::Grabbing,
            Some(Grab::Move(..)) => mouse::Interaction::Grab,
            None => mouse::Interaction::default(),
        }
    }
}

// ---- keys and adding --------------------------------------------------------------------

/// A nudge with the arrows, and with Shift held, in pixels of a 1080p picture.
const NUDGE: (f32, f32) = (4.0, 40.0);

/// What a key does to the selected part while the layout is on screen.
pub fn key(app: &Cinder, key: &Key, mods: Modifiers) -> Option<Message> {
    if app.tab != Tab::Settings || app.settings_page != SettingsPage::Overlay || mods.control() || mods.alt() || mods.logo() {
        return None;
    }
    let i = app.overlay_selected.filter(|&i| i < app.config.overlay.widgets.len())?;
    let step = if mods.shift() { NUDGE.1 } else { NUDGE.0 };
    let (dx, dy) = match key {
        Key::Named(Named::Delete | Named::Backspace) => return Some(remove(i)),
        Key::Named(Named::Escape) => return Some(Message::OverlaySelect(None)),
        Key::Named(Named::ArrowLeft) => (-step, 0.0),
        Key::Named(Named::ArrowRight) => (step, 0.0),
        Key::Named(Named::ArrowUp) => (0.0, -step),
        Key::Named(Named::ArrowDown) => (0.0, step),
        _ => return None,
    };
    Some(edit(move |c| {
        if let Some(w) = c.overlay.widgets.get(i) {
            let (x, y) = (w.x + dx / 1920.0, w.y + dy / 1080.0);
            move_widget(&mut c.overlay.widgets, i, x, y, ASPECT);
        }
    }))
}

/// Take the selected part off the picture; its Add button brings it back.
pub fn remove(i: usize) -> Message {
    Message::OverlayRemove(i)
}

/// A new part of `kind`, placed where it covers none of `widgets`.
pub fn new_widget(widgets: &[Widget], kind: WidgetKind) -> Widget {
    let mut all = widgets.to_vec();
    all.push(Widget { kind, x: 0.4, y: 0.4, w: kind.start_width(), opacity: 0.9 });
    settle(&mut all, ASPECT);
    all.remove(all.len() - 1)
}

// ---- the settings page ------------------------------------------------------------------

pub fn page(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let o = &app.config.overlay;
    let mut about = column![setting(
        skin,
        "Note keys and clicks",
        "While Cinder captures, it notes which keys and mouse buttons are down. They are kept in memory and saved only with your clips, and nothing is noted while capture is paused.",
        switch(skin, o.enabled, |v| edit(move |c| c.overlay.enabled = v)),
    )]
    .spacing(skin.sp(1.5));
    if o.enabled
        && let Some(hint) = &app.key_access
    {
        about = about.push(container(text(hint.clone()).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning))).padding([8, 12]).width(Length::Fill).style(skin.well()));
    }
    about = about.push(text("To show the keys in a clip, open it in the Editor and switch on Keystroke overlay when exporting.").size(skin.type_size(Type::Caption)).style(skin.muted_text()));

    let widgets: &[Widget] = &o.widgets;
    let selected = app.overlay_selected.filter(|&i| i < widgets.len());
    let canvas = responsive(move |size| {
        let h = (size.width / ASPECT).min(460.0);
        Canvas::new(Layout { skin, widgets, selected }).width(Length::Fill).height(h).into()
    });
    let add = Row::with_children(WidgetKind::ALL.iter().map(|&k| {
        let glyph = match k {
            WidgetKind::Keyboard => Icon::Keyboard,
            WidgetKind::Mouse => Icon::Mouse,
            WidgetKind::History => Icon::Type,
        };
        // One of each: a second keyboard would only repeat the first.
        let placed = widgets.iter().any(|w| w.kind == k);
        button(skin, Kind::Secondary, Some(glyph), k.label(), (!placed).then_some(Message::OverlayAdd(k)), Size::Sm)
    }))
    .spacing(8);
    let mut tools = column![row![text("Add").size(skin.type_size(Type::Label)).style(skin.muted_text()), add].spacing(12).align_y(iced::Alignment::Center)].spacing(skin.sp(1.0));
    if let Some(i) = selected {
        let wd = &widgets[i];
        tools = tools.push(
            row![
                text(wd.kind.label()).size(skin.type_size(Type::Label)).font(skin.weight(iced::font::Weight::Medium)).width(120),
                text("Opacity").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                super::settings::slide(skin, 0.2..=1.0, wd.opacity, 0.05, format!("{:.0}%", wd.opacity * 100.0), move |v| edit(move |c| {
                    if let Some(w) = c.overlay.widgets.get_mut(i) {
                        w.opacity = v;
                    }
                })),
                iced::widget::space::horizontal(),
                button(skin, Kind::Ghost, Some(Icon::Trash2), "Remove", Some(remove(i)), Size::Sm),
            ]
            .spacing(12)
            .align_y(iced::Alignment::Center),
        );
    }
    tools = tools.push(text("Drag a part to move it; select it and drag its corner to resize. Arrow keys nudge it (Shift for more), Backspace removes it, Esc deselects.").size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    column![
        panel(skin, Icon::Keyboard, hue::ORANGE, "Keystroke overlay", "Show your keys and clicks in clips, like a streamer's input display.", None, about),
        panel(skin, Icon::LayoutGrid, hue::PURPLE, "Layout", "Where each part sits on the picture, at any resolution.", None, column![canvas, tools].spacing(skin.sp(1.5))),
    ]
    .spacing(skin.sp(2.0))
    .into()
}
