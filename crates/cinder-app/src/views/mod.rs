//! Views. `root` lays out the sidebar, the active page and the toast layer.
//! The shared building blocks of the design system live here too, so every
//! page is assembled from the same parts.

mod about;
mod audio;
mod editor;
mod home;
mod library;
pub mod menu;
pub mod meter;
mod settings;

use crate::app::{Cinder, Message, Tab, Toast, ToastKind};
use crate::icons::Icon;
use crate::style::{mix, Skin, Type};
use crate::widgets::{pill_track, pressable, switch as anim_switch};
use cinder_core::brand::{APP_NAME, APP_SUBTITLE};
use cinder_core::theme::Corner;
use cinder_engine::RecordingState;
use iced::font::Weight;
use iced::widget::{column, container, row, space, stack, svg, text, Column, Row};
use iced::{Alignment, Border, Color, Element, Length, Padding, Shadow};

pub type El<'a> = Element<'a, Message>;

/// The Library's file name field, focused by "Rename…" in context menus.
pub const RENAME_INPUT: &str = "library-rename";
pub const SEARCH_INPUT: &str = "library-search";

pub fn about_version() -> &'static str {
    about::VERSION
}
pub fn about_hash() -> &'static str {
    about::GIT_HASH
}
pub fn about_date() -> &'static str {
    about::BUILD_DATE
}

/// Below this window width the sidebar shows icons only.
pub const COMPACT_BELOW: f32 = 1060.0;

pub fn root(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let content: El<'_> = match app.tab {
        Tab::Home => home::view(app),
        Tab::Library => library::view(app),
        Tab::Editor => editor::view(app),
        Tab::Audio => audio::view(app),
        Tab::Settings => settings::view(app),
        Tab::About => about::view(app),
    };
    // Page transition: the new page rises a few pixels as a veil fades off it.
    let t = app.page_anim.interpolate(0.0, 1.0, app.now);
    let rise = (1.0 - t) * 10.0;
    let page = container(content)
        .padding(Padding { top: skin.sp(3.0) + rise, bottom: (skin.sp(3.0) - rise).max(0.0), left: skin.sp(3.5), right: skin.sp(3.5) })
        .width(Length::Fill)
        .height(Length::Fill);
    let veil = container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(skin.fill(Color { a: (1.0 - t) * 0.85, ..skin.bg }, 0.0));
    let page: El<'_> = if t < 0.999 { stack![page, veil].into() } else { page.into() };

    let body: El<'_> = if app.config.appearance.sidebar_right { row![page, sidebar(app)].into() } else { row![sidebar(app), page].into() };
    let window = container(body).width(Length::Fill).height(Length::Fill).style(skin.window());
    let mut layers = stack![window, toasts(app)];
    if let Some(picker) = settings::app_picker_layer(app) {
        layers = layers.push(picker);
    }
    if let Some(menu) = menu::layer(app) {
        layers = layers.push(menu);
    }
    layers.into()
}

// ---- sidebar ---------------------------------------------------------------------

const NAV_H: f32 = 38.0;

