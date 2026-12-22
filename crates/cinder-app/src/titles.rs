//! Texts over the picture in the Editor: how they are set, drawn in the
//! viewer, moved and resized there, and described to the exporter so that it
//! draws the same.

use crate::app::Message;
use crate::editor::{EdMsg, EditorState};
use crate::style::Skin;
use crate::views::El;
use cinder_core::timeline::{TextBacking, TextItem, TextWeight, Timeline};
use cinder_engine::media::render::{Title, TitleFont, TitleLine};
use iced::advanced::graphics::text::cosmic_text::fontdb;
use iced::advanced::graphics::text::{font_system, Paragraph};
use iced::advanced::text::{Paragraph as _, Shaping, Text, Wrapping};
use iced::font::Weight;
use iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Path, Stroke};
use iced::{mouse, Color, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Pixels within which a dragged text snaps to the middle or the margins.
const SNAP: f32 = 7.0;
/// Margin texts snap to, as a share of the picture.
const MARGIN: f32 = 0.05;
/// Reach of a corner handle, in pixels.
const HANDLE: f32 = 9.0;
/// Room between the letters and the selection frame, in letter sizes.
const FRAME: f32 = 0.2;

fn font(w: TextWeight) -> Font {
    let weight = match w {
        TextWeight::Regular => Weight::Normal,
        TextWeight::SemiBold => Weight::Semibold,
        TextWeight::Bold => Weight::Bold,
    };
    Font { weight, ..crate::style::SANS }
}

fn file(w: TextWeight) -> (&'static str, &'static [u8]) {
    match w {
        TextWeight::Regular => ("regular.ttf", crate::style::FONT_FILES[0]),
        TextWeight::SemiBold => ("semibold.ttf", crate::style::FONT_FILES[2]),
        TextWeight::Bold => ("bold.ttf", crate::style::FONT_FILES[3]),
    }
}

/// Width of a line, in letter sizes.
fn width(line: &str, w: TextWeight) -> f32 {
    const AT: f32 = 100.0;
    if line.is_empty() {
        return 0.0;
    }
    let p = Paragraph::with_text(Text {
        content: line,
        bounds: Size::INFINITE,
        size: Pixels(AT),
        line_height: TextItem::LINE.into(),
        font: font(w),
        align_x: Default::default(),
        align_y: iced::alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping: Wrapping::None,
    });
    p.min_width() / AT
}

/// Whether `face` can draw `c` as a shape (colour emoji are pictures).
fn draws(face: &ttf_parser::Face, c: char) -> bool {
    struct Nothing;
    impl ttf_parser::OutlineBuilder for Nothing {
        fn move_to(&mut self, _: f32, _: f32) {}
        fn line_to(&mut self, _: f32, _: f32) {}
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
        fn close(&mut self) {}
    }
    c.is_whitespace() || face.glyph_index(c).is_some_and(|g| face.outline_glyph(g, &mut Nothing).is_some())
}

/// Joiners and variation marks: nothing to see on their own.
fn unseen(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200d}' | '\u{fe00}'..='\u{fe0f}')
}

/// The font to draw a line with in exports, and the letters no font has a
/// shape for, which are left out. (The preview picks fonts letter by letter;
/// FFmpeg takes one for the line.)
fn export_font(line: &str, w: TextWeight) -> (TitleFont, Vec<char>) {
    let (name, bytes) = file(w);
    let own = TitleFont::Own(name, bytes);
    let Ok(face) = ttf_parser::Face::parse(bytes, 0) else { return (own, Vec::new()) };
    let mut lacks: Vec<char> = line.chars().filter(|c| !unseen(*c) && !draws(&face, *c)).collect();
    lacks.sort_unstable();
    lacks.dedup();
    // Emoji are pictures in practically every font: not worth a search.
    let (emoji, wanted): (Vec<char>, Vec<char>) = lacks.into_iter().partition(|c| matches!(*c as u32, 0x1F000..=0x1FAFF));
    if wanted.is_empty() {
        return (own, emoji);
    }
    // Looking through every installed font takes a while, so once per set of
    // letters.
    type Found = HashMap<(Vec<char>, u16), (Option<PathBuf>, Vec<char>)>;
    static FOUND: Mutex<Option<Found>> = Mutex::new(None);
    let want = font(w).weight;
    let want = match want {
        Weight::Normal => 400u16,
        Weight::Semibold => 600,
        _ => 700,
    };
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let (path, mut lacks) = found.get_or_insert_default().entry((wanted, want)).or_insert_with_key(|(wanted, _)| installed_font(wanted, want)).clone();
    lacks.extend(emoji);
    (path.map_or(own, TitleFont::File), lacks)
}

