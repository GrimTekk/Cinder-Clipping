//! Views. `root` lays out the sidebar, the active page and the toast layer.
//! The shared building blocks of the design system live here too, so every
//! page is assembled from the same parts.

mod about;
pub mod dropdown;
mod audio;
pub mod editor;
mod home;
mod library;
pub mod menu;
pub mod meter;
pub(crate) mod overlay;
mod viewer;
pub mod settings;
pub mod wizard;

use crate::app::{Cinder, Message, Tab, Toast, ToastKind};
use crate::icons::Icon;
use crate::style::{mix, Skin, Type};
use crate::transitions::{self, Shown};
use crate::widgets::{artwork, pill_track, pressable, switch as anim_switch};
use cinder_core::brand::{APP_NAME, APP_SUBTITLE};
use cinder_core::theme::Corner;
use cinder_engine::RecordingState;
use iced::font::Weight;
use iced::widget::{column, container, row, space, stack, svg, text, Column, Row};
use iced::{Alignment, Border, Color, Element, Length, Padding, Shadow};

pub type El<'a> = Element<'a, Message>;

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

pub fn root<'a>(app: &'a Cinder) -> El<'a> {
    let skin = app.skin;
    let content: El<'_> = match app.tab {
        Tab::Home => home::view(app),
        Tab::Clips | Tab::Sessions | Tab::Screenshots | Tab::Library => library::view(app),
        Tab::Editor => editor::view(app),
        Tab::Audio => audio::view(app),
        Tab::Settings => settings::view(app),
        Tab::About => about::view(app),
    };
    // Page transition: the new page rises a few pixels as a veil fades off it.
    let t = app.page_anim.interpolate(0.0, 1.0, app.now);
    let page = container(content)
        .padding(Padding { top: skin.sp(3.0), bottom: skin.sp(3.0), left: skin.sp(3.5), right: 0.0 })
        .width(Length::Fill)
        .height(Length::Fill);
    let page = transitions::reveal(page, t, 10.0, skin.bg);

    let body: El<'_> = if app.config.appearance.sidebar_right { row![page, sidebar(app)].into() } else { row![sidebar(app), page].into() };
    let window = container(body).width(Length::Fill).height(Length::Fill).style(skin.window());
    // Each has its own place, empty or not, so one opening or closing never
    // disturbs what is typed or scrolled in another.
    let slot = |l: Option<El<'a>>| l.unwrap_or_else(|| space::horizontal().width(0).into());
    let layers = stack![
        window,
        slot(library::drag_layer(app)),
        slot(wizard::layer(app)),
        slot(settings::app_picker_layer(app)),
        slot(editor::save_layer(app)),
        slot(folder_layer(app)),
        slot(viewer::layer(app)),
        // Over the popups, which have menus of their own.
        slot(menu::layer(app)),
        slot(library::bulk_layer(app)),
        slot(confirm_layer(app)),
        slot(key_capture_layer(app)),
        // Notices stay readable over any popup.
        toasts(app),
        slot(dropdown::layer(app)),
        slot(boot_layer(app)),
    ];
    crate::widgets::window_root(layers).into()
}

/// The loading screen: the flame breathing over a soft glow and a sliding
/// bar, then the whole screen lifts and fades into the app.
fn boot_layer(app: &Cinder) -> Option<El<'_>> {
    let skin = app.skin;
    let out = if app.booting.is_some() { 0.0 } else { app.anim_progress(crate::app::Anim::Boot) };
    if out >= 0.999 {
        return None;
    }
    let since = app.booting.map(|t| app.now.saturating_duration_since(t).as_secs_f32()).unwrap_or(2.0);
    // Comes in over the first third of a second, breathes, then leaves.
    let arrive = (since / 0.35).clamp(0.0, 1.0);
    let arrive = 1.0 - (1.0 - arrive).powi(3);
    let breath = 0.5 - 0.5 * (since * std::f32::consts::TAU / 1.8).cos();
    let fade = 1.0 - out;
    let glyph_size = 72.0 + 6.0 * breath + 10.0 * out;
    static GLYPH: std::sync::LazyLock<svg::Handle> =
        std::sync::LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../../assets/brand/cinder-glyph.svg").as_slice()));
    let glyph = artwork(GLYPH.clone(), glyph_size.round(), (glyph_size * 160.0 / 180.0).round()).opacity(arrive * fade);
    let glow_r = 150.0 + 24.0 * breath;
    let glow = container(space::horizontal().width(glow_r).height(glow_r)).style(move |_: &iced::Theme| container::Style {
        background: Some(Color { a: (0.10 + 0.06 * breath) * arrive * fade, ..skin.accent }.into()),
        border: Border { radius: (glow_r / 2.0).into(), ..Border::default() },
        shadow: Shadow { color: Color { a: 0.45 * arrive * fade, ..skin.accent }, offset: iced::Vector::ZERO, blur_radius: 80.0 },
        ..Default::default()
    });
    let mark = stack![container(glow).center(glow_r + 40.0), container(glyph).center(glow_r + 40.0)];
    // An indeterminate bar: a short highlight sweeping across a track.
    let w = 180.0;
    let x = ((since * 0.9).fract() * (w + 60.0)) - 60.0;
    let sweep = container(space::horizontal().width(60).height(3)).style(skin.fill(Color { a: fade * arrive, ..skin.accent }, 2.0));
    let track = container(container(sweep).padding(Padding { left: x.max(0.0), ..Padding::ZERO }).width(w).clip(true))
        .width(w)
        .height(3)
        .clip(true)
        .style(skin.fill(Color { a: 0.10 * fade * arrive, ..skin.text }, 2.0));
    let words = column![
        text(APP_NAME).size(skin.type_size(Type::Display)).font(skin.type_font(Type::Title)).style(Skin::colored(Color { a: arrive * fade, ..skin.text })),
        text(if app.booting.is_some() && since > 2.5 { "Waiting for the screen share…" } else { "Getting the replay buffer ready" })
            .size(skin.type_size(Type::Label))
            .style(Skin::colored(Color { a: 0.8 * arrive * fade, ..skin.muted })),
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    let lift = 16.0 * (1.0 - arrive) - 24.0 * out;
    let content = column![mark, words, space::vertical().height(18), track].spacing(8).align_x(Alignment::Center);
    let content = container(content).padding(Padding { top: lift.max(0.0), bottom: (-lift).max(0.0), ..Padding::ZERO });
    let screen = container(content).center(Length::Fill).style(move |_: &iced::Theme| container::Style { background: Some(Color { a: fade, ..skin.bg }.into()), ..Default::default() });
    // Catches clicks only while it is really in the way.
    Some(if out < 0.5 { iced::widget::opaque(screen) } else { screen.into() })
}

