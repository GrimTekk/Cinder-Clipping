//! Cinder's dropdown: a button showing the choice, sized to its text, that
//! opens a list right under itself (above, when there is no room below),
//! at least as wide as the button and wide enough for its longest option.
//! It animates like the context menus.

use super::{icon, El};
use crate::app::{Cinder, Message};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use crate::transitions::{self, Shown};
use crate::widgets::pressable;
use iced::font::Weight;
use iced::widget::{column, container, mouse_area, pin, row, scrollable, space, stack, text, Column, Row};
use iced::{Alignment, Color, Length, Rectangle};

/// An open list: where its button is, the options, and which is chosen.
#[derive(Debug, Clone)]
pub struct Choices {
    pub at: Rectangle,
    pub items: Vec<(String, Message)>,
    pub selected: Option<usize>,
    /// A picture before each option; none for a plain list.
    pub marks: Vec<Option<Mark>>,
}

/// What an option is known by: an icon in its colour, or an emoji.
#[derive(Debug, Clone)]
pub enum Mark {
    Icon(Icon, Color),
    Emoji(String),
}

impl Mark {
    pub fn view<'a>(&self) -> El<'a> {
        match self {
            Mark::Icon(i, c) => icon(*i, 16.0, *c),
            Mark::Emoji(e) => container(text(e.clone()).size(14)).center_x(16).into(),
        }
    }
}

const ROW_H: f32 = 32.0;

/// A dropdown showing `label`, offering `items`.
pub fn dropdown<'a>(skin: Skin, label: impl Into<String>, items: Vec<(String, Message)>, selected: Option<usize>) -> El<'a> {
    marked(skin, None, label, items.into_iter().map(|(l, m)| (None, l, m)).collect(), selected)
}

/// [`dropdown`], with a mark for the button and for each option.
pub fn marked<'a>(skin: Skin, mark: Option<Mark>, label: impl Into<String>, items: Vec<(Option<Mark>, String, Message)>, selected: Option<usize>) -> El<'a> {
    let label = label.into();
    let marks: Vec<Option<Mark>> = if items.iter().any(|(m, ..)| m.is_some()) { items.iter().map(|(m, ..)| m.clone()).collect() } else { Vec::new() };
    let items: Vec<(String, Message)> = items.into_iter().map(|(_, l, m)| (l, m)).collect();
    let face = pressable(
        container(
            Row::new().push(mark.map(|m| m.view())).push(row![
                text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(iced::widget::text::Wrapping::None),
                icon(Icon::ChevronDown, 14.0, skin.muted),
            ].spacing(10).align_y(Alignment::Center))
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Noop)
    .padding([0.0, 12.0])
    .height(skin.control_h())
    .speed(skin.motion)
    .style(skin.secondary_i());
    crate::widgets::context_area(face).on_left_rect(move |at| Message::OpenChoices(Choices { at, items: items.clone(), selected, marks: marks.clone() })).into()
}

/// A dropdown over values that print themselves.
pub fn pick<'a, T: std::fmt::Display + Clone + PartialEq + 'a>(skin: Skin, options: &[T], selected: Option<T>, on: impl Fn(T) -> Message + 'a) -> El<'a> {
    let at = selected.as_ref().and_then(|s| options.iter().position(|o| o == s));
    let label = selected.as_ref().map(|s| s.to_string()).unwrap_or_else(|| "Choose…".into());
    dropdown(skin, label, options.iter().map(|o| (o.to_string(), on(o.clone()))).collect(), at)
}

/// The open list, over everything.
pub fn layer(app: &Cinder) -> Option<El<'_>> {
    let Shown { it: c, t, leaving } = app.choices.shown(app.now)?;
    let skin = app.skin;
    let longest = c.items.iter().map(|(l, _)| l.chars().count()).max().unwrap_or(0) as f32;
    let width = (longest * skin.type_size(Type::Label) * 0.58 + if c.marks.is_empty() { 64.0 } else { 90.0 }).max(c.at.width).min(app.window_width - 16.0);
    let shown = (c.items.len() as f32).min(10.0);
    let height = shown * (ROW_H + 2.0) + 12.0;
    let rows = Column::with_children(c.items.iter().enumerate().map(|(i, (label, m))| -> El<'_> {
        let on = c.selected == Some(i);
        let r = Row::new().push(c.marks.get(i).map(|m| m.as_ref().map_or_else(|| space::horizontal().width(16).into(), |m| m.view()))).push(row![
            text(label.clone()).size(skin.type_size(Type::Label)).font(skin.weight(if on { Weight::Semibold } else { Weight::Medium })).wrapping(iced::widget::text::Wrapping::None).width(Length::Fill),
            if on { icon(Icon::Check, 14.0, skin.accent) } else { space::horizontal().width(14).into() },
        ].spacing(10).align_y(Alignment::Center))
        .spacing(10)
        .align_y(Alignment::Center);
        pressable(container(r).height(Length::Fill).align_y(Alignment::Center))
            .on_press(Message::ChoicePick(Box::new(m.clone())))
            .selected(on)
            .padding([0.0, 10.0])
            .height(ROW_H)
            .width(Length::Fill)
            .speed(skin.motion)
            .style(skin.row_i())
            .into()
    }))
    .spacing(2);
    let list: El<'_> = if c.items.len() > 10 { scrollable(rows.padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()).height(height - 12.0).into() } else { rows.into() };
    let margin = 8.0;
    // Under the button, or above it when the window ends first.
    let below = c.at.y + c.at.height + 4.0;
    let y = if below + height + margin > app.window_height { (c.at.y - height - 4.0).min(app.window_height - height - margin).max(margin) } else { below };
    // In line with the button's left edge, or its right one near the window's.
    let x = if c.at.x + width + margin > app.window_width { c.at.x + c.at.width - width } else { c.at.x };
    let x = x.min(app.window_width - width - margin).max(margin);
    let card = container(column![list]).padding(6).width(width);
    let card = transitions::panel(card, t, 6.0, skin);
    let backdrop = mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(move |_: &iced::Theme| iced::widget::container::Style { background: Some(Color::TRANSPARENT.into()), ..Default::default() }))
        .on_press(Message::CloseMenu)
        .on_right_press(Message::CloseMenu);
    Some(transitions::inert(stack![backdrop, pin(card).x(x).y(y)], leaving).into())
}