fn sidebar(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let compact = app.window_width < COMPACT_BELOW;

    let brand: El<'_> = if compact {
        container(brand_glyph(30.0)).width(Length::Fill).align_x(Alignment::Center).into()
    } else {
        row![brand_glyph(30.0), wordmark(skin, 1.0)].spacing(10).align_y(Alignment::Center).into()
    };

    let nav_item = |tab: Tab| -> El<'_> {
        let selected = app.tab == tab;
        let color = if selected { skin.text } else { skin.muted };
        let content: El<'_> = if compact {
            container(icon(tab.icon(), 18.0, color)).width(Length::Fill).align_x(Alignment::Center).into()
        } else {
            row![icon(tab.icon(), 17.0, if selected { skin.accent } else { color }), text(tab.label()).size(skin.type_size(Type::Label)).font(skin.type_font(Type::Label))]
                .spacing(12)
                .align_y(Alignment::Center)
                .into()
        };
        pressable(container(content).height(Length::Fill).align_y(Alignment::Center))
            .on_press(Message::SelectTab(tab))
            .selected(selected)
            .padding([0.0, if compact { 0.0 } else { 12.0 }])
            .height(NAV_H)
            .width(Length::Fill)
            .speed(skin.motion)
            .style(skin.nav_i())
            .into()
    };

    let pill_bg = mix(skin.surface, skin.text, if skin.dark { 0.06 } else { 0.0 });
    let pill_border = Border { color: skin.hairline(), width: 1.0, radius: skin.radius.into() };
    let pill_shadow = Shadow { color: Color { a: if skin.dark { 0.3 } else { 0.08 }, ..Color::BLACK }, offset: iced::Vector::new(0.0, 1.0), blur_radius: 4.0 };

    let main_index = Tab::MAIN.iter().position(|t| *t == app.tab);
    let main_nav = pill_track(Column::with_children(Tab::MAIN.iter().map(|&t| nav_item(t))).spacing(2), main_index)
        .background(pill_bg)
        .border(pill_border)
        .shadow(pill_shadow)
        .speed(skin.motion);
    let about_nav = pill_track(Column::with_children([nav_item(Tab::About)]), (app.tab == Tab::About).then_some(0))
        .background(pill_bg)
        .border(pill_border)
        .shadow(pill_shadow)
        .speed(skin.motion);

    let column = column![
        brand,
        space::vertical().height(skin.sp(2.5)),
        main_nav,
        space::vertical(),
        status_card(app, compact),
        about_nav,
    ]
    .spacing(skin.sp(1.0));

    container(column)
        .padding(Padding { top: skin.sp(2.5), bottom: skin.sp(2.0), left: skin.sp(1.5), right: skin.sp(1.5) })
        .width(if compact { 76.0 } else { 232.0 })
        .height(Length::Fill)
        .style(skin.sidebar())
        .into()
}

/// The live status at the foot of the sidebar: what Cinder is doing right now.
fn status_card(app: &Cinder, compact: bool) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let (color, title, detail) = status_line(app);
    let pulse = if s.recording == RecordingState::Recording { 0.55 + 0.45 * crate::app::pulse(app.now) } else { 1.0 };
    let dot = status_dot(skin, Color { a: pulse, ..color }, 8.0);
    if compact {
        return container(dot).width(Length::Fill).align_x(Alignment::Center).padding([skin.sp(1.0), 0.0]).into();
    }
    let progress = if s.recording == RecordingState::Idle && s.replay_enabled && !s.buffer_target.is_zero() {
        Some(crate::app::buffer_shown(s).as_secs_f32() / s.buffer_target.as_secs_f32())
    } else {
        None
    };
    let mut col = column![
        row![dot, text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))].spacing(8).align_y(Alignment::Center),
        text(detail).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
    ]
    .spacing(4);
    if let Some(p) = progress {
        col = col.push(progress_bar(skin, p, 3.0));
    }
    container(col).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()).into()
}

/// (colour, headline, detail) describing the engine state.
pub fn status_line(app: &Cinder) -> (Color, String, String) {
    let skin = app.skin;
    let s = &app.status;
    use crate::app::fmt_duration;
    match s.recording {
        RecordingState::Recording => (
            skin.recording,
            format!("Recording {}", fmt_duration(s.recording_elapsed)),
            if s.auto_session { s.game.clone().map(|g| format!("{g} session")).unwrap_or_else(|| "Auto session".into()) } else { "Manual recording".into() },
        ),
        RecordingState::Paused => (skin.warning, format!("Paused at {}", fmt_duration(s.recording_elapsed)), "Recording on hold".into()),
        RecordingState::Idle if s.replay_enabled && s.backend.is_empty() => (skin.muted, "Starting".into(), "Waiting for the screen".into()),
        RecordingState::Idle if s.replay_enabled => (
            skin.success,
            if s.buffer_full { "Replay ready".into() } else { "Filling buffer".into() },
            if s.buffer_full {
                format!("Last {} always kept", fmt_duration(s.buffer_target))
            } else {
                format!("{} of {} kept", fmt_duration(crate::app::buffer_shown(s)), fmt_duration(s.buffer_target))
            },
        ),
        RecordingState::Idle => (skin.muted, "Replay off".into(), "Nothing is being captured".into()),
    }
}