/// A dialog in the middle of the window, over a dimmed app. A press beside
/// it is `close`. `(t, leaving)` is how much of it shows (see [`Shown`]).
pub fn modal<'a>(skin: Skin, dialog: impl Into<El<'a>>, (t, leaving): (f32, bool), dim: f32, close: Message) -> El<'a> {
    let backdrop = iced::widget::mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(skin.fill(Color { a: skin.alpha(dim) * t, ..Color::BLACK }, 0.0)))
        .on_press(close)
        .interaction(iced::mouse::Interaction::Idle);
    let dialog = transitions::panel(dialog, t, 14.0, skin);
    transitions::inert(stack![backdrop, container(iced::widget::opaque(dialog)).center(Length::Fill)], leaving).into()
}

/// "New folder" (or editing one): a preview tile, name and emoji, and a row
/// of colours.
fn folder_layer(app: &Cinder) -> Option<El<'_>> {
    let Shown { it: d, t, leaving } = app.new_folder.shown(app.now)?;
    let skin = app.skin;
    let color = hue::SWATCHES[d.color % hue::SWATCHES.len()];
    let tile_inner: El<'_> = if d.emoji.is_empty() { icon(Icon::Folder, 30.0, Color::WHITE) } else { text(d.emoji.clone()).size(30).into() };
    let preview = container(tile_inner).center_x(76).center_y(76).style(move |_: &iced::Theme| container::Style {
        background: Some(iced::Background::Gradient(iced::Gradient::Linear(
            iced::gradient::Linear::new(iced::Radians(2.4)).add_stop(0.0, mix(color, Color::WHITE, 0.12)).add_stop(1.0, mix(color, Color::BLACK, 0.28)),
        ))),
        border: Border { radius: 18.0.into(), ..Border::default() },
        shadow: Shadow { color: Color { a: 0.35, ..color }, offset: iced::Vector::new(0.0, 6.0), blur_radius: 18.0 },
        ..Default::default()
    });
    let label = |s: &'static str| text(s.to_uppercase()).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold)).style(skin.muted_text());
    let name = column![
        label("Name"),
        iced::widget::text_input("Best of, Funny, Ranked…", &d.name)
            .id(iced::widget::Id::new("folder-name"))
            .on_input(|s| Message::NewFolderDraft(Some(s)))
            .on_submit(Message::CreateFolder)
            .padding([10, 12])
            .size(skin.type_size(Type::Body))
            .style(skin.input()),
    ]
    .spacing(6)
    .width(Length::Fill);
    let emoji = column![
        label("Emoji"),
        iced::widget::text_input("Optional", &d.emoji).on_input(Message::FolderEmoji).on_submit(Message::CreateFolder).padding([10, 12]).size(skin.type_size(Type::Body)).width(110).style(skin.input()),
    ]
    .spacing(6);
    let swatches = Row::with_children(hue::SWATCHES.iter().enumerate().map(|(i, &c)| {
        let on = i == d.color % hue::SWATCHES.len();
        pressable(container(space::horizontal().width(28).height(28)).style(move |_: &iced::Theme| container::Style {
            background: Some(c.into()),
            border: Border { radius: 14.0.into(), width: if on { 2.0 } else { 0.0 }, color: Color::WHITE },
            ..Default::default()
        }))
        .on_press(Message::FolderColor(i))
        .selected(on)
        .padding(3.0)
        .speed(skin.motion)
        .style(skin.chip_i())
        .into()
    }))
    .spacing(6)
    .align_y(Alignment::Center);
    let editing = d.editing.is_some();
    let ok = !d.name.trim().is_empty() && (editing || !app.folders.iter().any(|f| f.eq_ignore_ascii_case(d.name.trim())));
    let body = column![
        row![text(if editing { "Edit folder" } else { "New folder" }).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill), icon_button(skin, Icon::X, Some(Message::NewFolderDraft(None)))].align_y(Alignment::Center),
        row![preview, name, emoji].spacing(skin.sp(1.5)).align_y(Alignment::End),
        swatches,
        row![
            space::horizontal(),
            button(skin, Kind::Ghost, None, "Cancel", Some(Message::NewFolderDraft(None)), Size::Md),
            button(skin, Kind::Primary, Some(Icon::Check), if editing { "Save" } else { "Create" }, ok.then_some(Message::CreateFolder), Size::Md),
        ]
        .spacing(8),
    ]
    .spacing(skin.sp(2.0));
    let dialog = container(body).padding(skin.sp(2.5)).width(560);
    Some(modal(skin, dialog, (t, leaving), 0.5, Message::NewFolderDraft(None)))
}

/// Big keycaps for the shortcut popup.
fn big_caps<'a>(skin: Skin, keys: &[String], waiting: bool) -> El<'a> {
    let cap = move |k: String, ghost: bool| -> El<'a> {
        container(text(k).size(22).font(skin.weight(iced::font::Weight::Semibold)).style(Skin::colored(if ghost { skin.muted } else { skin.text })))
            .padding([12, 18])
            .style(move |_| iced::widget::container::Style {
                background: Some(if ghost { skin.soft(skin.text, 0.03).into() } else { mix(skin.raised, skin.text, 0.07).into() }),
                border: iced::Border { color: if ghost { skin.soft(skin.muted, 0.35) } else { skin.hairline() }, width: 1.0, radius: (skin.r_sm() + 2.0).into() },
                shadow: iced::Shadow { color: Color { a: if ghost { 0.0 } else { 0.4 }, ..Color::BLACK }, offset: iced::Vector::new(0.0, 3.0), blur_radius: 0.0 },
                ..Default::default()
            })
            .into()
    };
    let plus = || -> El<'a> { text("+").size(18).style(skin.muted_text()).into() };
    let mut r = Row::new().spacing(10).align_y(Alignment::Center);
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            r = r.push(plus());
        }
        r = r.push(cap(k.clone(), false));
    }
    if waiting {
        if !keys.is_empty() {
            r = r.push(plus());
        }
        r = r.push(cap("…".into(), true));
    }
    r.into()
}

