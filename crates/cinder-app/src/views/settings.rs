//! Settings: a category rail on the left and the selected page on the right.
//! Every page is built from the same rows, switches and pickers, and shows a
//! live preview of what its options do where that helps.

use super::Side::{Left, Right};
use super::{advanced, badge, cards, button, card, card_titled, divider, icon, overline, rows, section, segmented, setting, small_button, status_dot, subtitle, switch, El, Kind, Size};
use crate::app::{edit, fmt_duration, Cinder, Drawer, Message, SettingsPage};
use crate::icons::Icon;
use crate::library::{human_bytes, Totals};
use crate::style::{c, mix, Skin, Type};
use crate::transitions::spot;
use crate::widgets::{pill_track, pressable};
use cinder_core::config::{Capture, Config, Container, GameAction, GameRule, General, HotkeyBackend, ImageFormat, NotifyWhen};
use crate::update::UpdateState;
use cinder_core::ipc::Action;
use cinder_core::preset::{Codec, ColorRange, ColorSpace, EncoderBackend, EncoderProfile, HdrMode, Preset, RateControl};
use cinder_core::template::{self, CaptureKind, TemplateContext};
use cinder_core::theme::{Corner, Density, ThemeDef, ACCENT_SWATCHES};
use iced::font::Weight;
use iced::widget::{button as iced_button, column, container, row, scrollable, slider, space, text, text_input, Column, Row};
use iced::{Alignment, Border, Color, Length};
use std::fmt::Display;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let page = app.settings_page;
    let body = match page {
        SettingsPage::General => general(app),
        SettingsPage::Capture => capture(app),
        SettingsPage::Hotkeys => hotkeys(app),
        SettingsPage::Storage => storage(app),
        SettingsPage::Games => games(app),
        SettingsPage::Overlay => super::overlay::page(app),
        SettingsPage::Appearance => appearance(app),
    };
    // A calm header: the page's own icon, its name and what it covers; and
    // the search, which stays put while the page changes under it.
    let query = app.settings_search.trim();
    let (glyph, tint, title, blurb) = if query.is_empty() {
        (page.icon(), page.hue(), page.label(), page.blurb())
    } else {
        (Icon::Search, skin.accent, "Search", "Pick one to go to it")
    };
    let t = app.anim_progress(crate::app::Anim::SettingsPage);
    let name = row![
        super::icon_tile(skin, glyph, tint, 44.0),
        column![
            text(title).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).line_height(1.1),
            subtitle(skin, blurb),
        ]
        .spacing(4),
    ]
    .spacing(14)
    .align_y(Alignment::Center);
    let header = row![container(crate::transitions::reveal(name, t, 0.0, skin.bg)).width(Length::Fill), search_box(app)].spacing(skin.sp(2.0)).align_y(Alignment::Center);
    let body = if query.is_empty() { body } else { results(app, query) };
    let content = skin
        .page(container(body).padding(iced::Padding { top: 3.0, bottom: 12.0, left: 3.0, right: 0.0 }))
        .id(crate::find::PAGE)
        .height(Length::Fill);
    let content = crate::transitions::reveal(content, t, 8.0, skin.bg);
    let main = column![container(header).padding(iced::Padding { left: 3.0, right: skin.gutter(), ..Default::default() }), content].spacing(skin.sp(2.0));
    row![nav(app), container(main).width(Length::Fill)].spacing(skin.sp(3.0)).into()
}

/// How wide the cards on a settings page can be.
fn width(app: &Cinder) -> f32 {
    super::page_width(app) - nav_width(app) - app.skin.sp(3.0)
}

fn nav_width(app: &Cinder) -> f32 {
    if app.window_width < 1180.0 { 60.0 } else { 196.0 }
}

fn search_box(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let on = !app.settings_search.is_empty();
    let field = text_input("Search settings", &app.settings_search)
        .id(crate::find::INPUT)
        .on_input(Message::SettingsSearch)
        .on_submit(Message::SettingsFirst)
        .padding(iced::Padding { top: 9.0, bottom: 9.0, left: 34.0, right: 32.0 })
        .size(skin.type_size(Type::Label))
        .width(Length::Fill)
        .style(skin.input());
    let clear: El<'_> = if on {
        pressable(icon(Icon::X, 13.0, skin.muted)).on_press(Message::SettingsSearch(String::new())).padding(5).speed(skin.motion).style(skin.ghost_i()).into()
    } else {
        space::horizontal().width(0).into()
    };
    let over = row![icon(Icon::Search, 14.0, if on { skin.accent } else { skin.muted }), space::horizontal(), clear]
        .padding(iced::Padding { left: 12.0, right: 6.0, ..Default::default() })
        .align_y(Alignment::Center)
        .height(Length::Fill);
    container(iced::widget::stack![field, over]).width(if app.window_width < 1000.0 { 200.0 } else { 280.0 }).into()
}

/// What the search found, best first: where each is, and a click to go there.
fn results<'a>(app: &'a Cinder, query: &str) -> El<'a> {
    use crate::find::{Place, INDEX};
    let skin = app.skin;
    let found = crate::find::search(query);
    if found.is_empty() {
        return super::empty_state(skin, Icon::Search, "No setting like that", "Try another word, such as \"microphone\", \"quality\" or \"folder\".", None);
    }
    let list = Column::with_children(found.into_iter().enumerate().map(|(n, i)| {
        let e = &INDEX[i];
        let (glyph, tint) = match e.place {
            Place::Settings(p) => (p.icon(), p.hue()),
            Place::Audio => (Icon::AudioLines, super::hue::GREEN),
        };
        let place = if e.advanced { format!("{} › Advanced", e.place.label()) } else { e.place.label().to_string() };
        let mut line = row![
            super::icon_tile(skin, glyph, tint, 32.0),
            column![
                text(e.label).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                text(place).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2)
            .width(Length::Fill),
        ]
        .spacing(14)
        .align_y(Alignment::Center);
        if n == 0 {
            line = line.push(text("Enter").size(skin.type_size(Type::Caption)).style(skin.faint_text()));
        }
        pressable(line.push(icon(Icon::ChevronRight, 15.0, skin.muted))).on_press(Message::SettingsGo(i)).padding([9.0, 12.0]).width(Length::Fill).speed(skin.motion).style(skin.row_i()).into()
    }))
    .spacing(2);
    container(list).padding(skin.sp(1.0)).width(Length::Fill).style(skin.card()).into()
}

fn nav(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let compact = nav_width(app) < 100.0;
    let items = Column::with_children(SettingsPage::ALL.iter().map(|&p| {
        let selected = app.settings_page == p && app.settings_search.trim().is_empty();
        let mut r = Row::new().spacing(12).align_y(Alignment::Center).push(icon(p.icon(), 16.0, if selected { p.hue() } else { Color { a: 0.8, ..p.hue() } }));
        if !compact {
            r = r.push(text(p.label()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)));
        }
        pressable(r).on_press(Message::SelectSettings(p)).selected(selected).padding([9.0, 12.0]).width(Length::Fill).speed(skin.motion).style(skin.nav_i()).into()
    }))
    .spacing(2);
    let track = pill_track(items, SettingsPage::ALL.iter().position(|p| *p == app.settings_page).filter(|_| app.settings_search.trim().is_empty()))
        .background(skin.wash(if skin.dark { 0.07 } else { 0.06 }))
        .border(Border { radius: skin.radius.into(), ..Border::default() })
        .speed(skin.motion);
    let mut col = column![].spacing(skin.sp(1.0));
    if !compact {
        col = col.push(overline(skin, "Settings"));
    }
    container(col.push(track)).width(nav_width(app)).into()
}

pub(super) fn pick<'a, T>(skin: Skin, options: impl std::borrow::Borrow<[T]> + 'a, selected: Option<T>, on: impl Fn(T) -> Message + 'a) -> El<'a>
where
    T: ToString + PartialEq + Clone + 'a,
{
    let opts: &[T] = options.borrow();
    let at = selected.as_ref().and_then(|s| opts.iter().position(|o| o == s));
    let label = selected.as_ref().map(|s| s.to_string()).unwrap_or_else(|| "Choose…".into());
    super::dropdown::dropdown(skin, label, opts.iter().map(|o| (o.to_string(), on(o.clone()))).collect(), at)
}

pub(super) fn slide<'a>(skin: Skin, range: std::ops::RangeInclusive<f32>, value: f32, step: f32, label: String, on: impl Fn(f32) -> Message + 'a) -> El<'a> {
    row![
        slider(range, value, on).step(step).width(super::SLIDER_W).style(skin.slider()),
        text(label).size(skin.type_size(Type::Label)).font(skin.mono()).width(super::READOUT_W).align_x(Alignment::End).wrapping(text::Wrapping::None),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn input<'a>(skin: Skin, placeholder: &'a str, value: &str, width: f32, on: impl Fn(String) -> Message + 'a) -> El<'a> {
    text_input(placeholder, value).on_input(on).padding([7, 10]).size(skin.type_size(Type::Label)).width(width).style(skin.input()).into()
}

// ---- helpers ---------------------------------------------------------------

/// Numeric text field. Empty input counts as zero so you can retype a value;
/// anything that doesn't parse is ignored.
fn num<'a, T>(skin: Skin, value: T, set: impl Fn(&mut Config, T) + Send + Sync + Clone + 'static) -> El<'a>
where
    T: FromStr + Display + Default + Copy + Send + Sync + 'static,
{
    text_input("", &value.to_string())
        .on_input(move |s| {
            let set = set.clone();
            let parsed = if s.trim().is_empty() { Some(T::default()) } else { s.trim().parse::<T>().ok() };
            match parsed {
                Some(v) => edit(move |c| set(c, v)),
                None => Message::Noop,
            }
        })
        .width(110)
        .padding([7, 10])
        .size(skin.type_size(Type::Label))
        .style(skin.input())
        .into()
}

/// Edit a field of the custom profile. Editing switches the preset to
/// Custom, starting from whatever preset was active.
pub fn custom(f: impl Fn(&mut EncoderProfile) + Send + Sync + 'static) -> Message {
    edit(move |c| {
        if c.capture.preset != Preset::Custom {
            c.capture.custom = c.capture.profile();
            c.capture.preset = Preset::Custom;
        }
        f(&mut c.capture.custom)
    })
}

fn custom_num<'a, T>(skin: Skin, value: T, set: impl Fn(&mut EncoderProfile, T) + Send + Sync + Clone + 'static) -> El<'a>
where
    T: FromStr + Display + Default + Copy + Send + Sync + 'static,
{
    num(skin, value, move |c, v| {
        if c.capture.preset != Preset::Custom {
            c.capture.custom = c.capture.profile();
            c.capture.preset = Preset::Custom;
        }
        set(&mut c.capture.custom, v)
    })
}

fn path_input<'a>(skin: Skin, value: &'a std::path::Path, set: impl Fn(&mut Config, PathBuf) + Send + Sync + Clone + 'static) -> El<'a> {
    row![
        text_input("", &value.to_string_lossy())
            .on_input(move |s| {
                let set = set.clone();
                edit(move |c| set(c, PathBuf::from(&s)))
            })
            .width(super::CONTROL_W - 40.0)
            .padding([7, 10])
            .size(skin.type_size(Type::Label))
            .style(skin.input()),
        super::icon_button(skin, Icon::FolderOpen, Some(Message::OpenPath(value.to_path_buf()))),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}


/// A small heading over a group of rows inside "Advanced".
pub(super) fn subsection<'a>(skin: Skin, title: &str, items: Vec<El<'a>>) -> El<'a> {
    column![overline(skin, title), rows(skin, items)].spacing(skin.sp(1.25)).into()
}