// ---- brand --------------------------------------------------------------------------

pub fn brand_glyph<'a>(size: f32) -> El<'a> {
    static GLYPH: std::sync::LazyLock<svg::Handle> =
        std::sync::LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../../assets/brand/cinder-glyph.svg").as_slice()));
    svg(GLYPH.clone()).width(size).height(size * 160.0 / 180.0).into()
}

/// "Cinder" over a tracked, understated "CAPTURE".
pub fn wordmark<'a>(skin: Skin, scale: f32) -> El<'a> {
    static CAPTURE: std::sync::LazyLock<svg::Handle> =
        std::sync::LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../../assets/brand/capture-wordmark.svg").as_slice()));
    let _ = APP_SUBTITLE;
    let h = 7.0 * scale;
    column![
        text(APP_NAME).size(19.0 * scale).font(skin.weight(Weight::Semibold)).line_height(1.0),
        svg(CAPTURE.clone()).height(h).width(h * 653.0 / 74.0).style(Skin::icon_tint(Color { a: 0.75, ..skin.muted })),
    ]
    .spacing(4.0 * scale)
    .into()
}

// ---- toasts ---------------------------------------------------------------------------

fn toasts(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let corner = app.config.appearance.toast_corner;
    let list = Column::with_children(app.toasts.iter().map(|t| toast(app, t))).spacing(skin.sp(1.0)).width(360);
    let (ax, ay) = match corner {
        Corner::TopLeft => (Alignment::Start, Alignment::Start),
        Corner::TopRight => (Alignment::End, Alignment::Start),
        Corner::BottomLeft => (Alignment::Start, Alignment::End),
        Corner::BottomRight => (Alignment::End, Alignment::End),
    };
    container(list).padding(skin.sp(3.0)).width(Length::Fill).height(Length::Fill).align_x(ax).align_y(ay).into()
}