/// "Press the new keys": the shortcut popup.
fn key_capture_layer(app: &Cinder) -> Option<El<'_>> {
    let Shown { it: k, t, leaving } = app.key_capture.shown(app.now)?;
    let skin = app.skin;
    let held: Vec<String> = [(k.held.control(), "Ctrl"), (k.held.alt(), "Alt"), (k.held.shift(), "Shift"), (k.held.logo(), "Super")]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, n)| n.to_string())
        .collect();
    let (keys, waiting) = match &k.combo {
        Some(c) => (c.split('+').map(str::to_string).collect::<Vec<_>>(), false),
        None => (held, true),
    };
    let prompt = if k.combo.is_some() {
        "Press Enter to keep it, or try other keys."
    } else if keys.is_empty() {
        "Hold Ctrl, Alt, Shift or Super, then press a key."
    } else {
        "Now press the key that goes with them."
    };
    let current = k.target.get(&app.config);
    let mut body = column![
        row![
            container(icon(Icon::Keyboard, 18.0, hue::ORANGE)).padding(9).style(skin.fill(skin.soft(hue::ORANGE, 0.16), 20.0)),
            column![
                text("Change shortcut").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
                text(k.target.label(&app.config)).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        container(big_caps(skin, &keys, waiting)).center_x(Length::Fill).padding([skin.sp(3.0), 0.0]).style(skin.well()),
        text(prompt).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill).align_x(Alignment::Center),
    ]
    .spacing(skin.sp(1.75));
    if let Some(n) = &k.note {
        body = body.push(text(n.clone()).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)).width(Length::Fill).align_x(Alignment::Center));
    }
    let was: El<'_> = if current.trim().is_empty() {
        text("Not set now").size(skin.type_size(Type::Caption)).style(skin.faint_text()).into()
    } else {
        row![text("Now").size(skin.type_size(Type::Caption)).style(skin.faint_text()), settings::keycaps(skin, &current, 1.0)].spacing(8).align_y(Alignment::Center).into()
    };
    body = body.push(
        row![
            was,
            space::horizontal(),
            button(skin, Kind::Ghost, None, "Unset", (!current.trim().is_empty()).then_some(Message::KeyCaptureClear), Size::Md),
            button(skin, Kind::Ghost, None, "Cancel", Some(Message::KeyCaptureCancel), Size::Md),
            button(skin, Kind::Primary, Some(Icon::Check), "Save", k.combo.as_ref().map(|_| Message::KeyCaptureSave), Size::Md),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    let dialog = container(body).padding(skin.sp(2.5)).width(500);
    Some(modal(skin, dialog, (t, leaving), 0.5, Message::KeyCaptureCancel))
}

/// A shortcut's keys with a button that opens the shortcut popup.
pub fn shortcut_picker<'a>(app: &Cinder, target: crate::app::KeyTarget) -> El<'a> {
    let skin = app.skin;
    let on = target.is_on(&app.config);
    let lit = match target {
        crate::app::KeyTarget::Action(a) => crate::app::Drawer::key_off(a).map_or(1.0, |d| 1.0 - app.drawer_progress(d)),
        crate::app::KeyTarget::Extra(_) => on as u8 as f32,
    };
    row![
        settings::keycaps(skin, &target.get(&app.config), lit),
        button(skin, Kind::Secondary, Some(Icon::Keyboard), "Change", on.then_some(Message::KeyCaptureOpen(target)), Size::Sm),
        switch(skin, on, move |v| crate::app::edit(move |c| target.set_on(c, v))),
    ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
}

/// The close button's question: keep running in the tray, or quit.
fn close_question(app: &Cinder, id: iced::window::Id, (t, leaving): (f32, bool)) -> El<'_> {
    let skin = app.skin;
    let remember = row![
        switch(skin, app.close_remember, Message::CloseRemember),
        text("Remember my choice (change it in Settings › General)").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let dialog = container(
        column![
            row![container(icon(Icon::Power, 18.0, skin.accent)).padding(9).style(skin.fill(skin.soft(skin.accent, 0.14), 20.0)), text("Close Cinder?").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading))]
                .spacing(12)
                .align_y(Alignment::Center),
            text("In the tray, Cinder keeps capturing and your shortcuts still work. Quitting stops capture.").size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()),
            remember,
            row![
                space::horizontal(),
                button(skin, Kind::Ghost, None, "Cancel", Some(Message::CancelConfirm), Size::Md),
                button(skin, Kind::Secondary, Some(Icon::Power), "Quit", Some(Message::CloseChoice(id, true)), Size::Md),
                button(skin, Kind::Primary, None, "Minimise to tray", Some(Message::CloseChoice(id, false)), Size::Md),
            ]
            .spacing(8),
        ]
        .spacing(skin.sp(1.75)),
    )
    .padding(skin.sp(2.5))
    .width(500);
    modal(skin, dialog, (t, leaving), 0.45, Message::CancelConfirm)
}