/// How many of these are true: the settings no longer at their defaults.
pub(super) fn changed(differs: &[bool]) -> usize {
    differs.iter().filter(|d| **d).count()
}

// ---- pages -----------------------------------------------------------------

fn general(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let g = &app.config.general;
    let ipc_line = match &app.ipc_socket {
        Some(Ok(p)) => format!("Listening on {}", p.display()),
        Some(Err(e)) => format!("Unavailable: {e}"),
        None => "Starting…".into(),
    };
    let startup = section(
        skin,
        "Startup and window",
        rows(
            skin,
            vec![
                setting(skin, "Start when you log in", "So you're always ready to clip.", switch(skin, g.start_on_login, |v| edit(move |c| c.general.start_on_login = v))),
                setting(skin, "Start hidden in the tray", "Capture still runs.", switch(skin, g.start_minimized, |v| edit(move |c| c.general.start_minimized = v))),
                setting(
                    skin,
                    "Closing the window",
                    "In the tray, the buffer keeps going.",
                    segmented(
                        skin,
                        &[(cinder_core::config::CloseAction::Ask, "Ask"), (cinder_core::config::CloseAction::Tray, "Keep in tray"), (cinder_core::config::CloseAction::Quit, "Quit")],
                        g.on_close,
                        |v| edit(move |c| c.general.on_close = v),
                    ),
                ),
                setting(skin, "Quit Cinder", "Stops capturing and closes.", button(skin, Kind::Danger, Some(Icon::Power), "Quit", Some(Message::Run(Action::Quit)), Size::Sm)),
            ],
        ),
    );
    let fb = &app.config.feedback;
    let sound_name = match &fb.sound_file {
        Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        None => "Built-in chime".into(),
    };
    let mut sound_controls = Row::new().spacing(8).align_y(Alignment::Center).push(text(sound_name).size(skin.type_size(Type::Label)).font(skin.mono()));
    sound_controls = sound_controls.push(button(skin, Kind::Secondary, Some(Icon::Upload), "Choose file…", Some(Message::PickSaveSound), Size::Sm));
    if fb.sound_file.is_some() {
        sound_controls = sound_controls.push(small_button(skin, "Use chime", edit(|c| c.feedback.sound_file = None)));
    }
    let play = row![
        super::icon_button(skin, Icon::Play, Some(Message::TestSaveSound)),
        switch(skin, fb.sound, |v| edit(move |c| c.feedback.sound = v)),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let feedback = section(
        skin,
        "When something is saved",
        rows(
            skin,
            vec![
                setting(skin, "Play a sound", "Heard without leaving the game.", play),
                setting(skin, "Sound volume", "", slide(skin, 0.0..=1.0, fb.sound_volume, 0.05, format!("{:.0}%", fb.sound_volume * 100.0), |v| edit(move |c| c.feedback.sound_volume = v))),
                setting(skin, "Desktop notifications", "Play or copy the clip from there.", pick(skin, &NotifyWhen::ALL[..], Some(fb.notify), |v| edit(move |c| c.feedback.notify = v))),
            ],
        ),
    );
    let up = &app.config.updates;
    let up_status = match &app.update {
        UpdateState::Idle => "Not checked yet".to_string(),
        UpdateState::Checking => "Checking…".into(),
        UpdateState::UpToDate => format!("Up to date ({})", crate::update::VERSION),
        UpdateState::Available(r) => format!("Cinder {} is available", r.version),
        UpdateState::Failed(e) => format!("Last check failed: {e}"),
    };
    let updates = section(
        skin,
        "Updates",
        rows(
            skin,
            vec![
                setting(skin, "Check for updates", "Once a day. Nothing installs without asking.", switch(skin, up.check, |v| edit(move |c| c.updates.check = v))),
                row![
                    text(up_status).size(skin.type_size(Type::Label)).width(Length::Fill),
                    button(skin, Kind::Secondary, Some(Icon::RefreshCw), "Check now", (app.update != UpdateState::Checking).then_some(Message::CheckUpdates(true)), Size::Sm),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into(),
            ],
        ),
    );

    // Tray actions: tick the ones you want, shown in this order.
    let chosen = &g.tray_actions;
    let choices = Column::with_children(General::TRAY_CHOICES.iter().map(|&a| {
        let on = chosen.contains(&a);
        setting(
            skin,
            action_label(a),
            "",
            switch(skin, on, move |v| {
                edit(move |c| {
                    let list = &mut c.general.tray_actions;
                    if v && !list.contains(&a) {
                        list.push(a);
                    } else if !v {
                        list.retain(|x| *x != a);
                    }
                })
            }),
        )
    }))
    .spacing(skin.sp(1.25));
    let preview = tray_preview(app);
    let tray = spot(skin, "Tray menu", 8.0, column![overline(skin, "Tray menu"), row![choices.width(Length::Fill), preview].spacing(skin.sp(3.0))].spacing(skin.sp(1.25)));

    let socket = column![
        overline(skin, "Control socket"),
        row![status_dot(skin, if matches!(app.ipc_socket, Some(Ok(_))) { skin.success } else { skin.warning }, 7.0), text(ipc_line).size(skin.type_size(Type::Label)).font(skin.mono())].spacing(8).align_y(Alignment::Center),
        text("For cinder-ctl and your desktop's own keybinds.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
    ]
    .spacing(skin.sp(1.0));
    let socket = spot(skin, "Control socket", 8.0, socket);

    let more = column![
        subsection(
            skin,
            "Sound and setup",
            vec![
                super::setting_block(skin, "Sound file", "OGG, Opus, WAV, MP3 or FLAC, up to 4 seconds.", sound_controls),
                setting(skin, "First-run setup", "Resets all settings and runs setup again.", button(skin, Kind::Secondary, Some(Icon::Sparkles), "Run setup again…", Some(Message::RunSetup), Size::Sm)),
            ],
        ),
        tray,
        socket,
    ]
    .spacing(skin.sp(3.0));
    let dflt = Config::default();
    let count = changed(&[fb.sound_file != dflt.feedback.sound_file, g.tray_actions != dflt.general.tray_actions]);
    let page = cards(skin, width(app), vec![(Left, startup), (Right, feedback), (Right, updates)]);
    column![page, advanced(app, Drawer::General, "Sound file, tray menu, setup, control socket", count, more)].spacing(skin.sp(2.0)).into()
}

fn action_label(a: Action) -> &'static str {
    match a {
        Action::SaveClip => "Save clip",
        Action::SaveClipFor(_) => "Save a shorter clip",
        Action::ToggleRecording => "Start / stop recording",
        Action::TogglePause => "Pause / resume recording",
        Action::Screenshot => "Screenshot",
        Action::ScreenshotRegion => "Screenshot a region",
        Action::ScreenshotWindow => "Screenshot a window",
        Action::ToggleMic => "Mute / unmute microphone",
        Action::ToggleReplay => "Pause / start replay buffer",
        Action::StartRecording => "Start recording",
        Action::StopRecording => "Stop recording",
        Action::Show => "Open",
        Action::Quit => "Quit",
    }
}

/// A drawing of the tray menu as it will look.
fn tray_preview(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let (color, headline, _) = super::status_line(app);
    let line = |glyph: Option<Icon>, label: String, muted: bool| -> El<'_> {
        let mut r = Row::new().spacing(10).align_y(Alignment::Center);
        if let Some(g) = glyph {
            r = r.push(icon(g, 14.0, skin.muted));
        }
        r = r.push(text(label).size(skin.type_size(Type::Caption) + 0.5).style(Skin::colored(if muted { skin.muted } else { skin.text })));
        container(r).padding([5, 10]).into()
    };
    let mut col = column![container(row![status_dot(skin, color, 7.0), text(headline).size(skin.type_size(Type::Caption) + 0.5).font(skin.weight(Weight::Medium))].spacing(8).align_y(Alignment::Center)).padding([6, 10]), divider(skin)].spacing(2);
    for &a in &app.config.general.tray_actions {
        col = col.push(line(Some(tray_icon(a)), action_label(a).to_string(), false));
    }
    col = col
        .push(divider(skin))
        .push(line(Some(Icon::Check), "Replay buffer".into(), false))
        .push(line(Some(if app.config.audio.mic_enabled { Icon::Check } else { Icon::MicOff }), "Microphone".into(), false))
        .push(divider(skin))
        .push(line(None, "Open".into(), true))
        .push(line(None, "Quit".into(), true));
    column![overline(skin, "Preview"), container(col).padding(6).width(250).style(skin.popover())].spacing(8).into()
}

fn tray_icon(a: Action) -> Icon {
    match a {
        Action::SaveClip | Action::SaveClipFor(_) => Icon::History,
        Action::ToggleRecording | Action::StartRecording | Action::StopRecording => Icon::CircleDot,
        Action::TogglePause => Icon::Pause,
        Action::Screenshot => Icon::Camera,
        Action::ScreenshotRegion => Icon::Scan,
        Action::ScreenshotWindow => Icon::AppWindow,
        Action::ToggleMic => Icon::Mic,
        Action::ToggleReplay => Icon::RefreshCw,
        Action::Show => Icon::Monitor,
        Action::Quit => Icon::Power,
    }
}

fn capture(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let p = cap.profile();
    let est = cap.buffer_estimate();
    let over_ram = est.total > cap.replay_ram_limit_mb as u64 * 1_000_000;

    let tiles: Vec<El<'_>> = Preset::ALL.iter().map(|&pr| {
        let selected = cap.preset == pr;
        let prof = pr.profile();
        let (name, glyph) = match pr {
            Preset::Balanced1080p60 => ("Balanced", Icon::Gauge),
            Preset::Light720p60 => ("Light", Icon::Cpu),
            Preset::Sharp1440p60 => ("Sharp", Icon::Monitor),
            Preset::High1440p120 => ("High refresh", Icon::Zap),
            Preset::Quality4k60 => ("4K quality", Icon::Sparkles),
            Preset::SmallFiles => ("Small files", Icon::HardDrive),
            Preset::MotionBlur => ("Motion blur source", Icon::WandSparkles),
            Preset::Custom => ("Custom", Icon::SlidersHorizontal),
        };
        let detail = if pr == Preset::Custom { "Your own values".to_string() } else { format!("{}p · {} fps · {}", prof.height, prof.fps, prof.codec) };
        pressable(
            column![
                icon(glyph, 16.0, if selected { skin.accent } else { skin.muted }),
                text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)),
                text(detail).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(4),
        )
        .on_press(if pr == Preset::Custom { Message::OwnQuality } else { edit(move |c| c.capture.preset = pr) })
        .selected(selected)
        .padding([12.0, 14.0])
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.tile_i())
        .into()
    }).collect();
    // Three equal columns that fill the card, whatever its width.
    let mut grid = Column::new().spacing(skin.sp(1.0));
    let mut tiles = tiles.into_iter().peekable();
    while tiles.peek().is_some() {
        let mut r = Row::new().spacing(skin.sp(1.0));
        for _ in 0..3 {
            r = r.push(tiles.next().unwrap_or_else(|| space::horizontal().into()));
        }
        grid = grid.push(r);
    }
    let presets = grid;

    let replay_hint = match (over_ram, cap.replay_spill_to_disk) {
        (true, true) => "Over your memory limit, so the oldest part goes to disk.",
        (true, false) => "Over your memory limit, so you'll get less than this.",
        _ => "",
    };
    let ram_hint = if cap.replay_spill_to_disk { "Older footage moves to disk." } else { "Footage past this is dropped." };
    let (screen_color, screen_text) = match app.status.capture {
        cinder_engine::CaptureState::Live => (skin.success, "Sharing your screen"),
        cinder_engine::CaptureState::Paused => (skin.muted, "Shared, paused while nothing is recording"),
        cinder_engine::CaptureState::Starting => (skin.accent, "Waiting for your desktop"),
        cinder_engine::CaptureState::Off => (skin.muted, "Not sharing"),
    };
    // Named as the system calls it ("OMEN 27q · DP-2") once one is shared.
    let screen_text = match (&app.status.screen, app.status.capture) {
        (Some(name), cinder_engine::CaptureState::Live) => format!("Sharing {name}{}", super::screen_sizes(app)),
        (Some(name), cinder_engine::CaptureState::Paused) => format!("{name}, paused while nothing records"),
        _ => screen_text.to_string(),
    };
    // The screen's name can be long, so it sits under the label where it has room.
    let screen = row![
        status_dot(skin, screen_color, 8.0),
        text(screen_text).size(skin.type_size(Type::Label)).width(Length::Fill),
        button(skin, Kind::Secondary, Some(Icon::Monitor), "Choose screen…", Some(Message::ReselectScreen), Size::Sm),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let recording = section(
        skin,
        "Replay and recording",
        rows(
            skin,
            vec![
                super::setting_block(skin, "Screen", "", screen),
                setting(skin, "Replay buffer", "Keeps the last few minutes ready to save.", switch(skin, cap.replay_enabled, |v| edit(move |c| c.capture.replay_enabled = v))),
                setting(
                    skin,
                    "Buffer length",
                    replay_hint,
                    slide(skin, *Capture::REPLAY_RANGE.start() as f32..=*Capture::REPLAY_RANGE.end() as f32, cap.replay_seconds as f32, 5.0, fmt_duration(Duration::from_secs(cap.replay_seconds as u64)), |v| {
                        edit(move |c| c.capture.replay_seconds = ((v / 5.0).round() * 5.0) as u32)
                    }),
                ),
                buffer_estimate(app),
                setting(skin, "Clip length", "How much each Save clip keeps.", clip_length(app)),
            ],
        ),
    );

    let privacy = section(
        skin,
        "Privacy",
        rows(
            skin,
            vec![
                super::setting_block(
                    skin,
                    "Never record these apps",
                    "Capture pauses while one of these is in focus.",
                    blocklist(app),
                ),
                setting(
                    skin,
                    "Only capture games",
                    "Capture pauses while you are not in a game.",
                    switch(skin, cap.games_only, |v| edit(move |c| c.capture.games_only = v)),
                ),
            ],
        ),
    );

    let buffer = subsection(
        skin,
        "Buffer",
        vec![
            setting(skin, "Clear the buffer after saving", "So the next clip never repeats footage.", switch(skin, cap.clear_after_save, |v| edit(move |c| c.capture.clear_after_save = v))),
            setting(skin, "Memory limit", ram_hint, slide(skin, 256.0..=8192.0, cap.replay_ram_limit_mb as f32, 256.0, format!("{:.1} GB", cap.replay_ram_limit_mb as f32 / 1000.0), |v| edit(move |c| c.capture.replay_ram_limit_mb = v as u32))),
            setting(skin, "Spill to disk", "Long buffers without more memory.", switch(skin, cap.replay_spill_to_disk, |v| edit(move |c| c.capture.replay_spill_to_disk = v))),
            setting(skin, "Include the buffer in recordings", "Recordings start a little before you press record.", switch(skin, cap.include_buffer_in_recordings, |v| edit(move |c| c.capture.include_buffer_in_recordings = v))),
        ],
    );

    let files = subsection(
        skin,
        "Files",
        vec![
            setting(skin, "Container", "MKV survives crashes; MP4 plays everywhere.", segmented(skin, &[(Container::Mkv, "MKV"), (Container::Mp4, "MP4")], cap.container, |v| edit(move |c| c.capture.container = v))),
            setting(skin, "Also save an MP4 copy", "Made in seconds, no quality lost.", switch(skin, cap.auto_convert_mp4, |v| edit(move |c| c.capture.auto_convert_mp4 = v))),
            setting(skin, "Screenshot format", "", segmented(skin, &[(ImageFormat::Png, "PNG"), (ImageFormat::Webp, "WebP"), (ImageFormat::Jpg, "JPG")], cap.screenshot_format, |v| edit(move |c| c.capture.screenshot_format = v))),
            setting(skin, "Copy screenshots to the clipboard", "", switch(skin, cap.screenshot_to_clipboard, |v| edit(move |c| c.capture.screenshot_to_clipboard = v))),
        ],
    );

    // For systems where the defaults don't suit: another card, or drivers
    // that trip over frames shared on the GPU.
    let gpus = cinder_engine::media::video_enc::gpus();
    let mut gpu_items: Vec<(String, Message)> = vec![("Automatic".into(), edit(|c| c.capture.gpu_device = None))];
    gpu_items.extend(gpus.iter().map(|g| {
        let node = g.node.clone();
        (g.name.clone(), edit(move |c| c.capture.gpu_device = Some(node.clone())))
    }));
    let gpu_at = match &cap.gpu_device {
        None => Some(0),
        Some(d) => gpus.iter().position(|g| &g.node == d).map(|i| i + 1),
    };
    let gpu_label = gpu_at.and_then(|i| gpu_items.get(i)).map(|(l, _)| l.clone()).unwrap_or_else(|| "Automatic".into());
    let mut graphics_rows = vec![setting(
        skin,
        "Capture method",
        "Use Copy frames if you see glitches or black.",
        segmented(skin, &[(true, "On the graphics card"), (false, "Copy frames")], cap.gpu_capture, |v| edit(move |c| c.capture.gpu_capture = v)),
    )];
    if gpus.len() > 1 || cap.gpu_device.is_some() {
        graphics_rows.push(setting(skin, "Graphics card", "Applies after a restart.", super::dropdown::dropdown(skin, gpu_label, gpu_items, gpu_at)));
    }
    let graphics = subsection(skin, "Graphics", graphics_rows);

    let in_use = if app.status.encoder.is_empty() { format!("{:?} (chosen when capture starts)", p.backend) } else { app.status.encoder.clone() };
    let encoder = column![
        overline(skin, "Encoder"),
        text(format!("In use: {in_use}.")).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        encoder_pro(app, &p),
    ]
    .spacing(skin.sp(1.25));
    let more = column![buffer, files, graphics, encoder].spacing(skin.sp(3.0));
    let d = Capture::default();
    let count = changed(&[
        cap.clear_after_save != d.clear_after_save,
        cap.replay_ram_limit_mb != d.replay_ram_limit_mb,
        cap.replay_spill_to_disk != d.replay_spill_to_disk,
        cap.include_buffer_in_recordings != d.include_buffer_in_recordings,
        cap.container != d.container,
        cap.auto_convert_mp4 != d.auto_convert_mp4,
        cap.screenshot_format != d.screenshot_format,
        cap.screenshot_to_clipboard != d.screenshot_to_clipboard,
        cap.gpu_capture != d.gpu_capture,
        cap.gpu_device != d.gpu_device,
        cap.preset == Preset::Custom,
    ]);

    let quality = card_titled(skin, "Quality preset", None, column![presets, own_quality(app)]);
    column![cards(skin, width(app), vec![(Left, quality), (Right, recording), (Left, privacy)]), advanced(app, Drawer::Capture, "Buffer limits, files, graphics, encoder", count, more)]
        .spacing(skin.sp(2.0))
        .into()
}

