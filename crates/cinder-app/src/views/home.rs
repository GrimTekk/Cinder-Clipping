//! Home: the latest clip large with the next few beside it, the capture
//! state as a row of tiles, then the shortcuts and folders. Calm at rest:
//! nothing here moves unless something is happening.

use super::{button, hue, icon, icon_tile, status_dot, status_line, El, Kind, Size};
use crate::app::{fmt_duration, Cinder, Message, Tab};
use crate::icons::Icon;
use crate::library::{human_bytes, LibraryItem};
use crate::style::{Skin, Type};
use crate::widgets::pressable;
use cinder_core::cleanup::MediaKind;
use cinder_core::ipc::Action;
use cinder_engine::{RecordingState, ScreenshotKind};
use iced::font::Weight;
use iced::widget::{column, container, responsive, row, space, text, Column, Row};
use iced::{Alignment, Color, Length};

/// Below this width the latest clips stack under the featured one.
const STACK_BELOW: f32 = 1180.0;

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let body = column![header(app), clips(app), tiles(app), lower(app)].spacing(skin.sp(3.0));
    skin.page(body.padding(iced::Padding { bottom: 12.0, ..Default::default() })).height(Length::Fill).into()
}

/// "Recent clips", a way to all of them, and the big Save button.
fn header(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let (color, headline, detail) = status_line(app);
    let title = column![
        row![
            text("Recent clips").size(skin.type_size(Type::Display) + if app.window_width < 1000.0 { 2.0 } else { 8.0 }).font(skin.type_font(Type::Title)).line_height(1.0),
            pressable(row![text("See all").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(iced::widget::text::Wrapping::None), icon(Icon::ChevronRight, 14.0, skin.text)].spacing(4).align_y(Alignment::Center))
                .on_press(Message::SelectTab(Tab::Clips))
                .padding([7.0, 14.0])
                .speed(skin.motion)
                .style(skin.chip_i()),
        ]
        .spacing(skin.sp(2.0))
        .align_y(Alignment::Center),
        row![
            status_dot(skin, color, 7.0),
            text(headline).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
            text("·").style(skin.faint_text()),
            text(detail).size(skin.type_size(Type::Label)).style(skin.muted_text()),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(skin.sp(1.0))
    .width(Length::Fill);

    // The one action that matters most, with its key.
    let secs = app.config.capture.clip_length();
    let what = if app.config.capture.clip_seconds.is_some() { format!("Save last {}", fmt_duration(std::time::Duration::from_secs(secs as u64))) } else { "Save the buffer".into() };
    let h = &app.config.hotkeys;
    let key = h.clip_key().unwrap_or_default().to_string();
    let can_save = h.is_on(Action::SaveClip);
    let mut save = row![
        container(icon(Icon::History, 18.0, skin.on_accent)).padding(9).style(skin.fill(Color { a: 0.18, ..Color::BLACK }, 999.0)),
        column![
            text(what).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Semibold)).style(Skin::colored(skin.on_accent)),
            text(if !can_save { "Turned off in Settings" } else if s.replay_enabled { "From the replay buffer" } else { "Turn the replay buffer on first" }).size(skin.type_size(Type::Caption)).style(Skin::colored(Color { a: 0.75, ..skin.on_accent })),
        ]
        .spacing(1),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    if !key.is_empty() {
        save = save.push(container(text(key).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Bold)).style(Skin::colored(skin.on_accent))).padding([4, 8]).style(skin.fill(Color { a: 0.2, ..Color::BLACK }, skin.r_sm())));
    }
    let save = pressable(save).on_press_maybe((s.replay_enabled && can_save).then_some(Message::Run(Action::SaveClip))).padding([10.0, 18.0]).speed(skin.motion).style(skin.primary_pill_i());
    let shot = super::tooltip_key(skin, round(skin, Icon::Camera, h.is_on(Action::Screenshot).then_some(Message::Screenshot(ScreenshotKind::Monitor))), if h.is_on(Action::Screenshot) { "Screenshot" } else { "Turned off in Settings › Hotkeys" }, "");
    let region = super::tooltip_key(skin, round(skin, Icon::Scan, h.is_on(Action::ScreenshotRegion).then_some(Message::Screenshot(ScreenshotKind::Region))), if h.is_on(Action::ScreenshotRegion) { "Screenshot a region" } else { "Turned off in Settings › Hotkeys" }, "");
    row![title, row![save, shot, region].spacing(10).align_y(Alignment::Center)].spacing(skin.sp(2.0)).align_y(Alignment::Center).into()
}