/// A yes-or-no question over everything, e.g. before resetting settings.
fn confirm_layer(app: &Cinder) -> Option<El<'_>> {
    use crate::app::Confirm;
    let Shown { it, t, leaving } = app.confirm.shown(app.now)?;
    let which = it.clone();
    let skin = app.skin;
    let mut danger = false;
    let (glyph, title, body, yes, no, msg): (Icon, String, String, &str, &str, Message) = match which {
        Confirm::ResetAndRunSetup => (
            Icon::Sparkles,
            "Start setup over?".into(),
            "All settings go back to their defaults. Your clips, recordings and screenshots are kept.".into(),
            "Reset and start setup",
            "Cancel",
            Message::ResetAndRunSetup,
        ),
        Confirm::Trash(paths) => {
            danger = true;
            let what = match paths.as_slice() {
                [one] => app.library.iter().find(|i| i.path == *one).map(|i| i.display_title()).unwrap_or_else(|| crate::library::file_name(one)),
                many => format!("{} captures", many.len()),
            };
            let title = if paths.len() == 1 { "Delete this clip?".to_string() } else { format!("Delete {} captures?", paths.len()) };
            (Icon::Trash2, title, format!("{what} will be moved to the trash. Undo puts it back."), "Delete", "Keep it", Message::TrashConfirmed(paths))
        }
        Confirm::Close(id) => return Some(close_question(app, id, (t, leaving))),
        Confirm::ClearEdit => {
            danger = true;
            (Icon::Trash2, "Clear everything?".into(), "The timeline is emptied so you can start over. Your clips stay in your library, and Undo brings the edit back.".into(), "Clear everything", "Keep editing", Message::ClearEdit)
        }
        Confirm::DeleteFolder(name) => {
            danger = true;
            (Icon::Trash2, format!("Delete \"{name}\"?"), "The captures inside stay in your library.".into(), "Delete folder", "Keep it", Message::DeleteFolderConfirmed(name))
        }
    };
    let tint = if danger { skin.recording } else { skin.accent };
    let dialog = container(
        column![
            row![container(icon(glyph, 18.0, tint)).padding(9).style(skin.fill(skin.soft(tint, 0.14), 20.0)), text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading))]
                .spacing(12)
                .align_y(Alignment::Center),
            text(body).size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()),
            row![space::horizontal(), button(skin, Kind::Secondary, None, no, Some(Message::CancelConfirm), Size::Md), button(skin, if danger { Kind::Danger } else { Kind::Primary }, None, yes, Some(msg), Size::Md)].spacing(8),
        ]
        .spacing(skin.sp(1.75)),
    )
    .padding(skin.sp(2.5))
    .width(460);
    Some(modal(skin, dialog, (t, leaving), 0.45, Message::CancelConfirm))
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
        // Nothing new can land there: greyed, but what is there still opens.
        let on = crate::app::tab_on(&app.config, tab);
        let color = if !on { skin.faint() } else if selected { skin.text } else { skin.muted };
        // Each page keeps its own colour; the label says which is open.
        let tint = if !on { skin.faint() } else if selected { tab.hue() } else { Color { a: 0.8, ..tab.hue() } };
        let content: El<'_> = if compact {
            container(icon(tab.icon(), 18.0, tint)).width(Length::Fill).align_x(Alignment::Center).into()
        } else {
            row![icon(tab.icon(), 17.0, tint), text(tab.label()).size(skin.type_size(Type::Label)).font(skin.type_font(Type::Label)).style(Skin::colored(color))]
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
    let pill_shadow = skin.fx(Shadow { color: Color { a: if skin.dark { 0.3 } else { 0.08 }, ..Color::BLACK }, offset: iced::Vector::new(0.0, 1.0), blur_radius: 4.0 });

    let main_index = Tab::MAIN.iter().position(|t| *t == app.tab);
    // Dropping a capture on All Clips takes it out of its folder.
    let main_nav = pill_track(
        Column::with_children(Tab::MAIN.iter().map(|&t| if t == Tab::Clips { library::drop_target(app, crate::app::DropTarget::Unfiled, nav_item(t)) } else { nav_item(t) })).spacing(2),
        main_index,
    )
        .background(pill_bg)
        .border(pill_border)
        .shadow(pill_shadow)
        .speed(skin.motion);
    let foot_index = Tab::FOOT.iter().position(|t| *t == app.tab);
    let about_nav = pill_track(Column::with_children(Tab::FOOT.iter().map(|&t| nav_item(t))).spacing(2), foot_index)
        .background(pill_bg)
        .border(pill_border)
        .shadow(pill_shadow)
        .speed(skin.motion);

    let column = column![
        brand,
        space::vertical().height(skin.sp(2.0)),
        main_nav,
        space::vertical().height(skin.sp(1.0)),
        library::sidebar_folders(app, compact),
        status_card(app, compact),
        about_nav,
    ]
    .spacing(skin.sp(1.0));

    container(column)
        .padding(Padding { top: skin.sp(2.5), bottom: skin.sp(2.0), left: skin.sp(1.5), right: skin.sp(1.5) })
        .width(if compact { SIDEBAR_COMPACT } else { SIDEBAR })
        .height(Length::Fill)
        .style(skin.sidebar())
        .into()
}

/// " · 2560×1440, recorded at 1920×1080": the screen's own size, and the
/// file's when the quality setting scales it.
pub fn screen_sizes(app: &Cinder) -> String {
    let s = &app.status;
    let rec = s.resolution;
    match s.screen_size {
        Some((w, h)) if rec.0 > 0 && (w, h) != rec => format!(" · {w}×{h}, recorded at {}×{}", rec.0, rec.1),
        Some((w, h)) => format!(" · {w}×{h}"),
        None if rec.0 > 0 => format!(" · recorded at {}×{}", rec.0, rec.1),
        None => String::new(),
    }
}

/// Discord's upload limits, as a three-way choice.
pub fn share_size<'a>(skin: Skin, mb: u32) -> El<'a> {
    segmented(skin, &[(20u32, "20 MB · Free"), (50, "50 MB · Nitro Basic"), (500, "500 MB · Nitro")], mb, |v| crate::app::edit(move |c| c.storage.share_limit_mb = v))
}

/// A themed section: a coloured icon and a title over its contents, on a
/// soft well (the details popup, the Editor's panels).
pub fn group<'a>(skin: Skin, glyph: Icon, tint: Color, title: &'a str, body: impl Into<El<'a>>) -> El<'a> {
    container(column![row![icon_tile(skin, glyph, tint, 24.0), text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold))].spacing(10).align_y(Alignment::Center), body.into()].spacing(skin.sp(1.25)))
        .padding(skin.sp(1.5))
        .width(Length::Fill)
        .style(skin.well())
        .into()
}

/// `mix` for other view modules.
pub fn style_mix(a: Color, b: Color, t: f32) -> Color {
    mix(a, b, t)
}

/// The live status at the foot of the sidebar: what Cinder is doing right now.
fn status_card(app: &Cinder, compact: bool) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let (color, title, detail) = status_line(app);
    let pulse = if s.recording == RecordingState::Recording && skin.motion > 0.0 { 0.55 + 0.45 * crate::app::pulse(app.now) } else { 1.0 };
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
    container(transitions::settle(skin, "status", col)).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()).into()
}