/// The installed font that draws the most of `wanted` (and plain letters),
/// and what it still lacks.
fn installed_font(wanted: &[char], weight: u16) -> (Option<PathBuf>, Vec<char>) {
    let mut fonts = font_system().write().expect("font system");
    let db = fonts.raw().db();
    let mut faces: Vec<_> = db
        .faces()
        .filter_map(|f| match &f.source {
            fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) if f.index == 0 && f.style == fontdb::Style::Normal && f.stretch == fontdb::Stretch::Normal && !f.monospaced => Some((f, p.clone())),
            _ => None,
        })
        .collect();
    // Plain sans fonts first, then the nearest weight.
    faces.sort_by_key(|(f, _)| (!f.families.iter().any(|(n, _)| n.contains("Sans")), f.weight.0.abs_diff(weight)));
    let mut best: (Option<PathBuf>, Vec<char>) = (None, wanted.to_vec());
    for (f, path) in faces {
        let still = db
            .with_face_data(f.id, |data, i| {
                let face = ttf_parser::Face::parse(data, i).ok()?;
                "Az09".chars().all(|c| draws(&face, c)).then(|| wanted.iter().copied().filter(|c| !draws(&face, *c)).collect::<Vec<char>>())
            })
            .flatten();
        if let Some(still) = still.filter(|s| s.len() < best.1.len()) {
            best = (Some(path), still);
            if best.1.is_empty() {
                break;
            }
        }
    }
    best
}

/// Width of a line set in a font file, in letter sizes.
fn width_in(path: &std::path::Path, line: &str) -> Option<f32> {
    let data = std::fs::read(path).ok()?;
    let face = ttf_parser::Face::parse(&data, 0).ok()?;
    let sum: u32 = line.chars().filter_map(|c| face.glyph_hor_advance(face.glyph_index(c)?)).map(u32::from).sum();
    Some(sum as f32 / face.units_per_em() as f32)
}

/// Letters of `t` that exports can't draw (colour emoji, mostly).
pub fn undrawable(t: &TextItem) -> String {
    let mut out = String::new();
    for c in t.lines().into_iter().flat_map(|l| export_font(l, t.weight).1) {
        if !out.contains(c) {
            out.push(c);
        }
    }
    out
}

/// The timeline's texts as the exporter needs them.
pub fn for_export(tl: &Timeline) -> Vec<Title> {
    tl.texts
        .iter()
        .map(|t| Title {
            lines: t
                .lines()
                .into_iter()
                .map(|l| {
                    let (font, lacks) = export_font(l, t.weight);
                    let text: String = l.chars().filter(|c| !lacks.contains(c) && !unseen(*c)).collect();
                    let set = match &font {
                        TitleFont::File(p) => width_in(p, &text),
                        TitleFont::Own(..) => None,
                    };
                    TitleLine { width: set.unwrap_or_else(|| width(&text, t.weight)), text, font }
                })
                .collect(),
        })
        .collect()
}