/// A round icon button, as next to the Save pill.
fn round(skin: Skin, glyph: Icon, msg: Option<Message>) -> El<'static> {
    pressable(container(icon(glyph, 18.0, if msg.is_some() { skin.text } else { skin.faint() })).center_x(24).center_y(24)).on_press_maybe(msg).padding(14.0).speed(skin.motion).style(skin.round_i()).into()
}

/// The newest video large, the next three beside it.
fn clips(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let videos: Vec<&LibraryItem> = app.library.iter().filter(|i| i.is_video()).take(7).collect();
    let Some((first, rest)) = videos.split_first() else {
        return container(
            row![
                icon_tile(skin, Icon::Film, hue::BLUE, 44.0),
                column![
                    text("No clips yet").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
                    text(format!(
                        "Play something and press {} to keep the last moments. They land here.",
                        app.config.hotkeys.clip_key().unwrap_or("Save clip")
                    ))
                    .size(skin.type_size(Type::Body) - 0.5)
                    .style(skin.muted_text()),
                ]
                .spacing(4),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        )
        .padding(skin.sp(3.0))
        .width(Length::Fill)
        .style(skin.card())
        .into();
    };
    let first: &LibraryItem = first;
    let rest: Vec<&LibraryItem> = rest.to_vec();
    let stacked = app.window_width < STACK_BELOW;
    let tall = app.window_height;
    responsive(move |size| {
        let gap = skin.sp(2.0);
        // Wide enough for two columns of clips beside the newest.
        let wide = !stacked && size.width >= 1400.0 && rest.len() > 3;
        let share = if wide { 48 } else { 58 };
        let big_w = if stacked { size.width } else { size.width * share as f32 / 100.0 };
        // The card's height at 16:9 inside its edge.
        let big_h = ((big_w - 2.0 * INSET) * 9.0 / 16.0 + 2.0 * INSET).min((tall * 0.42).max(440.0));
        let big = featured(app, first, big_h);
        // Their pictures fill the height beside it, with room for the words.
        let side_w = (size.width * (100 - share) as f32 / 100.0 - gap) / if wide { 2.0 } else { 1.0 };
        let side_h = ((big_h + 84.0 - gap * 1.2) / 3.0 - 12.0).min((side_w - 200.0) * 9.0 / 16.0).max(112.0);
        let column = |from: usize, to: usize| Column::with_children(rest[from..to].iter().map(|i| side_clip(app, i, side_h))).spacing(gap * 0.6).width(Length::FillPortion(1));
        let mut list = column(0, rest.len().min(3));
        // Room left beside the newest clip: say what will fill it.
        if rest.len() < 3 && !stacked {
            let tip = container(
                column![
                    icon(Icon::History, 20.0, skin.muted),
                    text(if rest.is_empty() { "Your next clips line up here" } else { "More clips line up here" }).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                    text("Your latest capture, with the three before it.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .center_x(Length::Fill)
            .padding(skin.sp(3.0))
            .width(Length::Fill)
            .style(skin.well());
            list = list.push(tip);
        }
        let r: El<'_> = if stacked {
            column![big, list].spacing(gap).into()
        } else {
            let beside: El<'_> = if wide { row![list, column(3, rest.len())].spacing(gap).into() } else { list.into() };
            row![container(big).width(Length::FillPortion(share)), container(beside).width(Length::FillPortion(100 - share))].spacing(gap).into()
        };
        r
    })
    .height(Length::Shrink)
    .into()
}

/// Between the big picture and its card, so both have round corners.
const INSET: f32 = 8.0;

fn featured<'a>(app: &'a Cinder, item: &'a LibraryItem, h: f32) -> El<'a> {
    let skin = app.skin;
    let mut meta = vec![item.when()];
    if item.width > 0 {
        meta.push(format!("{}×{}", item.width, item.height));
    }
    meta.push(human_bytes(item.bytes));
    let game = if item.game.is_empty() { kind_name(item).to_string() } else { item.game.clone() };
    // Fill width: a button otherwise shrinks to the picture's own size.
    let pic = pressable(super::library::thumb(app, item, h - 2.0 * INSET, skin.radius)).on_press(play(&item.path)).padding(0.0).width(Length::Fill).speed(skin.motion).style(skin.media_i());
    let info = row![
        column![
            text(game).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(Skin::colored(hue::of(&item.game))),
            text(item.display_title()).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).wrapping(iced::widget::text::Wrapping::None),
            text(meta.join(" · ")).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(4)
        .width(Length::Fill)
        .clip(true),
        actions(app, item, true),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let card = column![container(pic).padding(iced::Padding { bottom: 0.0, ..iced::Padding::new(INSET) }), container(info).padding([skin.sp(1.5), skin.sp(2.0)])].spacing(0);
    let tile = container(card).width(Length::Fill).clip(true).style(skin.card());
    let tile = super::menu::with_menu(tile, super::menu::MenuTarget::LibraryItem(item.path.clone()));
    crate::transitions::reveal(tile, app.arrived(&item.path), 0.0, skin.bg).into()
}

fn side_clip<'a>(app: &'a Cinder, item: &'a LibraryItem, h: f32) -> El<'a> {
    let skin = app.skin;
    let mut meta = vec![item.when()];
    meta.push(human_bytes(item.bytes));
    let pic = container(super::library::thumb(app, item, h, skin.radius)).width((h * 16.0 / 9.0).round());
    let mut words = column![
        text(item.display_title()).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Semibold)).wrapping(iced::widget::text::Wrapping::None),
        text(meta.join(" · ")).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
    ]
    .spacing(3);
    if !item.game.is_empty() && !item.display_title().eq_ignore_ascii_case(&item.game) {
        words = words.push(text(item.game.clone()).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(Skin::colored(hue::of(&item.game))));
    }
    let body = row![pic, column![words, actions(app, item, false)].spacing(10).width(Length::Fill).clip(true)].spacing(skin.sp(1.5)).align_y(Alignment::Center);
    let tile = pressable(body).on_press(Message::SelectItem(Some(item.path.clone()))).padding(6.0).width(Length::Fill).speed(skin.motion).style(skin.row_i());
    let tile = super::menu::with_menu(tile, super::menu::MenuTarget::LibraryItem(item.path.clone()));
    crate::transitions::reveal(tile, app.arrived(&item.path), 0.0, skin.bg).into()
}

/// Edit, open, show, trash: the same small row everywhere on Home.
fn actions<'a>(app: &'a Cinder, item: &'a LibraryItem, big: bool) -> El<'a> {
    let skin = app.skin;
    let p = &item.path;
    let b = |glyph: Icon, what: &'a str, msg: Message| super::tooltip_key(skin, super::icon_button(skin, glyph, Some(msg)), what, "");
    let mut r = Row::new().spacing(2).align_y(Alignment::Center);
    r = r.push(b(Icon::Scissors, "Edit in the Editor", Message::OpenInEditor(p.clone())));
    if big {
        r = r.push(button(skin, Kind::Primary, Some(Icon::Play), "Play", Some(play(p)), Size::Md));
    } else {
        r = r.push(b(Icon::Play, "Play", play(p)));
    }
    r = r.push(super::star_button(skin, item));
    r = r.push(b(Icon::FolderOpen, "Show in folder", Message::Reveal(p.clone())));
    r = r.push(b(Icon::Trash2, "Move to trash", Message::TrashItem(p.clone())));
    r.into()
}

fn kind_name(item: &LibraryItem) -> &'static str {
    match item.kind {
        MediaKind::Session => "Session",
        MediaKind::Screenshot => "Screenshot",
        _ => "Clip",
    }
}

/// Replay, mic, game, recording: on or off at a glance, a click to change.
fn tiles(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let a = &app.config.audio;
    let tile = |glyph: Icon, tint: Color, title: String, sub: String, on: bool, msg: Option<Message>| -> El<'_> {
        let body = row![
            icon(glyph, 18.0, if on { tint } else if msg.is_none() { skin.faint() } else { skin.muted }),
            column![
                text(title).style(Skin::colored(if on || msg.is_some() { skin.text } else { skin.faint() })).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).wrapping(iced::widget::text::Wrapping::None),
                text(sub).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
            ]
            .spacing(1)
            .width(Length::Fill)
            .clip(true),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        pressable(body)
            .on_press_maybe(msg)
            .selected(on)
            .padding([14.0, 16.0])
            .width(Length::FillPortion(1))
            .speed(skin.motion)
            .style(skin.status_tile_i(tint))
            .into()
    };
    let buffer = crate::app::buffer_shown(s);
    let replay = tile(
        Icon::History,
        hue::GREEN,
        "Replay buffer".into(),
        if s.replay_enabled { format!("{} of {} · {} RAM", fmt_duration(buffer), fmt_duration(s.buffer_target), human_bytes(s.buffer_bytes)) } else { "Off".into() },
        s.replay_enabled,
        Some(Message::Run(Action::ToggleReplay)),
    );
    let mic_on = a.mic_enabled && !s.mic_muted;
    let mic = tile(
        if mic_on { Icon::Mic } else { Icon::MicOff },
        hue::BLUE,
        "Microphone".into(),
        if !a.mic_enabled { "Not recorded".into() } else if s.mic_muted { "Muted".into() } else { "On".into() },
        mic_on,
        // Muted, it can always be brought back.
        if mic_on && !app.config.hotkeys.is_on(Action::ToggleMic) { None } else { Some(if a.mic_enabled { Message::Run(Action::ToggleMic) } else { crate::app::edit(|c| c.audio.mic_enabled = true) }) },
    );
    let game = tile(
        Icon::Gamepad2,
        hue::PURPLE,
        s.game.clone().unwrap_or_else(|| "No game".into()),
        if s.game.is_some() { "Playing now".into() } else if app.config.games.detection_enabled { "Waiting for one to start".into() } else { "Detection is off".into() },
        s.game.is_some(),
        Some(Message::OpenGamesSettings),
    );
    let game = match &s.game {
        Some(name) => container(super::menu::with_menu(game, super::menu::MenuTarget::Game(name.clone()))).width(Length::FillPortion(1)).into(),
        None => game,
    };
    let recording = s.recording != RecordingState::Idle;
    let can_record = recording || app.config.hotkeys.is_on(Action::ToggleRecording);
    let rec = tile(
        if recording { Icon::Square } else { Icon::CircleDot },
        hue::RED,
        match s.recording {
            RecordingState::Recording => format!("Recording {}", fmt_duration(s.recording_elapsed)),
            RecordingState::Paused => format!("Paused {}", fmt_duration(s.recording_elapsed)),
            RecordingState::Idle => "Record".into(),
        },
        if recording { "Click to stop".into() } else if !can_record { "Turned off".into() } else { "A whole session".into() },
        recording,
        can_record.then_some(Message::Run(Action::ToggleRecording)),
    );
    let screen = s.screen.clone().unwrap_or_else(|| if s.resolution.0 > 0 { format!("{}×{}", s.resolution.0, s.resolution.1) } else { "Not sharing".into() });
    let capture = tile(
        Icon::Monitor,
        hue::ORANGE,
        "Capturing".into(),
        if s.resolution.0 > 0 { format!("{screen} · {} fps", s.fps) } else { screen },
        s.resolution.0 > 0,
        Some(Message::SelectTab(Tab::Settings)),
    );
    if app.window_width < STACK_BELOW {
        column![row![replay, mic, game].spacing(skin.sp(1.0)), row![rec, capture].spacing(skin.sp(1.0))].spacing(skin.sp(1.0)).into()
    } else {
        row![replay, mic, game, rec, capture].spacing(skin.sp(1.0)).into()
    }
}