/// (colour, headline, detail) describing the engine state.
pub fn status_line(app: &Cinder) -> (Color, String, String) {
    let skin = app.skin;
    let s = &app.status;
    use crate::app::fmt_duration;
    // Games-only capture or the never-record list is holding capture.
    if let Some(reason) = &s.capture_paused
        && (s.replay_enabled || s.recording != RecordingState::Idle)
    {
        let title = match s.recording {
            RecordingState::Idle => "Capture paused".to_string(),
            _ => format!("On hold at {}", fmt_duration(s.recording_elapsed)),
        };
        return (skin.warning, title, reason.clone());
    }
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
    // Whole pixels, so the rasterised logo lands on the pixel grid and stays sharp.
    let size = size.round();
    artwork(GLYPH.clone(), size, (size * 160.0 / 180.0).round()).into()
}

/// "Cinder" over a tracked, understated "CAPTURE".
pub fn wordmark<'a>(skin: Skin, scale: f32) -> El<'a> {
    static CAPTURE: std::sync::LazyLock<svg::Handle> =
        std::sync::LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../../assets/brand/capture-wordmark.svg").as_slice()));
    let _ = APP_SUBTITLE;
    // The artwork's box leaves room above and below the letters (they used
    // to be cut off at the bottom); sizes are whole pixels for sharpness.
    let h = (8.0 * scale).round();
    column![
        text(APP_NAME).size((19.0 * scale).round()).font(skin.weight(Weight::Semibold)).line_height(iced::widget::text::LineHeight::Absolute((22.0 * scale).round().into())),
        artwork(CAPTURE.clone(), (h * 653.0 / 79.0).round(), h).tint(Color { a: 0.85, ..skin.muted }),
    ]
    .spacing((2.0 * scale).round())
    .into()
}

// ---- toasts ---------------------------------------------------------------------------

fn toasts(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let corner = app.config.appearance.toast_corner;
    let list = Column::with_children(app.toasts.iter().map(|t| {
        // The others close up as one goes.
        let gone = if t.visible.value() || app.toasts.len() == 1 { 1.0 } else { t.visible.interpolate(0.0, 1.0, app.now) };
        transitions::fold(container(toast(app, t)).padding(Padding { bottom: skin.sp(1.0), ..Padding::ZERO }), gone).into()
    })).width(360);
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
        ToastKind::Clip if t.busy.is_some() => (skin.accent, Icon::History),
        ToastKind::Clip => (skin.accent, Icon::CircleCheck),
        ToastKind::Recording => (skin.recording, Icon::Video),
        ToastKind::Screenshot => (skin.success, Icon::Camera),
        ToastKind::Info => (skin.muted, Icon::Info),
        ToastKind::Error => (skin.warning, Icon::CircleAlert),
    };
    let content = (alpha * 1.15 - 0.15).clamp(0.0, 1.0);
    let fade = move |c: Color| Color { a: c.a * content, ..c };
    let remaining = 1.0 - (now.duration_since(t.born).as_secs_f32() / t.lifetime().as_secs_f32()).clamp(0.0, 1.0);

    // Everything in the toast is drawn with the same fading alpha (the
    // ordinary buttons keep their own colours and would linger after the
    // card is gone).
    let ghost = move || {
        let style = skin.ghost_i();
        move |i: crate::widgets::Interaction| {
            let s = style(i);
            iced::widget::button::Style { background: s.background.map(|b| b.scale_alpha(content)), text_color: fade(s.text_color), border: iced::Border { color: fade(s.border.color), ..s.border }, ..s }
        }
    };
    let action = |glyph: Icon, label: &'static str, msg: Message| -> El<'a> {
        pressable(
            row![icon(glyph, 14.0, fade(skin.muted)), text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).style(Skin::colored(fade(skin.text)))]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .on_press(msg)
        .padding([5.0, 10.0])
        .speed(skin.motion)
        .style(ghost())
        .into()
    };
    let mut actions = Row::new().spacing(4);
    if let Some(path) = &t.path {
        actions = actions.push(action(Icon::Play, "Open", Message::OpenPath(path.clone()))).push(action(Icon::FolderOpen, "Show", Message::Reveal(path.clone())));
    }
    if t.undo {
        actions = actions.push(action(Icon::Undo2, "Undo", Message::UndoTrash));
    }
    let badge = container(icon(glyph, 16.0, fade(accent))).padding(8).style(skin.fill(fade(Color { a: 0.14, ..accent }), skin.radius));
    let close = pressable(icon(Icon::X, 14.0, fade(skin.muted))).on_press(Message::DismissToast(t.id)).padding(4).style(ghost());
    let mut body = column![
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
    ]
    .spacing(10);
    if t.path.is_some() || t.undo {
        // Unfolds where a notice that was already there gets its buttons.
        let open = match t.settled {
            Some(at) if skin.motion > 0.0 => 1.0 - (1.0 - (now.saturating_duration_since(at).as_secs_f32() / 0.22).min(1.0)).powi(3),
            _ => 1.0,
        };
        body = body.push(transitions::fold(actions, open));
    }
    // While it is being saved: a light going back and forth.
    let remaining = if t.busy.is_some() { crate::app::pulse(now) } else { remaining };
    let body = body.push(progress_bar_colored(skin, remaining, fade(accent), fade(skin.wash(0.06)), 2.0));

    // Content fades a little ahead of the card, so nothing is left floating
    // over an empty space as it goes.
    let slide = (1.0 - alpha) * 28.0;
    container(container(body).padding(skin.sp(1.5)).width(Length::Fill).style(skin.toast(alpha))).padding(Padding { left: slide, ..Padding::ZERO }).into()
}

// ---- the parts every page uses ----------------------------------------------------------