fn color(rgb: u32) -> Color {
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Where a text's lines are in a picture `pic`: the middle and the size,
/// without padding.
fn block(t: &TextItem, pic: Rectangle) -> Rectangle {
    let size = t.size * pic.height;
    let lines = t.lines();
    let w = lines.iter().map(|l| width(l, t.weight)).fold(TextItem::MIN_WIDTH, f32::max) * size;
    let h = lines.len() as f32 * TextItem::LINE * size;
    Rectangle { x: pic.x + t.x * pic.width - w / 2.0, y: pic.y + t.y * pic.height - h / 2.0, width: w, height: h }
}

fn draw_text(frame: &mut Frame, t: &TextItem, pic: Rectangle) {
    let size = t.size * pic.height;
    let b = block(t, pic);
    if t.backing == TextBacking::Box && !t.text.trim().is_empty() {
        let r = b.expand(iced::Padding { left: TextItem::PAD_X * size, right: TextItem::PAD_X * size, top: TextItem::PAD_Y * size, bottom: TextItem::PAD_Y * size });
        if let Some(r) = r.intersection(&pic) {
            frame.fill_rectangle(r.position(), r.size(), Color { a: TextItem::SHADE, ..Color::BLACK });
        }
    }
    for (i, l) in t.lines().into_iter().enumerate().filter(|(_, l)| !l.is_empty()) {
        let line = |dx: f32, color: Color| canvas::Text {
            content: l.to_string(),
            position: Point::new(b.center_x() + dx, b.y + i as f32 * TextItem::LINE * size + dx),
            color,
            size: size.into(),
            line_height: TextItem::LINE.into(),
            font: font(t.weight),
            align_x: iced::widget::text::Alignment::Center,
            align_y: iced::alignment::Vertical::Top,
            shaping: Shaping::Advanced,
            ..canvas::Text::default()
        };
        match t.backing {
            TextBacking::Outline => {
                let stroke = Stroke { line_join: canvas::LineJoin::Round, ..Stroke::default().with_color(Color::BLACK).with_width(2.0 * TextItem::OUTLINE * size) };
                line(0.0, Color::BLACK).draw_with(|path, _| frame.stroke(&path, stroke));
                // Letters without a shape (emoji) are drawn as they are.
                line(0.0, color(t.color)).draw_with(|path, c| frame.fill(&path, c));
                if l.chars().any(|c| c as u32 >= 0x2600) {
                    frame.fill_text(line(0.0, color(t.color)));
                }
            }
            TextBacking::Shadow => {
                frame.fill_text(line(TextItem::SHADOW * size, Color { a: TextItem::SHADE, ..Color::BLACK }));
                frame.fill_text(line(0.0, color(t.color)));
            }
            TextBacking::None | TextBacking::Box => frame.fill_text(line(0.0, color(t.color))),
        }
    }
}

/// The texts over the viewer's picture, to look at and to drag. None when
/// the timeline has none.
pub fn layer(skin: Skin, e: &EditorState) -> Option<El<'_>> {
    if e.timeline.texts.is_empty() {
        return None;
    }
    let (w, h) = e.timeline.output_size();
    Some(Canvas::new(Layer { skin, e, aspect: w as f32 / h.max(1) as f32 }).width(Length::Fill).height(Length::Fill).into())
}

struct Layer<'a> {
    skin: Skin,
    e: &'a EditorState,
    /// Of the exported picture.
    aspect: f32,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    /// Pressed on a text; moves after a few pixels. `grab` is the way from
    /// its middle to the pointer.
    Press { id: u64, from: Point, grab: (f32, f32) },
    Move { id: u64, grab: (f32, f32) },
    /// A corner: the distance from the middle and the size at the start.
    Size { id: u64, far: f32, size: f32, moved: bool },
}

#[derive(Default)]
pub struct State {
    drag: Option<Drag>,
    hover: Option<u64>,
    click: Option<(u64, Instant)>,
}

fn ed(m: EdMsg) -> Message {
    Message::Ed(m)
}