/// The Custom preset's sliders, unfolding under the presets. They show what
/// they are at while dragged; the quality changes when let go.
pub(super) fn own_quality(app: &Cinder) -> El<'_> {
    use crate::app::QualityDraft;
    let skin = app.skin;
    let p = app.config.capture.profile();
    let d = app.quality_draft.unwrap_or(QualityDraft::of(&p));
    let slider_of = |stops: &'static [u32], value: u32, label: String, set: fn(&mut QualityDraft, u32)| -> El<'_> {
        // The nearest stop, where a value of one's own lies between two.
        let at = (0..stops.len()).min_by_key(|i| stops[*i].abs_diff(value)).unwrap_or(0);
        row![
            slider(0.0..=(stops.len() - 1) as f32, at as f32, move |v| {
                let mut d = d;
                set(&mut d, stops[(v.round() as usize).min(stops.len() - 1)]);
                Message::QualityDraft(d)
            })
            .step(1.0_f32)
            .on_release(Message::QualityDone(None))
            .width(Length::Fill)
            .style(skin.slider()),
            text(label).size(skin.type_size(Type::Label)).font(skin.mono()).width(118).align_x(Alignment::End).wrapping(text::Wrapping::None),
        ]
        .spacing(14)
        .align_y(Alignment::Center)
        .into()
    };
    fn line<'a>(skin: Skin, name: &'static str, control: El<'a>) -> El<'a> {
        row![text(name).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)).width(104), control].spacing(12).align_y(Alignment::Center).into()
    }
    let size = slider_of(&HEIGHTS, d.height, format!("{}×{}", d.width, d.height), |d, h| (d.width, d.height) = (width_for((d.width, d.height), h), h));
    let fps = slider_of(&RATES, d.fps, format!("{} fps", d.fps), |d, v| d.fps = v);
    let rate = slider_of(&MEGABITS, d.kbps / 1000, format!("{} Mb/s", d.kbps / 1000), |d, v| d.kbps = v * 1000);
    let (words, warn) = quality_words(d);
    let limit = p.rate_control == RateControl::Quality;
    let about = row![
        icon(if warn { Icon::CircleAlert } else { Icon::Info }, 14.0, if warn { skin.warning } else { skin.muted }),
        text(format!("{}{} a minute. {words}", if limit { "Up to " } else { "" }, human_bytes(d.kbps as u64 * 1000 / 8 * 60))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let body = container(column![line(skin, "Size", size), line(skin, "Smoothness", fps), line(skin, if limit { "Bitrate limit" } else { "Bitrate" }, rate), about].spacing(skin.sp(1.5))).padding(skin.sp(2.0)).width(Length::Fill).style(skin.well());
    crate::transitions::fold(container(body).padding(iced::Padding { top: skin.sp(1.5), ..Default::default() }), app.drawer_progress(Drawer::Quality)).into()
}

const HEIGHTS: [u32; 6] = [480, 720, 900, 1080, 1440, 2160];
const RATES: [u32; 11] = [30, 48, 60, 75, 90, 100, 120, 144, 165, 200, 240];
const MEGABITS: [u32; 19] = [2, 4, 6, 8, 10, 12, 15, 20, 25, 28, 35, 40, 50, 60, 70, 80, 100, 120, 150];

/// The width that goes with `h`, in the shape it has now.
fn width_for((w, was): (u32, u32), h: u32) -> u32 {
    let shape = w as f64 / was.max(1) as f64;
    // The usual shapes exactly, so going back and forth never drifts.
    let shape = [16.0 / 9.0, 16.0 / 10.0, 4.0 / 3.0, 43.0 / 18.0, 32.0 / 9.0].into_iter().find(|s: &f64| (s - shape).abs() < 0.02).unwrap_or(shape);
    ((h as f64 * shape / 2.0).round() as u32 * 2).clamp(2, 7680)
}

/// Whether the bitrate suits the size and frame rate, in plain words.
fn quality_words(d: crate::app::QualityDraft) -> (&'static str, bool) {
    let per_pixel = d.kbps as f64 * 1000.0 / (d.width as f64 * d.height as f64 * d.fps as f64).max(1.0);
    match per_pixel {
        x if x < 0.04 => ("Too little for this size: fast scenes will look blocky.", true),
        x if x < 0.08 => ("A bit low for this size. Fast scenes may look soft.", false),
        x if x < 0.35 => ("A good fit for this size.", false),
        _ => ("More than this size needs.", false),
    }
}

/// Total memory, from `/proc/meminfo`.
fn system_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = info.lines().find(|l| l.starts_with("MemTotal:"))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// What the buffer will cost: RAM, disk and frame memory, worked out live
/// from the resolution, frame rate, bitrate, bit depth, HDR and limits.
pub(super) fn buffer_estimate(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let est = cap.buffer_estimate();
    let p = cap.profile();
    let by_quality = p.rate_control == RateControl::Quality;
    let mut first = format!("{} {} in RAM", if by_quality { "Up to" } else { "≈" }, human_bytes(est.ram));
    if est.disk > 0 {
        first.push_str(&format!(" + {} on disk", human_bytes(est.disk)));
    }
    first.push_str(&format!(
        " · ≈ {} of {} for frames being encoded",
        human_bytes(est.frames),
        if est.frames_on_gpu { "video memory" } else { "RAM" }
    ));
    let depth = if p.hdr != HdrMode::Off { "10-bit HDR".to_string() } else { format!("{}-bit", p.bit_depth) };
    let mut detail = format!("{}×{} at {} fps, {}, {}{} a minute", p.width, p.height, p.fps, depth, if by_quality { "up to " } else { "" }, human_bytes(est.per_second * 60));
    let share = system_memory().map(|total| est.ram as f64 / total as f64).unwrap_or(0.0);
    let mut warn = false;
    if share > 0.25 {
        warn = true;
        detail = format!("That's {:.0}% of your memory. Lower the memory limit{}.", share * 100.0, if cap.replay_spill_to_disk { "" } else { " or turn on Spill to disk" });
    } else if est.holds_secs + 1 < cap.replay_seconds {
        warn = true;
        detail = format!("Your limits hold about {} of footage, so the buffer will be that long.", fmt_duration(Duration::from_secs(est.holds_secs as u64)));
    }
    let color = if warn { skin.warning } else { skin.accent };
    let (warn_text, muted_text) = (Skin::colored(skin.warning), skin.muted_text());
    let (warn_box, well) = (skin.highlight(skin.warning), skin.well());
    container(
        row![
            icon(if warn { Icon::CircleAlert } else { Icon::Gauge }, 16.0, color),
            column![
                text(first).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
                text(detail).size(skin.type_size(Type::Caption)).style(move |t: &iced::Theme| if warn { warn_text(t) } else { muted_text(t) }),
            ]
            .spacing(3),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding([10, 14])
    .width(Length::Fill)
    .style(move |t: &iced::Theme| if warn { warn_box(t) } else { well(t) })
    .into()
}

/// Whole buffer, or a shorter default clip.
fn clip_length(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let whole = cap.clip_seconds.is_none();
    let mode = segmented(skin, &[(true, "Whole buffer"), (false, "Shorter")], whole, |w| {
        edit(move |c| c.capture.clip_seconds = if w { None } else { Some((c.capture.replay_seconds / 2).max(Capture::MIN_CLIP_SECS)) })
    });
    if whole {
        return mode;
    }
    let max = cap.replay_seconds.max(Capture::MIN_CLIP_SECS + 5) as f32;
    let len = cap.clip_length();
    column![
        mode,
        slide(skin, Capture::MIN_CLIP_SECS as f32..=max, len as f32, 5.0, fmt_duration(Duration::from_secs(len as u64)), |v| {
            edit(move |c| c.capture.clip_seconds = Some((((v / 5.0).round() * 5.0) as u32).max(Capture::MIN_CLIP_SECS)))
        }),
    ]
    .spacing(8)
    .align_x(Alignment::End)
    .into()
}

fn encoder_pro<'a>(app: &'a Cinder, p: &EncoderProfile) -> El<'a> {
    let skin = app.skin;
    let is_custom = app.config.capture.preset == Preset::Custom;
    let note = if is_custom {
        "Custom profile. Every change is saved straight away.".to_string()
    } else {
        format!("Showing \"{}\". Changing anything switches to Custom, starting from these values.", app.config.capture.preset)
    };
    let group = |title: &'a str, items: Vec<El<'a>>| -> El<'a> { column![overline(skin, title), rows(skin, items)].spacing(skin.sp(1.25)).into() };

    let fps_chips = Row::with_children([30u32, 60, 120, 144, 165, 240].into_iter().map(|f| super::chip(skin, f.to_string(), None, p.fps == f, custom(move |p| p.fps = f)))).spacing(6);
    let video = group(
        "Video",
        vec![
            setting(skin, "Resolution", "", row![custom_num(skin, p.width, |p, v| p.width = v), text("×").style(skin.muted_text()), custom_num(skin, p.height, |p, v| p.height = v)].spacing(8).align_y(Alignment::Center)),
            setting(skin, "Frame rate", "Any value from 1 to 240.", custom_num(skin, p.fps, |p, v| p.fps = v)),
            setting(skin, "Common frame rates", "", fps_chips),
        ],
    );
    let encoder = group(
        "Codec",
        vec![
            setting(skin, "Encoder", "Auto picks the right one for your graphics card.", pick(skin, &EncoderBackend::ALL[..], Some(p.backend), |v| custom(move |p| p.backend = v))),
            setting(skin, "Codec", "", pick(skin, &Codec::ALL[..], Some(p.codec), |v| custom(move |p| p.codec = v))),
            setting(skin, "Encoder preset", "p1 to p7 or ultrafast to veryslow. Empty is default.", input(skin, "default", &p.encoder_preset, super::CONTROL_W, |s| custom(move |p| p.encoder_preset = s.trim().to_owned()))),
        ],
    );
    let mut rc_rows = vec![setting(skin, "Rate control", "", pick(skin, &RateControl::ALL[..], Some(p.rate_control), |v| custom(move |p| p.rate_control = v)))];
    if p.rate_control.uses_bitrate() {
        rc_rows.push(setting(skin, "Target bitrate (kbps)", "", custom_num(skin, p.bitrate_kbps, |p, v| p.bitrate_kbps = v)));
        rc_rows.push(setting(skin, "Max bitrate (kbps)", "Peak allowed in VBR.", custom_num(skin, p.max_bitrate_kbps, |p, v| p.max_bitrate_kbps = v)));
    } else {
        if p.rate_control == RateControl::Quality {
            rc_rows.push(setting(skin, "Bitrate limit (kbps)", "Calm scenes take far less.", custom_num(skin, p.bitrate_kbps, |p, v: u32| (p.bitrate_kbps, p.max_bitrate_kbps) = (v, v / 2 * 3))));
        }
        rc_rows.push(setting(skin, "Quality (QP)", "Lower is better and bigger. 18 to 28 is typical.", custom_num(skin, p.qp, |p, v| p.qp = v)));
    }
    let rate = group("Rate control", rc_rows);
    let frames = group(
        "Frame structure",
        vec![
            setting(skin, "Keyframe interval (seconds)", "1 s keeps clip starts precise.", custom_num(skin, p.keyframe_interval_s, |p, v| p.keyframe_interval_s = v)),
            setting(skin, "B-frames", "0 is safest for hardware encoders.", custom_num(skin, p.b_frames, |p, v| p.b_frames = v)),
        ],
    );
    let colour = group(
        "Colour",
        vec![
            setting(skin, "Bit depth", "10-bit needs HEVC or AV1.", segmented(skin, &[(8u8, "8-bit"), (10u8, "10-bit")], p.bit_depth, |v| custom(move |p| p.bit_depth = v))),
            setting(skin, "Colour range", "", segmented(skin, &[(ColorRange::Limited, "Limited"), (ColorRange::Full, "Full")], p.color_range, |v| custom(move |p| p.color_range = v))),
            setting(skin, "Colour space", "SDR files only; HDR files are always BT.2020.", segmented(skin, &[(ColorSpace::Bt709, "BT.709"), (ColorSpace::Bt2020, "BT.2020")], p.color_space, |v| custom(move |p| p.color_space = v))),
            setting(
                skin,
                "HDR",
                "Needs 10-bit HEVC or AV1.",
                segmented(skin, &[(HdrMode::Off, "Off"), (HdrMode::Auto, "Auto"), (HdrMode::On, "Always")], p.hdr, |v| {
                    custom(move |p| {
                        p.hdr = v;
                        // HDR10 needs 10 bits and a codec that carries it.
                        if v != HdrMode::Off {
                            p.bit_depth = 10;
                            if !p.codec.supports_10bit() {
                                p.codec = Codec::Hevc;
                            }
                        }
                    })
                }),
            ),
            setting(skin, "HDR peak brightness (nits)", "Your screen's peak brightness.", custom_num(skin, p.hdr_peak_nits, |p, v| p.hdr_peak_nits = v)),
        ],
    );
    let extra = group(
        "Audio and extras",
        vec![
            setting(skin, "Audio bitrate per track (kbps)", "", custom_num(skin, p.audio_bitrate_kbps, |p, v| p.audio_bitrate_kbps = v)),
            setting(skin, "Extra FFmpeg options", "key=value pairs, comma separated.", input(skin, "rc-lookahead=20, spatial_aq=1", &p.extra_options, super::CONTROL_W, |s| custom(move |p| p.extra_options = s.clone()))),
        ],
    );

    let problems = p.validate();
    let mut col = column![text(note).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(skin.sp(2.5));
    if !problems.is_empty() {
        col = col.push(
            container(Column::with_children(problems.into_iter().map(|e| row![icon(Icon::CircleAlert, 14.0, skin.warning), text(e).size(skin.type_size(Type::Caption))].spacing(8).align_y(Alignment::Center).into())).spacing(4))
                .padding(skin.sp(1.5))
                .width(Length::Fill)
                .style(skin.highlight(skin.warning)),
        );
    }
    col.push(video).push(encoder).push(rate).push(frames).push(colour).push(extra).push(row![space::horizontal(), small_button(skin, "Reset to preset values", Message::ResetCustomFromPreset)]).into()
}

#[allow(clippy::type_complexity)]
fn hotkeys(app: &Cinder) -> El<'_> {
    use crate::hotkeys::{keys::Combo, BackendState};
    let skin = app.skin;
    let h = &app.config.hotkeys;
    let st = &app.hotkeys;
    let clip_note = format!("Saves {}", if app.config.capture.clip_seconds.is_some() { format!("the last {}", fmt_duration(Duration::from_secs(app.config.capture.clip_length() as u64))) } else { "the whole buffer".into() });
    let rows_def: Vec<(&str, Action, &String)> = vec![
        ("Save clip", Action::SaveClip, &h.save_clip),
        ("Start / stop recording", Action::ToggleRecording, &h.toggle_recording),
        ("Pause / resume recording", Action::TogglePause, &h.pause_recording),
        ("Screenshot", Action::Screenshot, &h.screenshot),
        ("Screenshot a region", Action::ScreenshotRegion, &h.screenshot_region),
        ("Mute / unmute mic", Action::ToggleMic, &h.toggle_mic),
    ];
    let bound_for = |a: Action| st.bound.iter().find(|(b, _)| *b == a).map(|(_, t)| t.clone()).filter(|t| !t.is_empty());
    let list = rows(
        skin,
        rows_def
            .iter()
            .map(|(label, action, value)| {
                let valid = value.trim().is_empty() || Combo::parse(value).is_some();
                // What the desktop actually bound, when it says.
                let bound = bound_for(*action);
                let off = match action {
                    Action::ToggleRecording => "Off. Recording and Sessions are greyed out.",
                    Action::ToggleMic => "Off. The mic can't be muted by accident.",
                    _ => "Off, and greyed out elsewhere.",
                };
                let t = crate::app::Drawer::key_off(*action).map_or(0.0, |d| app.drawer_progress(d));
                let hint = if !valid && h.is_on(*action) { "Not a valid shortcut. Try something like Alt+F10." } else { "" };
                let mut notes = Row::new().spacing(12);
                if *action == Action::SaveClip {
                    notes = notes.push(text(clip_note.clone()).size(skin.type_size(Type::Caption)).style(Skin::colored(Color { a: skin.muted.a * (1.0 - t), ..skin.muted })));
                }
                if let Some(b) = bound {
                    notes = notes.push(text(format!("Desktop: {b}")).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
                }
                // (Apart from the switch: one that moved to another place in
                // its row would lose its animation.)
                let right = row![notes, super::shortcut_picker(app, crate::app::KeyTarget::Action(*action))].spacing(12).align_y(Alignment::Center);
                let why = crate::transitions::fold(container(text(off).size(skin.type_size(Type::Caption)).style(Skin::colored(Color { a: skin.muted.a * t, ..skin.muted }))).padding(iced::Padding { top: 3.0, ..Default::default() }), t);
                super::setting_noted(skin, label, hint, why, right)
            })
            .collect(),
    );

    // Extra clip keys: each saves its own length.
    let extra_rows: Vec<El<'_>> = h
        .extra_clips
        .iter()
        .enumerate()
        .map(|(i, k)| {
            let valid = k.keys.trim().is_empty() || Combo::parse(&k.keys).is_some();
            let dup = h.extra_clips[..i].iter().any(|o| o.seconds == k.seconds);
            let mut r = Row::new().spacing(10).align_y(Alignment::Center);
            r = r.push(text("Last").size(skin.type_size(Type::Label)).style(skin.muted_text()));
            r = r.push(num(skin, k.seconds, move |c, v: u32| {
                if let Some(k) = c.hotkeys.extra_clips.get_mut(i) {
                    k.seconds = v.clamp(1, Capture::REPLAY_RANGE.end().to_owned());
                }
            }));
            r = r.push(text("seconds").size(skin.type_size(Type::Label)).style(skin.muted_text()));
            r = r.push(space::horizontal());
            if let Some(b) = bound_for(Action::SaveClipFor(k.seconds)) {
                r = r.push(text(format!("Desktop: {b}")).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
            }
            r = r.push(super::shortcut_picker(app, crate::app::KeyTarget::Extra(i)));
            r = r.push(super::icon_button(skin, Icon::Trash2, Some(edit(move |c| {
                if i < c.hotkeys.extra_clips.len() {
                    c.hotkeys.extra_clips.remove(i);
                }
            }))));
            let mut col = column![r].spacing(4);
            let note = if !valid {
                Some("Not a valid shortcut. Try something like Ctrl+F10.".to_string())
            } else if dup {
                Some("Another key already saves this length.".to_string())
            } else if k.seconds > app.config.capture.replay_seconds {
                Some(format!("Longer than the buffer ({}); saves the whole buffer.", fmt_duration(Duration::from_secs(app.config.capture.replay_seconds as u64))))
            } else {
                None
            };
            if let Some(n) = note {
                col = col.push(text(n).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
            }
            col.into()
        })
        .collect();
    let add_clip_key = button(
        skin,
        Kind::Ghost,
        Some(Icon::Plus),
        "Add clip key",
        Some(edit(|c| {
            // Suggest a length not taken yet: 15 s, 30 s, 60 s, 90 s…
            let taken: Vec<u32> = c.hotkeys.extra_clips.iter().map(|k| k.seconds).collect();
            let seconds = [15, 30, 60, 90, 180, 300].into_iter().find(|s| !taken.contains(s)).unwrap_or(45);
            c.hotkeys.extra_clips.push(cinder_core::config::ClipKey { keys: String::new(), seconds, off: false });
        })),
        Size::Sm,
    );
    let extra_body: El<'_> = if extra_rows.is_empty() {
        text("None yet. Add one for, say, the last 15 seconds.").size(skin.type_size(Type::Caption)).style(skin.muted_text()).into()
    } else {
        rows(skin, extra_rows)
    };
    let extra = card_titled(skin, "Extra clip keys", Some(add_clip_key), extra_body);

    // How each backend is doing, in plain words.
    fn state_row<'a>(skin: Skin, title: &'a str, what: &'a str, s: &'a BackendState) -> El<'a> {
        let (color, word) = match s {
            BackendState::Active(_) => (skin.success, "Working"),
            BackendState::Partial(_) => (skin.warning, "Partly working"),
            BackendState::Starting(_) => (skin.accent, "Starting"),
            BackendState::NeedsPermission(_) => (skin.warning, "Needs permission"),
            BackendState::Unavailable(_) => (skin.muted, "Unavailable"),
            BackendState::Off => (skin.muted, "Not in use"),
        };
        let mut col = column![
            row![
                status_dot(skin, color, 8.0),
                text(title).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)).width(Length::Fill),
                badge(skin, word, color),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            text(what).size(skin.type_size(Type::Caption)).style(skin.faint_text()),
        ]
        .spacing(4);
        if !matches!(s, BackendState::Off) {
            col = col.push(text(s.detail()).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
        }
        if let BackendState::NeedsPermission(_) = s {
            let user = std::env::var("USER").unwrap_or_else(|_| "$USER".into());
            col = col.push(container(text(format!("sudo usermod -aG input {user}")).font(skin.mono()).size(skin.type_size(Type::Caption))).padding([6, 10]).style(skin.well()));
        }
        col.into()
    }
    let working = st.working();
    let summary: El<'_> = if working {
        row![icon(Icon::CircleCheck, 16.0, skin.success), text("Shortcuts work everywhere, even in fullscreen games.").size(skin.type_size(Type::Label)).width(Length::Fill)].spacing(8).align_y(Alignment::Center).into()
    } else {
        row![icon(Icon::CircleAlert, 16.0, skin.warning), text("Shortcuts only work while Cinder is focused. Advanced, below, says why.").size(skin.type_size(Type::Label)).width(Length::Fill)]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    };
    let mut status = column![summary].spacing(skin.sp(1.25));
    for bad in &st.invalid {
        status = status.push(row![icon(Icon::CircleAlert, 14.0, skin.warning), text(format!("\"{bad}\" isn't a key combination; that shortcut is off.")).size(skin.type_size(Type::Caption))].spacing(8).align_y(Alignment::Center));
    }
    if let Some(n) = &st.note {
        status = status.push(text(n.clone()).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    if app.hotkeys_can_configure() {
        status = status.push(row![space::horizontal(), button(skin, Kind::Secondary, Some(Icon::Keyboard), "Change them in desktop settings", Some(Message::ConfigureShortcuts), Size::Sm)]);
    }
    let catching = column![
        overline(skin, "How shortcuts are caught"),
        setting(skin, "Method", "Automatic picks the best one for your desktop.", pick(skin, &HotkeyBackend::ALL[..], Some(h.backend), |v| edit(move |c| c.hotkeys.backend = v))),
        divider(skin),
        state_row(skin, "Desktop shortcuts portal", "The standard way on Wayland (KDE, GNOME, Hyprland…).", &st.portal),
        state_row(skin, "X11 key grabs", "Used on X11 sessions.", &st.x11),
        state_row(skin, "Keyboard devices", "Reads the keyboard directly. Works on any desktop.", &st.evdev),
    ]
    .spacing(skin.sp(1.5));

    let all: Vec<(String, String)> = crate::hotkeys::bindings(h).into_iter().map(|(a, k)| (a.name(), k)).collect();
    let mut snippet = String::from("# Any desktop or compositor: bind a key to run, e.g.\n");
    for (action, value) in &all {
        snippet.push_str(&format!("#   {value:<16} cinder-ctl {action}\n"));
    }
    snippet.push_str("\n# Hyprland example (~/.config/hypr/hyprland.conf)\n");
    for (action, value) in all.iter().filter(|(_, v)| !v.trim().is_empty()) {
        let (mods, key) = hypr_bind(value);
        snippet.push_str(&format!("bind = {mods}, {key}, exec, cinder-ctl {action}\n"));
    }
    let commands = column![
        overline(skin, "Desktop keybinds"),
        text("Every action is also a command your desktop can run.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        container(text(snippet).font(skin.mono()).size(skin.type_size(Type::Caption))).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()),
    ]
    .spacing(skin.sp(1.0));
    let commands = spot(skin, "Desktop keybinds", 8.0, commands);
    let more = column![catching, commands].spacing(skin.sp(3.0));
    let count = changed(&[h.backend != Config::default().hotkeys.backend]);

    let shortcuts = card_titled(skin, "Global shortcuts", None, column![status, divider(skin), list].spacing(skin.sp(1.75)));
    column![
        cards(skin, width(app), vec![(Left, shortcuts), (Right, extra)]),
        advanced(app, Drawer::Hotkeys, "How keys are caught, desktop keybinds", count, more),
    ]
    .spacing(skin.sp(2.0))
    .into()
}

/// "Alt+Shift+F12" drawn as key caps.
pub(super) fn keycaps<'a>(skin: Skin, combo: &str, lit: f32) -> El<'a> {
    let keys: Vec<String> = combo.split('+').map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    if keys.is_empty() {
        return text("Not set").size(skin.type_size(Type::Caption)).style(skin.faint_text()).into();
    }
    Row::with_children(keys.into_iter().map(|k| {
        container(text(k).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Semibold)))
            .padding([3, 8])
            .style(move |_| iced::widget::container::Style {
                background: Some(mix(skin.raised, skin.text, 0.05).into()),
                border: Border { color: skin.hairline(), width: 1.0, radius: skin.r_sm().into() },
                shadow: iced::Shadow { color: Color { a: 0.35, ..Color::BLACK }, offset: iced::Vector::new(0.0, 2.0), blur_radius: 0.0 },
                text_color: Some(mix(skin.faint(), skin.text, lit)),
                ..Default::default()
            })
            .into()
    }))
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}

/// "Alt+Shift+F12" → ("ALT SHIFT", "F12") for hyprland.conf.
fn hypr_bind(s: &str) -> (String, String) {
    let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    match parts.split_last() {
        Some((key, mods)) => (mods.iter().map(|m| m.to_uppercase()).collect::<Vec<_>>().join(" "), key.to_string()),
        None => (String::new(), String::new()),
    }
}

fn storage(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.config.storage;
    let r = &s.cleanup;
    let totals = Totals::of(&app.library);

    let preview = template::render(
        &s.filename_template,
        &TemplateContext {
            game: app.status.game.as_deref().or(Some("Deep Rock Galactic")),
            kind: CaptureKind::Clip,
            when: chrono::Local::now(),
            width: app.status.resolution.0.max(1920),
            height: app.status.resolution.1.max(1080),
            fps: app.status.fps.max(60),
            counter: 1,
        },
    );
    let ext = match app.config.capture.container {
        Container::Mkv => "mkv",
        Container::Mp4 => "mp4",
    };

    let overview = card_titled(skin, "Space used", Some(text(human_bytes(totals.total_bytes())).size(skin.type_size(Type::Heading)).font(skin.weight(Weight::Semibold)).into()), storage_breakdown(app, &totals));

    let folders = section(
        skin,
        "Folders",
        rows(
            skin,
            vec![
                setting(skin, "Clips", "", path_input(skin, &s.clips_dir, |c, v| c.storage.clips_dir = v)),
                setting(skin, "Sessions and recordings", "", path_input(skin, &s.sessions_dir, |c, v| c.storage.sessions_dir = v)),
                setting(skin, "Screenshots", "", path_input(skin, &s.screenshots_dir, |c, v| c.storage.screenshots_dir = v)),
                setting(
                    skin,
                    "A folder for each game",
                    "Clips go in a folder named after the game.",
                    switch(skin, s.per_game_folders, |v| edit(move |c| c.storage.per_game_folders = v)),
                ),
                setting(skin, "Discord copy size", "Share makes a copy that fits this.", super::share_size(skin, s.share_limit_mb)),
            ],
        ),
    );
    let tokens = Row::with_children(["{game}", "{stamp}", "{date}", "{time}", "{mode}", "{res}", "{fps}", "{n}"].into_iter().map(|t| {
        let tok = t.to_string();
        super::chip(skin, t.to_string(), None, s.filename_template.contains(t), edit(move |c| {
            if !c.storage.filename_template.contains(&tok) {
                c.storage.filename_template.push(' ');
                c.storage.filename_template.push_str(&tok);
            }
        }))
    }))
    .spacing(6)
    .wrap();
    let names = column![
            overline(skin, "File names"),
            text_input("{game} {date} {time}", &s.filename_template).on_input(|v| edit(move |c| c.storage.filename_template = v.clone())).padding([7, 10]).size(skin.type_size(Type::Label)).font(skin.mono()).width(Length::Fill).style(skin.input()),
            tokens,
            container(row![icon(Icon::Film, 14.0, skin.muted), text(format!("{preview}.{ext}")).font(skin.mono()).size(skin.type_size(Type::Label))].spacing(8).align_y(Alignment::Center))
                .padding([8, 12])
                .width(Length::Fill)
                .style(skin.well()),
        ]
        .spacing(skin.sp(1.25));

    let rules = subsection(
        skin,
        "Automatic cleanup",
        vec![
            row![icon(Icon::Star, 14.0, skin.accent), text("Favourites are never removed.").size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(8).align_y(Alignment::Center).into(),
            setting(skin, "Limit total storage", "Removes the oldest sessions first, then clips, then screenshots.", switch(skin, r.max_total_gb.is_some(), |v| edit(move |c| c.storage.cleanup.max_total_gb = v.then_some(200.0)))),
            setting(skin, "Storage limit", "", slide(skin, 10.0..=2000.0, r.max_total_gb.unwrap_or(200.0) as f32, 10.0, format!("{:.0} GB", r.max_total_gb.unwrap_or(200.0)), |v| edit(move |c| if c.storage.cleanup.max_total_gb.is_some() {
                c.storage.cleanup.max_total_gb = Some(((v / 10.0).round() * 10.0) as f64)
            }))),
            setting(skin, "Remove sessions after", "In days.", row![switch(skin, r.delete_sessions_older_than_days.is_some(), |v| edit(move |c| c.storage.cleanup.delete_sessions_older_than_days = v.then_some(30))), num(skin, r.delete_sessions_older_than_days.unwrap_or(30), |c, v: u32| if c.storage.cleanup.delete_sessions_older_than_days.is_some() {
                c.storage.cleanup.delete_sessions_older_than_days = Some(v.max(1))
            })].spacing(12).align_y(Alignment::Center)),
            setting(skin, "Remove clips after", "In days.", row![switch(skin, r.delete_clips_older_than_days.is_some(), |v| edit(move |c| c.storage.cleanup.delete_clips_older_than_days = v.then_some(90))), num(skin, r.delete_clips_older_than_days.unwrap_or(90), |c, v: u32| if c.storage.cleanup.delete_clips_older_than_days.is_some() {
                c.storage.cleanup.delete_clips_older_than_days = Some(v.max(1))
            })].spacing(12).align_y(Alignment::Center)),
            setting(skin, "Delete buffer files on exit", "Clears buffer footage on disk when Cinder closes.", switch(skin, r.clear_temp_on_exit, |v| edit(move |c| c.storage.cleanup.clear_temp_on_exit = v))),
            setting(skin, "Move to trash instead of deleting", "So it can still be restored.", switch(skin, r.use_trash, |v| edit(move |c| c.storage.cleanup.use_trash = v))),
        ],
    );

    let mut page = column![].spacing(skin.sp(2.0));
    if let Some(sf) = &app.storage_warning {
        page = page.push(
            container(
                row![
                    icon(Icon::CircleAlert, 18.0, skin.warning),
                    column![
                        text("Over your storage limit").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Semibold)),
                        text(crate::app::storage_warning_text(sf)).size(skin.type_size(Type::Caption)),
                    ]
                    .spacing(4)
                    .width(Length::Fill),
                    button(skin, Kind::Secondary, Some(Icon::Star), "Show favourites", Some(Message::SetLibraryFilter(crate::app::LibraryFilter::Starred)), Size::Sm),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding(skin.sp(1.75))
            .width(Length::Fill)
            .style(skin.highlight(skin.warning)),
        );
    }
    let names = spot(skin, "File names", 8.0, names);
    let more = column![names, rules].spacing(skin.sp(3.0));
    let d = Config::default().storage;
    let count = changed(&[
        s.filename_template != d.filename_template,
        r.max_total_gb != d.cleanup.max_total_gb,
        r.delete_sessions_older_than_days != d.cleanup.delete_sessions_older_than_days,
        r.delete_clips_older_than_days != d.cleanup.delete_clips_older_than_days,
        r.clear_temp_on_exit != d.cleanup.clear_temp_on_exit,
        r.use_trash != d.cleanup.use_trash,
    ]);
    page.push(cards(skin, width(app), vec![(Left, overview), (Right, folders)])).push(advanced(app, Drawer::Storage, "File names, automatic cleanup", count, more)).into()
}

/// Stacked bar and legend: clips, sessions, screenshots, buffer.
/// Size and free space of the drive holding `path`.
fn drive_of(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    // The folder may not exist yet: ask about the nearest one that does.
    let mut p = path.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let block = st.f_frsize as u64;
    Some((st.f_blocks as u64 * block, st.f_bavail as u64 * block))
}

/// The drive at a glance: everything else on it, Cinder's captures by kind,
/// and what is free, with the storage limit marked; then the games taking
/// the most room.
fn storage_breakdown<'a>(app: &'a Cinder, t: &Totals) -> El<'a> {
    let skin = app.skin;
    let mine = t.total_bytes();
    let parts = [
        ("Clips", t.clips.0, t.clips.1, super::hue::BLUE),
        ("Recordings", t.sessions.0, t.sessions.1, super::hue::PURPLE),
        ("Screenshots", t.screenshots.0, t.screenshots.1, super::hue::GREEN),
    ];
    let drive = drive_of(&app.config.storage.clips_dir);
    let (size, free) = drive.unwrap_or((mine.max(1), 0));
    let other = size.saturating_sub(free).saturating_sub(mine);
    let other_c = skin.soft(skin.muted, 0.55);
    let free_c = skin.wash(0.06);
    let seg = |bytes: u64, color: Color| -> El<'a> {
        let portion = ((bytes as f64 / size.max(1) as f64) * 1000.0).round() as u16;
        container(space::horizontal()).width(Length::FillPortion(portion.max(4))).height(14).style(skin.fill(color, 4.0)).into()
    };
    let mut bar = Row::new().spacing(3).width(Length::Fill);
    if drive.is_some() && other > 0 {
        bar = bar.push(seg(other, other_c));
    }
    for p in parts.iter().filter(|p| p.1 > 0) {
        bar = bar.push(seg(p.1, p.3));
    }
    if free > 0 {
        bar = bar.push(seg(free, free_c));
    }

    let key = |label: String, value: String, color: Color| -> El<'a> {
        column![
            row![status_dot(skin, color, 8.0), text(label).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(6).align_y(Alignment::Center),
            text(value).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
        ]
        .spacing(4)
        .into()
    };
    let mut keys: Vec<El<'a>> = parts.iter().map(|p| key(p.0.into(), if p.2 > 0 { format!("{} · {}", human_bytes(p.1), p.2) } else { human_bytes(p.1) }, p.3)).collect();
    if drive.is_some() {
        keys.push(key("Other files".into(), human_bytes(other), other_c));
        keys.push(key("Free".into(), human_bytes(free), skin.wash(0.25)));
    }
    let legend = Row::with_children(keys).spacing(skin.sp(3.0)).wrap();

    let mut col = column![bar, legend].spacing(skin.sp(1.5));
    let mut notes: Vec<String> = Vec::new();
    if drive.is_some() {
        notes.push(format!("On a {} drive, {} free.", human_bytes(size), human_bytes(free)));
    }
    if let Some(limit) = app.config.storage.cleanup.max_total_gb {
        let lim = (limit * 1e9) as u64;
        let pct = (mine as f64 / lim.max(1) as f64 * 100.0).round();
        notes.push(format!("Using {pct:.0}% of your {} limit.", human_bytes(lim)));
    }
    if app.status.buffer_bytes > 0 {
        notes.push(format!("The replay buffer holds {} in memory.", human_bytes(app.status.buffer_bytes)));
    }
    if !notes.is_empty() {
        col = col.push(text(notes.join(" ")).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }

    // The games using the most room.
    let mut by_game: Vec<(String, u64, usize)> = Vec::new();
    for i in &app.library {
        if i.game.is_empty() || i.kind == cinder_core::cleanup::MediaKind::BufferTemp {
            continue;
        }
        match by_game.iter_mut().find(|g| g.0 == i.game) {
            Some(g) => {
                g.1 += i.bytes;
                g.2 += 1;
            }
            None => by_game.push((i.game.clone(), i.bytes, 1)),
        }
    }
    by_game.sort_by_key(|g| std::cmp::Reverse(g.1));
    if !by_game.is_empty() {
        let top = by_game[0].1.max(1);
        let mut games = Column::new().spacing(skin.sp(1.0));
        for (name, bytes, n) in by_game.into_iter().take(5) {
            let color = super::hue::of(&name);
            games = games.push(
                row![
                    super::icon_tile(skin, Icon::Gamepad2, color, 26.0),
                    text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(160).wrapping(text::Wrapping::None),
                    container(super::progress_bar_colored(skin, bytes as f32 / top as f32, color, skin.wash(0.06), 6.0)).width(Length::Fill),
                    text(format!("{} · {n}", human_bytes(bytes))).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(110).align_x(Alignment::End),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            );
        }
        col = col.push(super::divider(skin)).push(text("By game").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))).push(games);
    }
    col.into()
}