pub fn icon<'a>(which: Icon, size: f32, color: Color) -> El<'a> {
    artwork(which.handle(), size, size).tint(color).into()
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
    #[allow(dead_code)]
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

/// The Favourites star of a capture.
pub fn star_button<'a>(skin: Skin, item: &crate::library::LibraryItem) -> El<'a> {
    let star = pressable(container(crate::widgets::star(item.starred, 15.0, skin.text, hue::YELLOW, skin.motion)).center(28))
        .on_press(Message::ToggleStar(item.path.clone()))
        .padding(0.0)
        .speed(skin.motion)
        .style(skin.quiet_i());
    tooltip_key(skin, star.into(), if item.starred { "Remove from Favourites" } else { "Add to Favourites" }, "")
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
    if let Some((which, color, about)) = section_look(title) {
        return panel(skin, which, color, title, about, trailing, content);
    }
    let mut head = Row::new().push(text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill)).align_y(Alignment::Center);
    if let Some(t) = trailing {
        head = head.push(t);
    }
    card(skin, column![head, transitions::settle(skin, title, content)].spacing(skin.sp(2.0)))
}

/// Settings-style section: a titled card of rows separated by hairlines.
pub fn section<'a>(skin: Skin, title: &'a str, content: impl Into<El<'a>>) -> El<'a> {
    match section_look(title) {
        Some((which, color, about)) => panel(skin, which, color, title, about, None, content),
        None => card_titled(skin, title, None, content),
    }
}

/// The icon, colour and one-line purpose of each settings section, so every
/// page reads the same way: what a section is for before what is in it.
fn section_look(title: &str) -> Option<(Icon, Color, &'static str)> {
    Some(match title {
        "Startup and window" => (Icon::Power, hue::TEAL, "How Cinder starts and what closing the window does."),
        "When something is saved" => (Icon::Bell, hue::YELLOW, "So you know it worked."),
        "Updates" => (Icon::Download, hue::BLUE, "New versions, checked now and then."),
        "Replay and recording" => (Icon::History, hue::RED, "What is kept, for how long, and what Save clip saves."),
        "Privacy" => (Icon::Shield, hue::GREEN, "Apps and moments that are never recorded."),
        "Display" => (Icon::SlidersHorizontal, hue::PURPLE, "How big and lively the interface is."),
        "Folders" => (Icon::Folder, hue::BLUE, "Where clips, recordings and screenshots go."),
        "Detection" => (Icon::Gamepad2, hue::GREEN, "Which games Cinder notices, and what it does then."),
        "Quality preset" => (Icon::Sparkles, hue::PINK, "Higher quality uses more space and power."),
        "Space used" => (Icon::HardDrive, hue::BLUE, ""),
        "Theme" => (Icon::Palette, hue::PINK, ""),
        "Excluded apps" => (Icon::Ban, hue::RED, "Never taken for a game. Right-click a game's name to add it here."),
        "Your games and rules" => (Icon::Gamepad2, hue::GREEN, "What happens when each game starts."),
        "Global shortcuts" => (Icon::Keyboard, hue::ORANGE, "These work while you play."),
        "Extra clip keys" => (Icon::Scissors, hue::YELLOW, "Keys that save a different length than Save clip."),
        "Audio" => (Icon::AudioLines, hue::GREEN, ""),
        "Game" => (Icon::Gamepad2, hue::GREEN, ""),
        "Replay buffer" => (Icon::History, hue::RED, ""),
        _ => return None,
    })
}

/// One setting: label and hint on the left, the control on the right.
pub fn setting<'a>(skin: Skin, label: &'a str, hint: &'a str, control: impl Into<El<'a>>) -> El<'a> {
    let mut left = column![text(label).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium))].spacing(3).width(Length::Fill);
    if !hint.is_empty() {
        left = left.push(text(hint).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    transitions::spot(skin, label, 8.0, row![left, control.into()].spacing(skin.sp(3.0)).align_y(Alignment::Center)).into()
}

/// [`setting`], with something under its label that comes and goes.
pub fn setting_noted<'a>(skin: Skin, label: &'a str, hint: &'a str, note: impl Into<El<'a>>, control: impl Into<El<'a>>) -> El<'a> {
    let mut left = column![text(label).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)), note.into()].width(Length::Fill);
    if !hint.is_empty() {
        left = left.push(container(text(hint).size(skin.type_size(Type::Caption)).style(skin.muted_text())).padding(iced::Padding { top: 3.0, ..Default::default() }));
    }
    transitions::spot(skin, label, 8.0, row![left, control.into()].spacing(skin.sp(3.0)).align_y(Alignment::Center)).into()
}