impl Layer<'_> {
    fn picture(&self, b: Size) -> Rectangle {
        let (w, h) = if b.width / b.height.max(1.0) > self.aspect { (b.height * self.aspect, b.height) } else { (b.width, b.width / self.aspect) };
        Rectangle { x: (b.width - w) / 2.0, y: (b.height - h) / 2.0, width: w, height: h }
    }

    /// Texts on screen at the playhead.
    fn shown(&self) -> impl DoubleEndedIterator<Item = &TextItem> {
        // While paused at the very end, what was just showing.
        let t = self.e.playhead.min(self.e.timeline.duration() - 1e-3).max(0.0);
        self.e.timeline.texts.iter().filter(move |x| x.shows_at(t))
    }

    fn frame_of(t: &TextItem, pic: Rectangle) -> Rectangle {
        block(t, pic).expand(FRAME * t.size * pic.height)
    }

    fn corner(&self, pic: Rectangle, p: Point) -> Option<&TextItem> {
        self.shown().find(|t| self.e.selected == Some(t.id) && corners(Self::frame_of(t, pic)).iter().any(|c| (c.x - p.x).abs() <= HANDLE && (c.y - p.y).abs() <= HANDLE))
    }

    fn at(&self, pic: Rectangle, p: Point) -> Option<&TextItem> {
        // The selected one first, then the topmost.
        self.shown().filter(|t| self.e.is_selected(t.id)).chain(self.shown().rev()).find(|t| Self::frame_of(t, pic).contains(p))
    }

    /// Snap a middle at `v` (0 to 1), of something `half` of the picture
    /// big, over `len` pixels.
    fn snap(&self, v: f32, half: f32, len: f32) -> f32 {
        let v = v.clamp(0.0, 1.0);
        if !self.e.snap {
            return v;
        }
        [0.5, MARGIN + half, 1.0 - MARGIN - half].into_iter().filter(|s| ((s - v) * len).abs() <= SNAP).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
    }
}

fn corners(r: Rectangle) -> [Point; 4] {
    [Point::new(r.x, r.y), Point::new(r.x + r.width, r.y), Point::new(r.x, r.y + r.height), Point::new(r.x + r.width, r.y + r.height)]
}