fn toast<'a>(app: &'a Cinder, t: &'a Toast) -> El<'a> {
    let skin = app.skin;
    let now = app.now;
    let alpha = t.visible.interpolate(0.0, 1.0, now);
    let (accent, glyph) = match t.kind {
        ToastKind::Clip => (skin.accent, Icon::CircleCheck),
        ToastKind::Recording => (skin.recording, Icon::Video),
        ToastKind::Screenshot => (skin.success, Icon::Camera),
        ToastKind::Info => (skin.muted, Icon::Info),
        ToastKind::Error => (skin.warning, Icon::CircleAlert),
    };
    let fade = |c: Color| Color { a: c.a * alpha, ..c };
    let remaining = 1.0 - (now.duration_since(t.born).as_secs_f32() / Toast::LIFETIME.as_secs_f32()).clamp(0.0, 1.0);

    let mut actions = Row::new().spacing(4);
    if let Some(path) = &t.path {
        actions = actions
            .push(button(skin, Kind::Quiet, Some(Icon::Play), "Open", Some(Message::OpenPath(path.clone())), Size::Sm))
            .push(button(skin, Kind::Quiet, Some(Icon::FolderOpen), "Show", Some(Message::Reveal(path.clone())), Size::Sm));
    }
    let badge = container(icon(glyph, 16.0, fade(accent))).padding(8).style(skin.fill(fade(Color { a: 0.14, ..accent }), skin.radius));
    let close = pressable(icon(Icon::X, 14.0, fade(skin.muted))).on_press(Message::DismissToast(t.id)).padding(4).style(skin.ghost_i());
    let body = column![
        row![
            badge,
            column![
                text(&t.title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).style(Skin::colored(fade(skin.text))),
                text(&t.body).size(skin.type_size(Type::Caption)).style(Skin::colored(fade(skin.muted))),
            ]
            .spacing(2)
            .width(Length::Fill),
            close,
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        actions,
        progress_bar_colored(skin, remaining, fade(accent), fade(skin.wash(0.06)), 2.0),
    ]
    .spacing(10);

    let slide = (1.0 - alpha) * 28.0;
    container(container(body).padding(skin.sp(1.5)).width(Length::Fill).style(skin.toast(alpha))).padding(Padding { left: slide, ..Padding::ZERO }).into()
}

// ---- the parts every page uses ----------------------------------------------------------

pub fn icon<'a>(which: Icon, size: f32, color: Color) -> El<'a> {
    svg(which.handle()).width(size).height(size).style(Skin::icon_tint(color)).into()
}

pub fn status_dot<'a>(skin: Skin, color: Color, size: f32) -> El<'a> {
    container(space::horizontal().width(size).height(size)).style(skin.fill(color, size / 2.0)).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
    Quiet,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Sm,
    Md,
    Lg,
}

/// The one button component: kind sets the visual weight, size the scale.
pub fn button<'a>(skin: Skin, kind: Kind, glyph: Option<Icon>, label: &str, on_press: Option<Message>, size: Size) -> El<'a> {
    let (h, pad, ts, is) = match size {
        Size::Sm => (28.0, 10.0, skin.type_size(Type::Caption) + 0.5, 14.0),
        Size::Md => (skin.control_h(), 14.0, skin.type_size(Type::Label), 16.0),
        Size::Lg => ((skin.control_h() + 8.0).round(), 20.0, skin.type_size(Type::Body) + 0.5, 18.0),
    };
    let fg = match kind {
        Kind::Primary => skin.on_accent,
        Kind::Danger => Color::WHITE,
        Kind::Ghost => skin.muted,
        _ => skin.text,
    };
    let fg = if on_press.is_none() { Color { a: 0.45, ..fg } } else { fg };
    let mut content = Row::new().spacing(8).align_y(Alignment::Center);
    if let Some(g) = glyph {
        content = content.push(icon(g, is, fg));
    }
    if !label.is_empty() {
        content = content.push(text(label.to_string()).size(ts).font(skin.weight(Weight::Medium)));
    }
    let style: Box<dyn Fn(crate::widgets::Interaction) -> iced::widget::button::Style> = match kind {
        Kind::Primary => Box::new(skin.primary_i()),
        Kind::Secondary => Box::new(skin.secondary_i()),
        Kind::Ghost => Box::new(skin.ghost_i()),
        Kind::Quiet => Box::new(skin.quiet_i()),
        Kind::Danger => Box::new(skin.danger_i()),
    };
    let pad_x = if label.is_empty() { (h - is) / 2.0 } else { pad };
    pressable(container(content).height(Length::Fill).align_y(Alignment::Center))
        .on_press_maybe(on_press)
        .padding([0.0, pad_x])
        .height(h)
        .speed(skin.motion)
        .style(style)
        .into()
}

/// Square icon-only button.
pub fn icon_button<'a>(skin: Skin, glyph: Icon, on_press: Option<Message>) -> El<'a> {
    button(skin, Kind::Quiet, Some(glyph), "", on_press, Size::Sm)
}

/// Legacy helper kept for small secondary actions.
pub fn small_button<'a>(skin: Skin, label: &'a str, msg: Message) -> El<'a> {
    button(skin, Kind::Secondary, None, label, Some(msg), Size::Sm)
}

pub fn overline<'a>(skin: Skin, label: &str) -> El<'a> {
    text(label.to_uppercase())
        .size(skin.type_size(Type::Overline))
        .font(skin.weight(Weight::Semibold))
        .style(skin.faint_text())
        .into()
}

/// Page header: title, a live subtitle, and the page's actions on the right.
pub fn page_header<'a>(skin: Skin, title: &'a str, subtitle: impl Into<El<'a>>, actions: Vec<El<'a>>) -> El<'a> {
    row![
        column![text(title).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).line_height(1.1), subtitle.into()].spacing(4).width(Length::Fill),
        Row::with_children(actions).spacing(8).align_y(Alignment::Center),
    ]
    .align_y(Alignment::Center)
    .spacing(skin.sp(2.0))
    .into()
}

pub fn subtitle<'a>(skin: Skin, s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()).into()
}

/// A card: the main grouping surface.
pub fn card<'a>(skin: Skin, content: impl Into<El<'a>>) -> El<'a> {
    container(content).padding(skin.sp(2.25)).width(Length::Fill).style(skin.card()).into()
}