/// A setting whose control needs the full width (lists, sliders with end
/// labels, several fields): label and hint on top, the control below.
pub fn setting_block<'a>(skin: Skin, label: &'a str, hint: &'a str, control: impl Into<El<'a>>) -> El<'a> {
    let mut head = column![text(label).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium))].spacing(3).width(Length::Fill);
    if !hint.is_empty() {
        head = head.push(text(hint).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    transitions::spot(skin, label, 8.0, column![head, container(control).width(Length::Fill)].spacing(skin.sp(1.25))).into()
}

/// Width of every inline slider in a setting row, so they line up.
pub const SLIDER_W: f32 = 220.0;
/// Width of a slider's value readout.
pub const READOUT_W: f32 = 84.0;
/// Width of text fields and other controls in a setting row: the same as a
/// slider with its readout, so the right-hand column lines up.
pub const CONTROL_W: f32 = SLIDER_W + 12.0 + READOUT_W;

/// A full-width slider with optional end captions (e.g. "Desktop" and
/// "Mic"), a fixed-width readout and an optional reset button: the same
/// shape wherever it is used.
#[allow(clippy::too_many_arguments)]
pub fn value_slider<'a>(
    skin: Skin,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    ends: Option<(&'a str, &'a str)>,
    readout: String,
    on: impl Fn(f32) -> Message + 'a,
    reset: Option<(&'a str, Message)>,
) -> El<'a> {
    let cap = |s: &'a str| -> El<'a> { text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(text::Wrapping::None).into() };
    let mut r = Row::new().spacing(10).align_y(Alignment::Center);
    if let Some((l, _)) = ends {
        r = r.push(cap(l));
    }
    r = r.push(iced::widget::slider(range, value, on).step(step).style(skin.slider()).width(Length::Fill));
    if let Some((_, rt)) = ends {
        r = r.push(cap(rt));
    }
    // Wide enough for the text it holds (monospaced, about 0.62 em a
    // character), so a long readout never runs over the end label.
    let size = skin.type_size(Type::Label);
    let w = (readout.chars().count() as f32 * size * 0.62 + 6.0).max(READOUT_W);
    r = r.push(text(readout).size(size).font(skin.mono()).width(w).align_x(Alignment::End).wrapping(text::Wrapping::None));
    if let Some((label, msg)) = reset {
        r = r.push(container(small_button(skin, label, msg)).width(72).align_x(Alignment::End));
    }
    r.into()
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

/// A switch that can't be turned on now.
pub fn switch_off<'a>(skin: Skin) -> El<'a> {
    let track = mix(skin.raised, skin.text, 0.06);
    anim_switch(false, skin.accent, track, skin.faint()).speed(skin.motion).into()
}

/// A segmented control with a sliding selection pill.
pub fn segmented<'a, T: Copy + PartialEq + 'a>(skin: Skin, options: &[(T, &'a str)], selected: T, on: impl Fn(T) -> Message + 'a) -> El<'a> {
    segments(skin, options, selected, on, false)
}

/// [`segmented`], as wide as its column and shared evenly, so its options
/// always fit a narrow panel.
pub fn segmented_wide<'a, T: Copy + PartialEq + 'a>(skin: Skin, options: &[(T, &'a str)], selected: T, on: impl Fn(T) -> Message + 'a) -> El<'a> {
    segments(skin, options, selected, on, true)
}

fn segments<'a, T: Copy + PartialEq + 'a>(skin: Skin, options: &[(T, &'a str)], selected: T, on: impl Fn(T) -> Message + 'a, wide: bool) -> El<'a> {
    let index = options.iter().position(|(v, _)| *v == selected);
    let items = Row::with_children(options.iter().map(|&(v, label)| {
        let name = text(label).size(if wide { skin.type_size(Type::Caption) + 0.5 } else { skin.type_size(Type::Label) }).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None);
        // Longer names get more of the width.
        let share = Length::FillPortion(label.chars().count() as u16 + 4);
        let cell = if wide { pressable(container(name).center_x(Length::Fill)).width(share).padding([6.0, 2.0]) } else { pressable(name).padding([6.0, 14.0]) };
        cell.on_press(on(v)).selected(v == selected).speed(skin.motion).style(skin.segment_i()).into()
    }))
    .spacing(2)
    .width(if wide { Length::Fill } else { Length::Shrink });
    let track = pill_track(items, index)
        .background(if skin.dark { mix(skin.raised, skin.text, 0.08) } else { Color::WHITE })
        .border(Border { color: skin.hairline(), width: 1.0, radius: skin.r_sm().into() })
        .shadow(skin.fx(Shadow { color: Color { a: 0.25, ..Color::BLACK }, offset: iced::Vector::new(0.0, 1.0), blur_radius: 3.0 }))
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
    transitions::bar(skin, fraction, height, skin.accent_gradient(90.0, 0.0), skin.wash(0.08)).into()
}

pub fn progress_bar_colored<'a>(skin: Skin, fraction: f32, fg: Color, bg: Color, height: f32) -> El<'a> {
    portion_bar(skin, fraction, fg, bg, height)
}

pub fn portion_bar<'a>(skin: Skin, fraction: f32, fg: Color, bg: Color, height: f32) -> El<'a> {
    transitions::bar(skin, fraction, height, fg.into(), bg).into()
}

/// An audio meter row (see [`meter::meter`]).
pub fn meter<'a>(skin: Skin, label: impl Into<String>, m: &crate::app::Meter, enabled: bool) -> El<'a> {
    meter::meter(skin, label, m, enabled, None)
}

/// The "Advanced" section at the foot of a page: closed to begin with, a
/// quiet header saying what is inside, and how many of those settings are not
/// at their defaults, so a changed one is never forgotten about.
pub fn advanced<'a>(app: &'a Cinder, which: crate::app::Drawer, inside: &'a str, changed: usize, content: impl Into<El<'a>>) -> El<'a> {
    let skin = app.skin;
    let progress = app.drawer_progress(which);
    let mut head = row![
        artwork(Icon::ChevronRight.handle(), 16.0, 16.0).tint(skin.muted).turned(std::f32::consts::FRAC_PI_2 * progress),
        text("Advanced").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
        container(text(inside).size(skin.type_size(Type::Caption)).style(skin.faint_text()).wrapping(text::Wrapping::None)).width(Length::Fill).clip(true),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if changed > 0 {
        head = head.push(badge(skin, &format!("{changed} changed"), skin.accent));
    }
    let header = pressable(head).on_press(Message::ToggleDrawer(which)).padding([12.0, skin.sp(2.25)]).width(Length::Fill).speed(skin.motion).style(skin.row_i());

    let body = column![divider(skin), content.into()].spacing(skin.sp(2.0));
    let body = container(body).padding(Padding { top: 0.0, bottom: skin.sp(2.25), left: skin.sp(2.25), right: skin.sp(2.25) });
    let col = column![header, transitions::fold(body, progress)];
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
    let mut body = row![text(what).size(skin.type_size(Type::Caption)).font(skin.weight(iced::font::Weight::Medium))].spacing(8).align_y(Alignment::Center);
    // No key: no empty keycap next to the words.
    if !key.trim().is_empty() {
        body = body.push(container(text(key).size(skin.type_size(Type::Caption) - 0.5).font(skin.mono())).padding([1, 6]).style(skin.raised()));
    }
    tooltip(control, container(body).padding([6, 10]).style(skin.popover()), tooltip::Position::Top).gap(6).into()
}

/// A list of apps as chips (by their app-menu name), each with a ×, and
/// "Choose an app…" to add one from the picker. Nothing is ever typed.
pub fn app_list<'a>(app: &'a crate::app::Cinder, target: crate::app::PickerTarget, entries: &'a [String], empty: &'a str) -> El<'a> {
    use crate::style::Type;
    use iced::font::Weight;
    use iced::widget::{column, container, row, text, Row};
    let skin = app.skin;
    let chips: Vec<El<'a>> = entries
        .iter()
        .filter(|e| !e.trim().is_empty())
        .map(|e| {
            let shown = cinder_engine::games::app_display_name(e);
            container(
                row![
                    text(shown).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)),
                    pressable(icon(Icon::X, 12.0, skin.muted)).on_press(Message::Unlist(target, e.clone())).padding(2).speed(skin.motion).style(skin.ghost_i()),
                ]
                .spacing(4)
                .align_y(iced::Alignment::Center),
            )
            .padding(iced::Padding { left: 10.0, right: 4.0, top: 3.0, bottom: 3.0 })
            .style(skin.raised())
            .into()
        })
        .collect();
    let list: El<'a> = if chips.is_empty() {
        text(empty).size(skin.type_size(Type::Caption)).style(skin.faint_text()).into()
    } else {
        Row::with_children(chips).spacing(6).wrap().into()
    };
    column![list, button(skin, Kind::Secondary, Some(Icon::AppWindow), "Choose an app…", Some(Message::OpenAppPicker(target)), Size::Sm)].spacing(skin.sp(1.0)).into()
}