impl canvas::Program<Message> for Layer<'_> {
    type State = State;

    fn update(&self, state: &mut State, event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        let iced::Event::Mouse(event) = event else { return None };
        let pic = self.picture(bounds.size());
        match event {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                if let Some(t) = self.corner(pic, p) {
                    let mid = block(t, pic).center();
                    state.drag = Some(Drag::Size { id: t.id, far: mid.distance(p).max(1.0), size: t.size, moved: false });
                    return Some(Action::capture());
                }
                let Some(t) = self.at(pic, p) else {
                    let on_text = self.e.selection.iter().any(|id| self.e.timeline.text(*id).is_some());
                    return on_text.then(|| Action::publish(ed(EdMsg::Select(None))).and_capture());
                };
                let twice = state.click.take().is_some_and(|(id, at)| id == t.id && at.elapsed() < Duration::from_millis(400));
                if twice {
                    return Some(Action::publish(ed(EdMsg::EditText(t.id))).and_capture());
                }
                state.click = Some((t.id, Instant::now()));
                let mid = block(t, pic).center();
                state.drag = Some(Drag::Press { id: t.id, from: p, grab: (p.x - mid.x, p.y - mid.y) });
                Some(Action::publish(ed(EdMsg::Select(Some(t.id)))).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Right) => {
                let t = self.at(pic, cursor.position_in(bounds)?)?;
                let mut msgs = vec![ed(EdMsg::Focus(t.id)), Message::OpenMenu(crate::views::menu::MenuTarget::EditorText(t.id), cursor.position()?)];
                if matches!(state.drag.take(), Some(Drag::Move { .. } | Drag::Size { moved: true, .. })) {
                    msgs.insert(0, ed(EdMsg::DragEnd));
                }
                Some(Action::publish(Message::Batch(msgs)).and_capture())
            }
            mouse::Event::CursorMoved { .. } => {
                let Some(drag) = state.drag else {
                    let over = cursor.position_in(bounds).and_then(|p| self.at(pic, p)).map(|t| t.id);
                    return (std::mem::replace(&mut state.hover, over) != over).then(Action::request_redraw);
                };
                let p = cursor.position()?;
                let p = Point::new(p.x - bounds.x, p.y - bounds.y);
                let msg = match drag {
                    Drag::Press { id, from, grab } => {
                        if from.distance(p) < 4.0 {
                            return None;
                        }
                        state.drag = Some(Drag::Move { id, grab });
                        EdMsg::Checkpoint
                    }
                    Drag::Move { id, grab } => {
                        let b = block(self.e.timeline.text(id)?, pic);
                        let x = self.snap((p.x - grab.0 - pic.x) / pic.width, b.width / pic.width / 2.0, pic.width);
                        let y = self.snap((p.y - grab.1 - pic.y) / pic.height, b.height / pic.height / 2.0, pic.height);
                        EdMsg::TextPlace(id, x, y)
                    }
                    Drag::Size { id, far, size, moved } => {
                        state.drag = Some(Drag::Size { id, far, size, moved: true });
                        if moved {
                            let mid = block(self.e.timeline.text(id)?, pic).center();
                            EdMsg::TextScale(id, size * mid.distance(p) / far)
                        } else {
                            EdMsg::Checkpoint
                        }
                    }
                };
                Some(Action::publish(ed(msg)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => match state.drag.take()? {
                Drag::Move { .. } | Drag::Size { moved: true, .. } => Some(Action::publish(ed(EdMsg::DragEnd)).and_capture()),
                _ => Some(Action::capture()),
            },
            mouse::Event::CursorLeft => {
                state.hover = None;
                Some(Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &State, renderer: &Renderer, _theme: &Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let pic = self.picture(bounds.size());
        for t in self.shown() {
            draw_text(&mut frame, t, pic);
        }
        let skin = self.skin;
        for t in self.shown() {
            let selected = self.e.is_selected(t.id);
            if !selected && (state.hover != Some(t.id) || self.e.is_playing()) {
                continue;
            }
            let r = Self::frame_of(t, pic);
            // A dark line under the accent, so it shows on any footage.
            frame.stroke_rectangle(r.position(), r.size(), Stroke::default().with_color(Color { a: 0.45, ..Color::BLACK }).with_width(3.0));
            frame.stroke_rectangle(r.position(), r.size(), Stroke::default().with_color(skin.soft(skin.accent, if selected { 1.0 } else { 0.6 })).with_width(1.5));
            if self.e.selected == Some(t.id) {
                for c in corners(r) {
                    let dot = Path::circle(c, 5.0);
                    frame.fill(&dot, Color::WHITE);
                    frame.stroke(&dot, Stroke::default().with_color(skin.accent).with_width(2.0));
                }
            }
            // Guides while it sits in the middle.
            if matches!(state.drag, Some(Drag::Move { id, .. }) if id == t.id) {
                let guide = Stroke::default().with_color(skin.accent).with_width(1.0);
                if (t.x - 0.5).abs() < 1e-4 {
                    frame.stroke(&Path::line(Point::new(pic.center_x(), pic.y), Point::new(pic.center_x(), pic.y + pic.height)), guide);
                }
                if (t.y - 0.5).abs() < 1e-4 {
                    frame.stroke(&Path::line(Point::new(pic.x, pic.center_y()), Point::new(pic.x + pic.width, pic.center_y())), guide);
                }
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(&self, state: &State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        match state.drag {
            Some(Drag::Size { .. }) => return mouse::Interaction::ResizingDiagonallyDown,
            Some(_) => return mouse::Interaction::Grabbing,
            None => {}
        }
        let Some(p) = cursor.position_in(bounds) else { return mouse::Interaction::default() };
        let pic = self.picture(bounds.size());
        if let Some(t) = self.corner(pic, p) {
            let mid = block(t, pic).center();
            return if (p.x > mid.x) == (p.y > mid.y) { mouse::Interaction::ResizingDiagonallyDown } else { mouse::Interaction::ResizingDiagonallyUp };
        }
        if self.at(pic, p).is_some() { mouse::Interaction::Grab } else { mouse::Interaction::default() }
    }
}