/// A card with a heading row (optional trailing controls) and content.
pub fn card_titled<'a>(skin: Skin, title: &'a str, trailing: Option<El<'a>>, content: impl Into<El<'a>>) -> El<'a> {
    let mut head = Row::new().push(text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill)).align_y(Alignment::Center);
    if let Some(t) = trailing {
        head = head.push(t);
    }
    card(skin, column![head, content.into()].spacing(skin.sp(2.0)))
}

/// Settings-style section: a titled card of rows separated by hairlines.
pub fn section<'a>(skin: Skin, title: &'a str, content: impl Into<El<'a>>) -> El<'a> {
    card_titled(skin, title, None, content)
}

/// One setting: label and hint on the left, the control on the right.
pub fn setting<'a>(skin: Skin, label: &'a str, hint: &'a str, control: impl Into<El<'a>>) -> El<'a> {
    let mut left = column![text(label).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium))].spacing(3).width(Length::Fill);
    if !hint.is_empty() {
        left = left.push(text(hint).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    row![left, control.into()].spacing(skin.sp(3.0)).align_y(Alignment::Center).into()
}

/// Stack setting rows with hairline dividers between them.
pub fn rows<'a>(skin: Skin, items: Vec<El<'a>>) -> El<'a> {
    let n = items.len();
    let mut col = Column::new().spacing(skin.sp(1.5));
    for (i, it) in items.into_iter().enumerate() {
        col = col.push(it);
        if i + 1 < n {
            col = col.push(divider(skin));
        }
    }
    col.into()
}

pub fn divider<'a>(skin: Skin) -> El<'a> {
    container(space::horizontal().height(1)).width(Length::Fill).style(skin.fill(skin.hairline(), 0.0)).into()
}

pub fn switch<'a>(skin: Skin, value: bool, on: impl Fn(bool) -> Message + 'a) -> El<'a> {
    let off = if skin.dark { mix(skin.raised, skin.text, 0.12) } else { mix(skin.raised, skin.text, 0.18) };
    anim_switch(value, skin.accent, off, Color::WHITE).on_toggle(on).speed(skin.motion).into()
}

/// A segmented control with a sliding selection pill.
pub fn segmented<'a, T: Copy + PartialEq + 'a>(skin: Skin, options: &[(T, &'a str)], selected: T, on: impl Fn(T) -> Message + 'a) -> El<'a> {
    let index = options.iter().position(|(v, _)| *v == selected);
    let items = Row::with_children(options.iter().map(|&(v, label)| {
        pressable(text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)))
            .on_press(on(v))
            .selected(v == selected)
            .padding([6.0, 14.0])
            .speed(skin.motion)
            .style(skin.segment_i())
            .into()
    }))
    .spacing(2);
    let track = pill_track(items, index)
        .background(if skin.dark { mix(skin.raised, skin.text, 0.08) } else { Color::WHITE })
        .border(Border { color: skin.hairline(), width: 1.0, radius: skin.r_sm().into() })
        .shadow(Shadow { color: Color { a: 0.25, ..Color::BLACK }, offset: iced::Vector::new(0.0, 1.0), blur_radius: 3.0 })
        .speed(skin.motion);
    container(track).padding(3).style(skin.well()).into()
}

/// Filter chips with an animated selection.
pub fn chip<'a>(skin: Skin, label: String, count: Option<usize>, selected: bool, msg: Message) -> El<'a> {
    let mut r = Row::new().spacing(6).align_y(Alignment::Center).push(text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)));
    if let Some(n) = count {
        r = r.push(text(n.to_string()).size(skin.type_size(Type::Caption)).style(skin.faint_text()));
    }
    pressable(r).on_press(msg).selected(selected).padding([5.0, 12.0]).speed(skin.motion).style(skin.chip_i()).into()
}

pub fn badge<'a>(skin: Skin, label: &str, color: Color) -> El<'a> {
    container(text(label.to_string()).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold)))
        .padding([2, 8])
        .style(skin.badge(color))
        .into()
}