// ---- colour ---------------------------------------------------------------------------

/// A few friendly colours for icons, the same in every theme (they sit on
/// a soft tile of themselves, so they read on light and dark).
#[allow(dead_code)]
pub mod hue {
    use iced::Color;
    pub const BLUE: Color = Color::from_rgb(0.33, 0.56, 0.98);
    pub const GREEN: Color = Color::from_rgb(0.24, 0.76, 0.49);
    pub const PURPLE: Color = Color::from_rgb(0.56, 0.47, 0.97);
    pub const PINK: Color = Color::from_rgb(0.93, 0.42, 0.66);
    pub const ORANGE: Color = Color::from_rgb(0.97, 0.6, 0.26);
    pub const TEAL: Color = Color::from_rgb(0.17, 0.72, 0.7);
    pub const YELLOW: Color = Color::from_rgb(0.91, 0.73, 0.19);
    pub const RED: Color = Color::from_rgb(0.94, 0.36, 0.36);
    pub const DISCORD: Color = Color::from_rgb(0.35, 0.4, 0.95);
    pub const SPOTIFY: Color = Color::from_rgb(0.11, 0.73, 0.33);
    /// Folder colours, in swatch order.
    pub const SWATCHES: [Color; 8] = [ORANGE, YELLOW, GREEN, BLUE, PURPLE, PINK, RED, TEAL];
    /// For things without a colour of their own, picked by name so each
    /// keeps its colour.
    pub fn of(name: &str) -> Color {
        const ALL: [Color; 7] = [BLUE, GREEN, PURPLE, PINK, ORANGE, TEAL, YELLOW];
        let h = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b.to_ascii_lowercase() as u32));
        ALL[(h % ALL.len() as u32) as usize]
    }
}

/// An icon on a soft tile of its colour.
pub fn icon_tile<'a>(skin: Skin, which: Icon, color: Color, size: f32) -> El<'a> {
    container(icon(which, (size * 0.55).round(), color))
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .style(skin.fill(Color { a: 0.16, ..color }, (size * 0.28).round()))
        .into()
}

/// The icon and colour for an app by name: known chat and music apps get
/// theirs, anything else a steady colour of its own.
pub fn app_look(name: &str) -> (Icon, Color) {
    let n = name.to_ascii_lowercase();
    if ["discord", "vesktop", "webcord", "vencord", "armcord", "legcord"].iter().any(|k| n.contains(k)) {
        (Icon::MessageCircle, hue::DISCORD)
    } else if n.contains("spotify") {
        (Icon::Music, hue::SPOTIFY)
    } else if ["teamspeak", "mumble", "signal", "telegram", "element", "slack", "teams", "zoom"].iter().any(|k| n.contains(k)) {
        (Icon::MessageCircle, hue::of(&n))
    } else if ["firefox", "chrom", "brave", "librewolf", "zen", "vivaldi", "opera", "edge"].iter().any(|k| n.contains(k)) {
        (Icon::AppWindow, hue::ORANGE)
    } else if ["music", "rhythmbox", "strawberry", "elisa", "amberol", "tidal", "deezer", "mpv", "vlc"].iter().any(|k| n.contains(k)) {
        (Icon::Music, hue::of(&n))
    } else {
        (Icon::AudioLines, hue::of(&n))
    }
}

/// A settings panel: a coloured icon, a title and one line on what it is
/// for, a hairline, then its rows.
pub fn panel<'a>(skin: Skin, which: Icon, color: Color, title: &'a str, about: &'a str, trailing: Option<El<'a>>, content: impl Into<El<'a>>) -> El<'a> {
    let mut words = column![text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading))].spacing(2).width(Length::Fill);
    if !about.is_empty() {
        words = words.push(text(about).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    let mut head = row![icon_tile(skin, which, color, 34.0), words].spacing(12).align_y(Alignment::Center);
    if let Some(t) = trailing {
        head = head.push(t);
    }
    let card = container(column![head, divider(skin), transitions::settle(skin, title, content)].spacing(skin.sp(1.75))).padding(skin.sp(2.25)).width(Length::Fill).style(skin.card());
    transitions::spot(skin, title, 2.0, card).into()
}

/// Which side of a wide page a card goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Cards that fill the page: under each other, or side by side where there
/// is room for two that are both comfortable to use.
pub fn cards<'a>(skin: Skin, width: f32, items: Vec<(Side, El<'a>)>) -> El<'a> {
    let gap = skin.sp(2.0);
    if width < TWO_COLUMNS {
        return Column::with_children(items.into_iter().map(|(_, e)| e)).spacing(gap).into();
    }
    let (left, right): (Vec<_>, Vec<_>) = items.into_iter().partition(|(s, _)| *s == Side::Left);
    let side = |v: Vec<(Side, El<'a>)>| Column::with_children(v.into_iter().map(|(_, e)| e)).spacing(gap).width(Length::FillPortion(1));
    row![side(left), side(right)].spacing(gap).into()
}

/// From this width on, [`cards`] go in two columns.
const TWO_COLUMNS: f32 = 1180.0;

const SIDEBAR: f32 = 232.0;
const SIDEBAR_COMPACT: f32 = 76.0;

/// How wide what is on a page can be.
pub fn page_width(app: &Cinder) -> f32 {
    let skin = app.skin;
    app.window_width - if app.window_width < COMPACT_BELOW { SIDEBAR_COMPACT } else { SIDEBAR } - skin.sp(3.5) - skin.gutter()
}