fn games(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let g = &app.config.games;
    let detected = app.status.game.clone();
    let actions = [(GameAction::AutoRecord, "Record session"), (GameAction::BufferOnly, "Buffer only"), (GameAction::Ignore, "Ignore")];

    let now = card(
        skin,
        row![
            container(icon(Icon::Gamepad2, 20.0, if detected.is_some() { skin.accent } else { skin.muted })).padding(10).style(skin.fill(skin.soft(skin.accent, 0.12), skin.radius)),
            column![
                overline(skin, "Detected now"),
                text(detected.clone().unwrap_or_else(|| "Nothing running".into())).size(skin.type_size(Type::Heading)).font(skin.weight(Weight::Semibold)),
            ]
            .spacing(4)
            .width(Length::Fill),
            match &detected {
                Some(name) => button(skin, Kind::Ghost, Some(Icon::Ban), "Exclude", Some(Message::ExcludeGame(name.clone(), name.clone())), Size::Sm),
                None => space::horizontal().width(0).into(),
            },
            match &detected {
                Some(name) if !g.rules.iter().any(|r| r.name.eq_ignore_ascii_case(name)) => {
                    let name = name.clone();
                    button(skin, Kind::Secondary, Some(Icon::Plus), "Add rule", Some(edit(move |c| c.games.rules.push(GameRule { name: name.clone(), matcher: name.to_lowercase(), action: GameAction::AutoRecord }))), Size::Sm)
                }
                _ => space::horizontal().width(0).into(),
            },
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    );
    let now = match &detected {
        Some(name) => super::menu::with_menu(now, super::menu::MenuTarget::Game(name.clone())),
        None => now,
    };

    let detection = section(
        skin,
        "Detection",
        rows(
            skin,
            vec![
                setting(skin, "Know which game is running", "Names files and tags clips after the game.", switch(skin, g.detection_enabled, |v| edit(move |c| c.games.detection_enabled = v))),
                setting(
                    skin,
                    "Only capture games",
                    "Capture only while a game is in focus.",
                    switch(skin, app.config.capture.games_only, |v| edit(move |c| c.capture.games_only = v)),
                ),
                setting(skin, "When a game starts", "Per-game rules override this.", segmented(skin, &actions, g.default_action, |a| edit(move |c| c.games.default_action = a))),
            ],
        ),
    );

    let rule_rows: Vec<El<'_>> = g
        .rules
        .iter()
        .enumerate()
        .map(|(i, r)| {
            // Two lines, fields filling the width: nothing gets cut off.
            let field = |title: &'static str, w: u16, el: El<'static>| -> El<'static> {
                column![text(title).size(skin.type_size(Type::Caption)).style(skin.muted_text()), el].spacing(4).width(Length::FillPortion(w)).into()
            };
            let name = field(
                "Name",
                2,
                text_input("Name", &r.name)
                    .on_input(move |s| edit(move |c| if let Some(r) = c.games.rules.get_mut(i) {
                        r.name = s.clone()
                    }))
                    .padding([7, 10])
                    .size(skin.type_size(Type::Label))
                    .width(Length::Fill)
                    .style(skin.input())
                    .into(),
            );
            // What it matches is picked from the apps, never typed: a typo
            // would silently stop the game from being recognised.
            let matcher = field(
                "Recognised by",
                3,
                container(
                    row![
                        text(r.matcher.clone()).size(skin.type_size(Type::Label)).font(skin.mono()).wrapping(text::Wrapping::None).width(Length::Fill),
                        button(skin, Kind::Ghost, Some(Icon::AppWindow), "Change…", Some(Message::OpenAppPicker(crate::app::PickerTarget::RuleMatch(i))), Size::Sm),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding(iced::Padding { left: 10.0, right: 2.0, top: 1.0, bottom: 1.0 })
                .width(Length::Fill)
                .clip(true)
                .style(skin.well())
                .into(),
            );
            column![
                row![
                    name,
                    matcher,
                    container(super::icon_button(skin, Icon::Trash2, Some(edit(move |c| {
                        if i < c.games.rules.len() {
                            c.games.rules.remove(i);
                        }
                    }))))
                    .padding(iced::Padding { top: 18.0, ..Default::default() }),
                ]
                .spacing(10)
                .align_y(Alignment::Start),
                row![
                    text(if g.excludes(&r.name) || g.excludes(&r.matcher) { "Excluded, so this rule is off" } else { "When it starts" }).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill),
                    segmented(skin, &actions, r.action, move |a| edit(move |c| if let Some(r) = c.games.rules.get_mut(i) {
                        r.action = a
                    })),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            ]
            .spacing(skin.sp(1.0))
            .into()
        })
        .collect();
    let add = row![
        button(skin, Kind::Secondary, Some(Icon::AppWindow), "Choose an app…", Some(Message::OpenAppPicker(crate::app::PickerTarget::Game)), Size::Sm),
        button(skin, Kind::Secondary, Some(Icon::FolderOpen), "Browse for a program…", Some(Message::PickGameExecutable), Size::Sm),
        button(skin, Kind::Ghost, Some(Icon::Plus), "Add by name", Some(edit(|c| c.games.rules.push(GameRule { name: "New game".into(), matcher: String::new(), action: GameAction::AutoRecord }))), Size::Sm),
    ]
    .spacing(8)
    .wrap();
    let rules_body: El<'_> = if rule_rows.is_empty() {
        text("Nothing added yet. Add a game Cinder doesn't find on its own.").size(skin.type_size(Type::Caption)).style(skin.muted_text()).into()
    } else {
        rows(skin, rule_rows)
    };
    let rules = card_titled(skin, "Your games and rules", None, column![rules_body, add].spacing(skin.sp(2.0)));
    let launchers = subsection(
        skin,
        "Detection",
        vec![setting(skin, "Recognise installed games", "Steam, Proton, Wine, Lutris, Heroic, Flatpak and more.", switch(skin, g.detect_launchers, |v| edit(move |c| c.games.detect_launchers = v)))],
    );
    let count = changed(&[g.detect_launchers != Config::default().games.detect_launchers]);
    let excluded = section(skin, "Excluded apps", super::app_list(app, crate::app::PickerTarget::Excluded, &g.excluded, "Nothing excluded."));
    column![cards(skin, width(app), vec![(Left, now), (Left, detection), (Right, rules), (Left, excluded)]), advanced(app, Drawer::Games, "Finding installed games", count, launchers)].spacing(skin.sp(2.0)).into()
}

fn appearance(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.appearance;

    let all_themes: Vec<ThemeDef> = app.user_themes.iter().cloned().chain(ThemeDef::builtin()).fold(Vec::new(), |mut v, t| {
        if !v.iter().any(|x: &ThemeDef| x.name.eq_ignore_ascii_case(&t.name)) {
            v.push(t);
        }
        v
    });
    let themes = Row::with_children(all_themes.into_iter().map(|t| theme_card(skin, t, a))).spacing(skin.sp(1.5)).wrap();

    let swatches = Row::with_children(
        std::iter::once(super::chip(skin, "Theme".into(), None, a.accent_override.is_none(), edit(|c| c.appearance.accent_override = None))).chain(ACCENT_SWATCHES.iter().map(|&sw| {
            iced_button(space::horizontal().width(20).height(20))
                .on_press(edit(move |c| c.appearance.accent_override = Some(sw)))
                .padding(2)
                .style(skin.swatch(c(sw), a.accent_override == Some(sw)))
                .into()
        })),
    )
    .spacing(8)
    .align_y(Alignment::Center)
    .wrap();

    let mut theme_notes = column![].spacing(4);
    for e in &app.theme_errors {
        theme_notes = theme_notes.push(text(e).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
    }
    let mut theme = column![themes, super::setting_block(skin, "Accent colour", "", swatches)].spacing(skin.sp(2.0));
    if !app.theme_errors.is_empty() {
        theme = theme.push(theme_notes);
    }

    let display = section(
        skin,
        "Display",
        rows(
            skin,
            vec![
                setting(skin, "Text size", "", slide(skin, 12.0..=18.0, a.font_size, 0.5, format!("{:.1} px", a.font_size), |v| edit(move |c| c.appearance.font_size = v))),
                setting(skin, "Density", "", segmented(skin, &[(Density::Compact, "Compact"), (Density::Normal, "Normal"), (Density::Comfy, "Comfy")], a.density, |d| edit(move |c| c.appearance.density = d))),
                setting(skin, "Reduce motion", "Turns off animations.", switch(skin, a.reduce_motion, |v| edit(move |c| c.appearance.reduce_motion = v))),
            ],
        ),
    );

    let files = row![
        text(format!("Themes are TOML files in {}.", Config::themes_dir().display())).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill),
        button(skin, Kind::Ghost, Some(Icon::FolderOpen), "Open folder", Some(Message::OpenPath(Config::themes_dir())), Size::Sm),
        button(skin, Kind::Ghost, Some(Icon::RefreshCw), "Reload", Some(Message::ReloadThemes), Size::Sm),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let look = subsection(
        skin,
        "Look and feel",
        vec![
            setting(skin, "Corner radius", "", slide(skin, 0.0..=20.0, a.radius, 1.0, format!("{:.0} px", a.radius), |v| edit(move |c| c.appearance.radius = v))),
            setting(skin, "Border strength", "", slide(skin, 0.0..=2.0, a.border_strength, 0.1, format!("{:.0}%", a.border_strength * 100.0), |v| edit(move |c| c.appearance.border_strength = v))),
            setting(skin, "Animation speed", "", slide(skin, 0.25..=2.0, a.animation_speed, 0.05, format!("{:.2}×", 1.0 / a.animation_speed), |v| edit(move |c| c.appearance.animation_speed = v))),
            setting(skin, "Reduced effects", "No shadows or transparency, for slower PCs.", switch(skin, a.reduced_effects, |v| edit(move |c| c.appearance.reduced_effects = v))),
            setting(skin, "Sidebar position", "", segmented(skin, &[(false, "Left"), (true, "Right")], a.sidebar_right, |v| edit(move |c| c.appearance.sidebar_right = v))),
            setting(skin, "Notification position", "", pick(skin, &Corner::ALL[..], Some(a.toast_corner), |v| edit(move |c| c.appearance.toast_corner = v))),
        ],
    );
    let more = column![look, spot(skin, "Theme files", 8.0, column![overline(skin, "Theme files"), files].spacing(skin.sp(1.0)))].spacing(skin.sp(3.0));
    let d = Config::default().appearance;
    let count = changed(&[
        a.radius != d.radius,
        a.border_strength != d.border_strength,
        a.animation_speed != d.animation_speed,
        a.reduced_effects != d.reduced_effects,
        a.sidebar_right != d.sidebar_right,
        a.toast_corner != d.toast_corner,
    ]);

    column![cards(skin, width(app), vec![(Left, card_titled(skin, "Theme", None, theme)), (Right, display)]), advanced(app, Drawer::Appearance, "Corners, borders, sidebar, notifications, theme files", count, more)].spacing(skin.sp(2.0)).into()
}

/// A miniature of the app in the theme's colours.
pub(super) fn theme_card<'a>(skin: Skin, t: ThemeDef, a: &cinder_core::theme::Appearance) -> El<'a> {
    let selected = t.name.eq_ignore_ascii_case(&a.theme);
    let name = t.name.clone();
    let (bg, surface, raised, accent, alt, txt, muted) = (c(t.background), c(t.surface), c(t.surface_raised), c(t.accent), c(t.accent_alt.unwrap_or(t.accent)), c(t.text), c(t.text_muted));
    let bar = |w: f32, h: f32, col: Color| container(space::horizontal().width(w).height(h)).style(skin.fill(col, h / 2.0));
    let side = container(column![row![container(space::horizontal().width(8).height(8)).style(skin.fill(accent, 4.0)), bar(22.0, 4.0, txt)].spacing(4).align_y(Alignment::Center), bar(30.0, 4.0, muted), bar(24.0, 4.0, muted), bar(28.0, 4.0, muted)].spacing(6))
        .padding(8)
        .height(Length::Fill)
        .style(skin.fill(mix(bg, surface, 0.55), 0.0));
    let main = container(column![
        bar(46.0, 5.0, txt),
        container(column![bar(38.0, 4.0, muted), row![
            container(space::horizontal().width(34).height(10)).style(move |_| iced::widget::container::Style {
                background: Some(iced::Background::Gradient(iced::Gradient::Linear(iced::gradient::Linear::new(iced::Radians(1.57)).add_stop(0.0, accent).add_stop(1.0, alt)))),
                border: Border { radius: 3.0.into(), ..Border::default() },
                ..Default::default()
            }),
            container(space::horizontal().width(22).height(10)).style(skin.fill(raised, 3.0))
        ].spacing(4)].spacing(6))
        .padding(6)
        .width(Length::Fill)
        .style(skin.fill(surface, 4.0)),
    ]
    .spacing(6))
    .padding(8)
    .width(Length::Fill)
    .height(Length::Fill);
    let mini = container(row![side, main]).width(176).height(96).clip(true).style(skin.fill(bg, skin.r_sm()));
    let label = row![text(t.name.clone()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(Length::Fill), if selected { icon(Icon::CircleCheck, 15.0, skin.accent) } else { space::horizontal().width(0).into() }]
        .align_y(Alignment::Center);
    pressable(column![mini, label].spacing(8)).on_press(edit(move |c| c.appearance.theme = name.clone())).selected(selected).padding(8).speed(skin.motion).style(skin.tile_i()).into()
}

/// The "choose an app" dialog for every list of apps: what is playing sound
/// (audio lists), what is running now, or everything installed.
pub fn app_picker_layer(app: &Cinder) -> Option<El<'_>> {
    use crate::app::PickerSource;
    let crate::transitions::Shown { it: picker, t, leaving } = app.app_picker.shown(app.now)?;
    let skin = app.skin;
    let q = picker.search.to_ascii_lowercase();
    let (title, verb) = picker.target.title_and_verb();
    // Apps making sound right now, as PipeWire names them: for audio lists
    // these always match.
    let playing: Option<Vec<cinder_engine::games::RunningApp>> = Some(
        app.playing
            .iter()
            .map(|p| cinder_engine::games::RunningApp {
                name: p.name.clone(),
                matcher: p.matcher.clone(),
                detail: match &p.track {
                    Some(t) => format!("Playing · on {t}"),
                    None => "Playing · not recorded".into(),
                },
                likely_game: false,
                windowed: true,
            })
            .collect(),
    );
    let list = match picker.source {
        PickerSource::Playing => &playing,
        PickerSource::Running => &picker.apps,
        PickerSource::Installed => &picker.installed,
    };
    let body: El<'_> = match list {
        None => container(text(if picker.source == PickerSource::Running { "Looking at what's running…" } else { "Reading your installed apps…" }).size(skin.type_size(Type::Body)).style(skin.muted_text()))
            .padding(skin.sp(3.0))
            .center_x(Length::Fill)
            .into(),
        Some(apps) => {
            let shown: Vec<_> = apps
                .iter()
                .filter(|a| q.is_empty() || a.name.to_ascii_lowercase().contains(&q) || a.detail.to_ascii_lowercase().contains(&q))
                // Games first when adding a game.
                .collect();
            if shown.is_empty() {
                let hint = match picker.source {
                    PickerSource::Playing if q.is_empty() => "Nothing is playing sound. Play something, or check Running now or Installed.",
                    PickerSource::Playing => "Nothing playing matches. Try Running now or Installed.",
                    PickerSource::Running => "No matches. Start the app first, or check Installed.",
                    PickerSource::Installed => "Nothing matches. Try Running now.",
                };
                container(text(hint).size(skin.type_size(Type::Body)).style(skin.muted_text())).padding(skin.sp(3.0)).center_x(Length::Fill).into()
            } else {
                let rows = Column::with_children(shown.into_iter().map(|a| {
                    let mut name = Row::new().spacing(8).align_y(Alignment::Center).push(text(a.name.clone()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None));
                    if a.likely_game {
                        name = name.push(badge(skin, "GAME", skin.accent));
                    }
                    let added = picker.target.contains(&app.config, &a.matcher);
                    let msg = Message::PickedApp(picker.target, a.name.clone(), a.matcher.clone());
                    let glyph = if picker.source == PickerSource::Playing {
                        Icon::AudioLines
                    } else if a.likely_game {
                        Icon::Gamepad2
                    } else {
                        Icon::AppWindow
                    };
                    row![
                        container(icon(glyph, 16.0, if a.windowed { skin.accent } else { skin.muted })).width(28).center_x(28),
                        column![name, text(a.detail.clone()).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(text::Wrapping::None)].spacing(2).width(Length::Fill).clip(true),
                        container::<Message, _, _>(if added {
                            badge(skin, picker.target.done_badge(), skin.success)
                        } else if picker.target == crate::app::PickerTarget::TrackOrGame {
                            // A track of its own, or a game: the user says which.
                            row![
                                button(skin, Kind::Secondary, Some(Icon::AudioLines), "Track", Some(msg), Size::Sm),
                                button(skin, Kind::Secondary, Some(Icon::Gamepad2), "Game", Some(Message::PickedApp(crate::app::PickerTarget::Game, a.name.clone(), a.matcher.clone())), Size::Sm),
                            ]
                            .spacing(6)
                            .into()
                        } else {
                            button(skin, Kind::Secondary, Some(Icon::Plus), verb, Some(msg), Size::Sm)
                        })
                        .width(if picker.target == crate::app::PickerTarget::TrackOrGame { 190 } else { 84 })
                        .align_x(Alignment::End),
                    ]
                    .spacing(12)
                    .padding([8, 6])
                    .align_y(Alignment::Center)
                    .into()
                }))
                .spacing(2);
                let list = scrollable(rows.padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()).height(Length::Fill);
                crate::transitions::reveal(list, app.anim_progress(crate::app::Anim::PickerList), 6.0, skin.popover_bg()).into()
            }
        }
    };
    let count = |l: &Option<Vec<cinder_engine::games::RunningApp>>| l.as_ref().map(|v| v.len());
    let running_label = match count(&picker.apps) {
        Some(n) => format!("Running now · {n}"),
        None => "Running now".into(),
    };
    let installed_label = match count(&picker.installed) {
        Some(n) => format!("Installed · {n}"),
        None => "Installed".into(),
    };
    let mut sources = row![].spacing(6);
    if picker.target.is_audio() {
        let label = format!("Playing sound · {}", count(&playing).unwrap_or(0));
        sources = sources.push(super::chip(skin, label, None, picker.source == PickerSource::Playing, Message::PickerSource(PickerSource::Playing)));
    }
    let sources = sources
        .push(super::chip(skin, running_label, None, picker.source == PickerSource::Running, Message::PickerSource(PickerSource::Running)))
        .push(super::chip(skin, installed_label, None, picker.source == PickerSource::Installed, Message::PickerSource(PickerSource::Installed)));
    let note = picker.target.note();
    let dialog = container(
        column![
            row![
                text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill),
                super::icon_button(skin, Icon::X, Some(Message::CloseAppPicker)),
            ]
            .align_y(Alignment::Center),
            text(note).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            sources,
            text_input("Search by name, program or Flatpak id", &picker.search).on_input(Message::AppPickerSearch).padding([8, 12]).size(skin.type_size(Type::Label)).style(skin.input()),
            body,
        ]
        .spacing(skin.sp(1.25)),
    )
    .padding(skin.sp(2.5))
    .width(580)
    .height((app.window_height * 0.75).clamp(360.0, 680.0));
    Some(super::modal(skin, dialog, (t, leaving), 0.45, Message::CloseAppPicker))
}