pub fn progress_bar<'a>(skin: Skin, fraction: f32, height: f32) -> El<'a> {
    let f = (fraction.clamp(0.0, 1.0) * 1000.0) as u16;
    let mut r = Row::new().height(height).width(Length::Fill);
    if f > 0 {
        r = r.push(container(space::horizontal()).width(Length::FillPortion(f)).height(Length::Fill).style(skin.accent_fill(height / 2.0)));
    }
    if f < 1000 {
        r = r.push(space::horizontal().width(Length::FillPortion(1000 - f)));
    }
    container(r).width(Length::Fill).style(skin.fill(skin.wash(0.08), height / 2.0)).into()
}

pub fn progress_bar_colored<'a>(skin: Skin, fraction: f32, fg: Color, bg: Color, height: f32) -> El<'a> {
    portion_bar(skin, fraction, fg, bg, height)
}

pub fn portion_bar<'a>(skin: Skin, fraction: f32, fg: Color, bg: Color, height: f32) -> El<'a> {
    let f = (fraction.clamp(0.0, 1.0) * 1000.0) as u16;
    let mut r = Row::new().height(height).width(Length::Fill);
    if f > 0 {
        r = r.push(container(space::horizontal()).width(Length::FillPortion(f)).height(Length::Fill).style(skin.fill(fg, height / 2.0)));
    }
    if f < 1000 {
        r = r.push(space::horizontal().width(Length::FillPortion(1000 - f)));
    }
    container(r).width(Length::Fill).style(skin.fill(bg, height / 2.0)).into()
}

/// An audio meter row (see [`meter::meter`]).
pub fn meter<'a>(skin: Skin, label: &'a str, m: &crate::app::Meter, enabled: bool) -> El<'a> {
    meter::meter(skin, label, m, enabled, None)
}

/// A collapsible "Advanced" drawer. Content height animates open and closed.
pub fn drawer<'a>(app: &'a Cinder, which: crate::app::Drawer, title: &'a str, content: impl Into<El<'a>>) -> El<'a> {
    let skin = app.skin;
    let progress = app.drawer_progress(which);
    let open = app.drawer_open(which);
    let header = pressable(
        row![
            icon(Icon::SlidersHorizontal, 16.0, skin.accent),
            text(title).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
            space::horizontal(),
            badge(skin, "ADVANCED", skin.accent),
            icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 16.0, skin.muted),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(Message::ToggleDrawer(which))
    .padding([12.0, 16.0])
    .width(Length::Fill)
    .speed(skin.motion)
    .style(skin.row_i());

    let mut col = column![header].spacing(0);
    if progress > 0.001 {
        col = col.push(container(container(content).padding(Padding { top: skin.sp(0.5), bottom: skin.sp(2.0), left: skin.sp(2.0), right: skin.sp(2.0) })).max_height(1600.0 * progress).clip(true));
    }
    container(col).width(Length::Fill).style(skin.card()).into()
}

/// Muted empty state with an icon.
pub fn empty_state<'a>(skin: Skin, glyph: Icon, title: &'a str, body: &'a str, action: Option<El<'a>>) -> El<'a> {
    let mut col = column![
        container(icon(glyph, 24.0, skin.accent)).padding(14).style(skin.fill(skin.soft(skin.accent, 0.12), 999.0)),
        text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
        text(body).size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()).align_x(Alignment::Center),
    ]
    .spacing(skin.sp(1.0))
    .align_x(Alignment::Center)
    .max_width(420);
    if let Some(a) = action {
        col = col.push(space::vertical().height(4)).push(a);
    }
    container(col).width(Length::Fill).padding(skin.sp(5.0)).align_x(Alignment::Center).into()
}

/// A control with a tooltip: what it does, and its key.
pub fn tooltip_key<'a>(skin: Skin, control: El<'a>, what: &'a str, key: &'a str) -> El<'a> {
    use iced::widget::tooltip;
    let body = row![
        text(what).size(skin.type_size(Type::Caption)).font(skin.weight(iced::font::Weight::Medium)),
        container(text(key).size(skin.type_size(Type::Caption) - 0.5).font(skin.mono())).padding([1, 6]).style(skin.raised()),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    tooltip(control, container(body).padding([6, 10]).style(skin.popover()), tooltip::Position::Top).gap(6).into()
}