/// Shortcuts on the left, folders on the right.
fn lower(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let shortcuts = shortcuts(app);
    let folders = folders(app);
    if app.window_width < STACK_BELOW {
        column![shortcuts, folders].spacing(skin.sp(3.0)).into()
    } else {
        row![container(shortcuts).width(Length::FillPortion(1)), container(folders).width(Length::FillPortion(1))].spacing(skin.sp(3.0)).into()
    }
}

fn section_title<'a>(skin: Skin, title: &'a str, trailing: Option<El<'a>>) -> El<'a> {
    let mut r = row![text(title).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).width(Length::Fill)].align_y(Alignment::Center);
    if let Some(t) = trailing {
        r = r.push(t);
    }
    r.into()
}

fn shortcuts(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let h = &app.config.hotkeys;
    let list: Vec<(Icon, Color, &str, &String, Action)> = vec![
        (Icon::History, hue::GREEN, "Save clip", &h.save_clip, Action::SaveClip),
        (Icon::CircleDot, hue::RED, "Start / stop recording", &h.toggle_recording, Action::ToggleRecording),
        (Icon::Camera, hue::ORANGE, "Screenshot", &h.screenshot, Action::Screenshot),
        (Icon::Scan, hue::YELLOW, "Screenshot a region", &h.screenshot_region, Action::ScreenshotRegion),
        (Icon::Mic, hue::BLUE, "Mute / unmute mic", &h.toggle_mic, Action::ToggleMic),
    ];
    let row_of = |(glyph, tint, name, keys, action): (Icon, Color, &'static str, &String, Action)| -> El<'_> {
        let on = h.is_on(action);
        row![icon_tile(skin, glyph, if on { tint } else { skin.faint() }, 30.0), text(name).style(Skin::colored(if on { skin.text } else { skin.faint() })).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(Length::Fill), super::settings::keycaps(skin, keys, on as u8 as f32)]
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
    };
    let mut col = Column::new().spacing(skin.sp(1.25));
    for (i, r) in list.into_iter().enumerate() {
        if i > 0 {
            col = col.push(super::divider(skin));
        }
        col = col.push(row_of(r));
    }
    let edit = button(skin, Kind::Ghost, Some(Icon::Pencil), "Change", Some(Message::OpenHotkeySettings), Size::Sm);
    column![section_title(skin, "Shortcuts", Some(edit)), container(col).padding(skin.sp(2.0)).width(Length::Fill).style(skin.card())].spacing(skin.sp(1.5)).into()
}

fn folders(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let mut entries: Vec<(Icon, Color, String, usize, Message)> = Vec::new();
    let starred = app.library.iter().filter(|i| i.starred).count();
    entries.push((Icon::Star, hue::YELLOW, "Favourites".into(), starred, Message::SetLibraryFilter(crate::app::LibraryFilter::Starred)));
    for f in app.folders.iter().take(7) {
        let n = app.library.iter().filter(|i| i.folder.as_ref() == Some(f)).count();
        let game = app.library.iter().any(|i| i.folder.as_ref() == Some(f) && i.game.eq_ignore_ascii_case(f));
        entries.push((if game { Icon::Gamepad2 } else { Icon::Folder }, super::library::folder_color(app, f), f.clone(), n, Message::SetLibraryFolder(Some(f.clone()))));
    }
    let tile = |(glyph, tint, name, n, msg): (Icon, Color, String, usize, Message)| -> El<'_> {
        pressable(
            row![
                icon_tile(skin, glyph, tint, 34.0),
                column![
                    text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).wrapping(iced::widget::text::Wrapping::None),
                    text(if n == 1 { "1 capture".to_string() } else { format!("{n} captures") }).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                ]
                .spacing(1)
                .width(Length::Fill)
                .clip(true),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .on_press(msg)
        .padding([12.0, 14.0])
        .width(Length::FillPortion(1))
        .speed(skin.motion)
        .style(skin.tile_i())
        .into()
    };
    let mut grid = Column::new().spacing(skin.sp(1.0));
    let mut it = entries.into_iter().map(tile).peekable();
    while it.peek().is_some() {
        let a = it.next().unwrap();
        let b = it.next().unwrap_or_else(|| space::horizontal().width(Length::FillPortion(1)).into());
        grid = grid.push(row![a, b].spacing(skin.sp(1.0)));
    }
    let all = button(skin, Kind::Ghost, Some(Icon::ChevronRight), "All clips", Some(Message::SelectTab(Tab::Clips)), Size::Sm);
    column![section_title(skin, "Folders", Some(all)), grid].spacing(skin.sp(1.5)).into()
}

/// Play a clip in Cinder's own player.
fn play(p: &std::path::Path) -> Message {
    Message::View(crate::viewer::ViewMsg::OpenWith(p.to_path_buf(), crate::viewer::Pane::Play))
}