/// The blocklist: one chip per app, and the picker to add more.
fn blocklist(app: &Cinder) -> El<'_> {
    super::app_list(app, crate::app::PickerTarget::Blocklist, &app.config.capture.blocked_apps, "No apps blocked.")
}

#[cfg(test)]
mod tests {
    use super::{hypr_bind, quality_words, width_for};
    use crate::app::QualityDraft;
    use cinder_core::preset::Preset;

    #[test]
    fn own_quality_keeps_its_shape_and_knows_what_fits() {
        // Down and up again ends where it began, in every shape.
        for (w, h) in [(1920, 1080), (2560, 1440), (3440, 1440), (1920, 1200), (5120, 1440)] {
            let mut now = (w, h);
            for to in [480, 900, 2160, 720, h] {
                now = (width_for(now, to), to);
                assert_eq!(now.0 % 2, 0);
            }
            assert_eq!(now, (w, h));
        }
        assert_eq!(width_for((1920, 1080), 720), 1280);
        // No warning about a preset of ours.
        for p in Preset::ALL {
            assert!(!quality_words(QualityDraft::of(&p.profile())).1, "{p}");
        }
        assert!(quality_words(QualityDraft { width: 3840, height: 2160, fps: 240, kbps: 8000 }).1);
    }

    #[test]
    fn converts_shortcuts_for_hyprland() {
        assert_eq!(hypr_bind("Alt+Shift+F12"), ("ALT SHIFT".into(), "F12".into()));
        assert_eq!(hypr_bind("F9"), ("".into(), "F9".into()));
    }
}
