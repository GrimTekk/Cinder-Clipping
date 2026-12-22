//! First-run setup: a dialog over the app that walks through the choices
//! that matter on day one, one at a time: what to capture, video quality,
//! how long the buffer is, how long a clip is, the microphone and audio
//! tracks, and the shortcuts and save feedback. Every control edits the real
//! settings straight away, so skipping at any point keeps what was chosen.

use super::settings::{buffer_estimate, changed, custom, own_quality, pick, slide};
use super::{advanced, button, icon, rows, setting, status_dot, switch, El, Kind, Size};
use crate::app::{edit, fmt_duration, Cinder, Drawer, Message, QualityDraft};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use crate::widgets::pressable;
use cinder_core::config::{Capture, NotifyWhen};
use cinder_core::preset::{Codec, HdrMode, Preset};
use iced::font::Weight;
use iced::widget::{column, container, opaque, row, scrollable, space, text, Column, Row};
use iced::{Alignment, Color, Length};
use std::time::Duration;

/// Welcome, look, capture mode, quality, buffer, clip, microphone, tracks,
/// keys, public links, done.
pub const STEPS: usize = 11;
const MIC_STEP: usize = 6;
const TRACKS_STEP: usize = 7;
const LINKS_STEP: usize = 9;

/// The microphone and tracks steps list what is available.
pub fn step_needs_inputs(step: usize) -> bool {
    step == MIC_STEP || step == TRACKS_STEP
}

/// Short names for the step list down the side.
pub const STEP_NAMES: [&str; STEPS] = ["Welcome", "Look", "Capture", "Quality", "Buffer", "Clip length", "Microphone", "Audio tracks", "Shortcuts", "Public links", "Done"];

/// Put back what step `step` sets, from `d` (the defaults). Welcome,
/// Public links and Done set nothing.
pub fn reset_step(c: &mut cinder_core::Config, d: &cinder_core::Config, step: usize) {
    match step {
        1 => {
            c.appearance.theme = d.appearance.theme.clone();
            c.appearance.accent_override = d.appearance.accent_override;
            c.appearance.font_size = d.appearance.font_size;
        }
        2 => {
            c.capture.games_only = d.capture.games_only;
            c.storage.per_game_folders = d.storage.per_game_folders;
        }
        3 => {
            c.capture.preset = d.capture.preset;
            c.capture.custom = d.capture.custom.clone();
        }
        4 => {
            c.capture.replay_seconds = d.capture.replay_seconds;
            c.capture.replay_ram_limit_mb = d.capture.replay_ram_limit_mb;
            c.capture.replay_spill_to_disk = d.capture.replay_spill_to_disk;
        }
        5 => {
            c.capture.clip_seconds = d.capture.clip_seconds;
            c.capture.clear_after_save = d.capture.clear_after_save;
        }
        6 => {
            let a = &d.audio;
            c.audio.mic_enabled = a.mic_enabled;
            c.audio.mic_device = a.mic_device.clone();
            c.audio.mic_mono = a.mic_mono;
            c.audio.mic_noise_suppression = a.mic_noise_suppression;
            c.audio.mic_gain_db = a.mic_gain_db;
            c.audio.mic_noise_gate_db = a.mic_noise_gate_db;
            c.audio.mix_balance = a.mix_balance;
        }
        7 => {
            c.audio.app_tracks_enabled = d.audio.app_tracks_enabled;
            c.audio.app_tracks = d.audio.app_tracks.clone();
            c.audio.track_names = d.audio.track_names.clone();
        }
        8 => {
            c.hotkeys = d.hotkeys.clone();
            c.feedback = d.feedback.clone();
        }
        _ => {}
    }
}

/// Setup takes the whole window: a step list on the left, the step on the
/// right, sliding in from the side you are heading to.
pub fn layer(app: &Cinder) -> Option<El<'_>> {
    let crate::transitions::Shown { it: step, t: t_open, leaving } = app.wizard.shown(app.now)?;
    let step = (*step).min(STEPS - 1);
    let skin = app.skin;
    let (glyph, tint, title, blurb, body) = match step {
        0 => (Icon::Sparkles, super::hue::ORANGE, "Welcome to Cinder", "Cinder keeps the last few minutes of your screen, so you can save a clip after something great happens. A few quick choices and you're set.", welcome(app)),
        1 => (Icon::Palette, super::hue::PURPLE, "Make it yours", "Pick a theme and an accent colour. You can change these later.", look(app)),
        2 => (Icon::Monitor, super::hue::BLUE, "What to capture", "Your whole screen, or only your games. Your desktop will ask once which screen to share.", screen(app)),
        3 => (Icon::Gauge, super::hue::GREEN, "Video quality", "Higher looks better but costs more performance in game. Light is easiest on your PC.", quality(app)),
        4 => (Icon::History, super::hue::GREEN, "Buffer length", "How far back you can save. Longer uses more memory.", buffer(app)),
        5 => (Icon::Scissors, super::hue::YELLOW, "Clip length", "How much each Save clip keeps.", clip(app)),
        6 => (Icon::Mic, super::hue::BLUE, "Microphone", "Your voice gets its own track. Say something and watch the meter.", mic(app)),
        7 => (Icon::AudioLines, super::hue::GREEN, "Audio tracks", "Games go on the Game track. Apps you list get their own track; other apps aren't recorded.", tracks(app)),
        8 => (Icon::Keyboard, super::hue::ORANGE, "Shortcuts", "These work in game. Click Change, then press your keys.", keys(app)),
        LINKS_STEP => (Icon::Link, super::hue::ORANGE, "Public links (optional)", "Install cloudflared package to enable fast clip sharing via a local Cloudflare tunnel for full quality viewing.", links(app)),
        _ => (Icon::CircleCheck, super::hue::GREEN, "All set", "Cinder keeps running in the tray when you close the window.", done(app)),
    };

    // The step list: done ones ticked, this one lit, the rest waiting.
    let list = Column::with_children(STEP_NAMES.iter().enumerate().map(|(i, name)| {
        let (mark, color): (El<'_>, Color) = if i < step {
            (icon(Icon::Check, 12.0, skin.on_accent), skin.accent)
        } else {
            (text(format!("{}", i + 1)).size(11).font(skin.weight(Weight::Bold)).style(Skin::colored(if i == step { skin.on_accent } else { skin.muted })).into(), if i == step { skin.accent } else { skin.wash(0.08) })
        };
        let r = row![
            container(mark).center_x(22).center_y(22).style(skin.fill(color, 11.0)),
            text(*name).size(skin.type_size(Type::Label)).font(skin.weight(if i == step { Weight::Semibold } else { Weight::Medium })).style(Skin::colored(if i <= step { skin.text } else { skin.muted })),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        // Steps already seen can be jumped back to.
        pressable(r).on_press_maybe((i < step).then_some(Message::WizardStep(i))).padding([6.0, 8.0]).width(Length::Fill).speed(skin.motion).style(skin.nav_i()).into()
    }))
    .spacing(2);
    let side = container(
        column![
            row![super::brand_glyph(26.0), text("Cinder setup").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Semibold))].spacing(10).align_y(Alignment::Center),
            space::vertical().height(skin.sp(2.0)),
            list,
            space::vertical(),
            button(skin, Kind::Ghost, None, "Skip setup", Some(Message::WizardClose), Size::Sm),
        ]
        .spacing(skin.sp(1.0)),
    )
    .padding(skin.sp(3.0))
    .width(250)
    .height(Length::Fill)
    .style(skin.fill(skin.surface, 0.0));

    let header = column![
        super::icon_tile(skin, glyph, tint, 52.0),
        text(title).size(skin.type_size(Type::Display)).font(skin.type_font(Type::Title)),
        text(blurb).size(skin.type_size(Type::Body)).style(skin.muted_text()),
    ]
    .spacing(skin.sp(1.25));

    let last = step + 1 == STEPS;
    let back: El<'_> = if step == 0 { space::horizontal().width(0).into() } else { button(skin, Kind::Secondary, Some(Icon::StepBack), "Back", Some(Message::WizardStep(step - 1)), Size::Md) };
    let next = if last {
        button(skin, Kind::Primary, Some(Icon::Check), "Start using Cinder", Some(Message::WizardClose), Size::Md)
    } else {
        button(skin, Kind::Primary, Some(Icon::ChevronRight), if step == 0 { "Get started" } else if step == LINKS_STEP && !app.cloudflared { "Skip for now" } else { "Next" }, Some(Message::WizardStep(step + 1)), Size::Md)
    };
    let bar = super::portion_bar(skin, (step + 1) as f32 / STEPS as f32, skin.accent, skin.wash(0.08), 4.0);
    // Steps that change settings can be put back, in case something went wrong.
    let reset: El<'_> = if (1..STEPS - 1).contains(&step) && step != LINKS_STEP {
        button(skin, Kind::Ghost, Some(Icon::Undo2), "Reset this step", Some(Message::WizardResetStep(step)), Size::Md)
    } else {
        space::horizontal().width(0).into()
    };
    let footer = row![back, reset, space::horizontal(), text(format!("Step {} of {STEPS}", step + 1)).size(skin.type_size(Type::Caption)).style(skin.faint_text()), next].spacing(skin.sp(1.5)).align_y(Alignment::Center);

    // The step slides in from the side it comes from and fades up.
    let t = app.anim_progress(crate::app::Anim::WizardStep);
    let shift = (1.0 - t) * 36.0 * app.wizard_dir;
    let moving = container(column![header, container(body).width(Length::Fill)].spacing(skin.sp(3.0)).max_width(1080))
        .padding(iced::Padding { left: shift.max(0.0), right: (-shift).max(0.0), top: 0.0, bottom: 0.0 })
        .width(Length::Fill);
    let moving = crate::transitions::reveal(moving, t, 0.0, skin.bg);
    let main = column![
        scrollable(container(moving).padding(iced::Padding { top: skin.sp(5.0), bottom: skin.sp(3.0), left: skin.sp(5.0), right: skin.sp(5.0) }).center_x(Length::Fill)).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()).height(Length::Fill),
        container(column![bar, footer].spacing(skin.sp(1.75))).padding([skin.sp(2.5), skin.sp(5.0)]),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let page = row![side, main];
    // Opaque and full-window: nothing of the app shows through.
    let screen = container(page).width(Length::Fill).height(Length::Fill).style(skin.window());
    let screen = crate::transitions::screen(screen, t_open, 18.0, skin.bg);
    Some(crate::transitions::inert(opaque(screen), leaving).into())
}

/// Theme and accent, as in Settings › Appearance.
fn look(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.appearance;
    let themes: Vec<cinder_core::theme::ThemeDef> = app.user_themes.iter().cloned().chain(cinder_core::theme::ThemeDef::builtin()).fold(Vec::new(), |mut v, t| {
        if !v.iter().any(|x: &cinder_core::theme::ThemeDef| x.name.eq_ignore_ascii_case(&t.name)) {
            v.push(t);
        }
        v
    });
    let cards = Row::with_children(themes.into_iter().map(|t| super::settings::theme_card(skin, t, a))).spacing(skin.sp(1.5)).wrap();
    let swatches = Row::with_children(
        std::iter::once(super::chip(skin, "From the theme".into(), None, a.accent_override.is_none(), edit(|c| c.appearance.accent_override = None))).chain(cinder_core::theme::ACCENT_SWATCHES.iter().map(|&sw| {
            iced::widget::button(space::horizontal().width(22).height(22))
                .on_press(edit(move |c| c.appearance.accent_override = Some(sw)))
                .padding(2)
                .style(skin.swatch(crate::style::c(sw), a.accent_override == Some(sw)))
                .into()
        })),
    )
    .spacing(8)
    .align_y(Alignment::Center);
    column![
        cards,
        rows(
            skin,
            vec![
                setting(skin, "Accent colour", "Buttons, highlights and the meters.", swatches),
                setting(skin, "Text size", "", slide(skin, 12.0..=18.0, a.font_size, 0.5, format!("{:.1} px", a.font_size), |v| edit(move |c| c.appearance.font_size = v))),
            ]
        ),
    ]
    .spacing(skin.sp(2.0))
    .into()
}

/// Game, Mic and one track per listed app, with a way to add more.
fn tracks(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let line = |glyph: Icon, tint: Color, name: String, what: &'static str, trailing: El<'static>| -> El<'_> {
        row![
            super::icon_tile(skin, glyph, tint, 32.0),
            column![text(name).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)), text(what).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(1).width(Length::Fill),
            trailing,
        ]
        .spacing(14)
        .align_y(Alignment::Center)
        .into()
    };
    let mut items: Vec<El<'_>> = vec![
        line(Icon::Gamepad2, super::hue::PURPLE, "Game".into(), "All detected games, mixed. Mute any of them on the Audio page.", space::horizontal().width(0).into()),
        line(Icon::Mic, super::hue::BLUE, "Mic".into(), if a.mic_enabled { "Your microphone" } else { "Off: switch it on in the last step" }, space::horizontal().width(0).into()),
    ];
    for entry in a.app_track_list() {
        let name = a.track_name(&entry).map(str::to_string).unwrap_or_else(|| cinder_engine::games::app_display_name(&entry));
        let look = super::app_look(&name);
        items.push(line(look.0, look.1, name, "Its own track", super::icon_button(skin, Icon::X, Some(Message::Unlist(crate::app::PickerTarget::AppTrack, entry.clone())))));
    }
    // Games added here: they join the Game track.
    for r in &app.config.games.rules {
        items.push(line(Icon::Gamepad2, super::hue::of(&r.name), r.name.clone(), "A game: on the Game track", space::horizontal().width(0).into()));
    }
    let none = a.app_track_list().is_empty();
    let add = button(skin, if none { Kind::Primary } else { Kind::Secondary }, Some(Icon::Plus), "Add an app", Some(Message::OpenAppPicker(crate::app::PickerTarget::TrackOrGame)), Size::Sm);
    column![
        rows(skin, vec![setting(skin, "Separate tracks for apps", "Off: only the game and your mic are recorded.", switch(skin, a.app_tracks_enabled, |v| edit(move |c| c.audio.app_tracks_enabled = v)))]),
        container(Column::with_children(items).spacing(skin.sp(1.5))).padding(skin.sp(2.0)).width(Length::Fill).style(skin.well()),
        row![add, text(if none { "Such as Discord or Spotify, each on a track of its own." } else { "Pick from running or installed apps." }).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(12).align_y(Alignment::Center),
        note(skin, Icon::Info, "Other apps aren't recorded, so a browser video never ends up in a clip.".into()),
    ]
    .spacing(skin.sp(1.5))
    .into()
}

fn note<'a>(skin: Skin, glyph: Icon, s: String) -> El<'a> {
    container(row![icon(glyph, 15.0, skin.accent), text(s).size(skin.type_size(Type::Caption))].spacing(10).align_y(Alignment::Center))
        .padding([10, 14])
        .width(Length::Fill)
        .style(skin.well())
        .into()
}

fn welcome(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let point = |g: Icon, t: &'static str, d: &'static str| -> El<'_> {
        row![
            icon(g, 18.0, skin.accent),
            column![text(t).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)), text(d).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2),
        ]
        .spacing(14)
        .align_y(Alignment::Center)
        .into()
    };
    column![
        point(Icon::History, "Replay buffer", "Press a key to save what just happened."),
        point(Icon::CircleDot, "Recordings", "Record by hand, or whole game sessions automatically."),
        point(Icon::Scissors, "Quick edits", "Trim, cut and join clips, with every audio track separate."),
    ]
    .spacing(skin.sp(1.75))
    .into()
}

/// A big choice tile: icon, title and a line of detail.
fn tile<'a>(skin: Skin, glyph: Icon, title: &'a str, detail: String, selected: bool, msg: Message) -> El<'a> {
    pressable(
        column![
            icon(glyph, 18.0, if selected { skin.accent } else { skin.muted }),
            text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)),
            text(detail).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(4),
    )
    .on_press(msg)
    .selected(selected)
    .padding([12.0, 14.0])
    .width(Length::Fill)
    .speed(skin.motion)
    .style(skin.tile_i())
    .into()
}

/// A row of quick choices (durations and the like).
fn choices<'a, T: Copy + PartialEq + 'a>(skin: Skin, items: Vec<(T, String, bool)>, selected: Option<T>, on: impl Fn(T) -> Message + 'a) -> El<'a> {
    Row::with_children(items.into_iter().map(|(v, label, enabled)| {
        pressable(text(label).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
            .on_press_maybe(enabled.then(|| on(v)))
            .selected(selected == Some(v))
            .padding([6.0, 12.0])
            .speed(skin.motion)
            .style(skin.chip_i())
            .into()
    }))
    .spacing(6)
    .wrap()
    .into()
}

fn screen(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let (color, state) = match app.status.capture {
        cinder_engine::CaptureState::Live => (skin.success, "Sharing your screen"),
        cinder_engine::CaptureState::Paused => (skin.success, "Screen chosen"),
        cinder_engine::CaptureState::Starting => (skin.accent, "Waiting for your desktop…"),
        cinder_engine::CaptureState::Off => (skin.muted, "No screen chosen yet"),
    };
    let res = super::screen_sizes(app);
    // The system's own short name for the shared screen, once known.
    let named = app.status.screen.as_ref().filter(|_| app.status.capture != cinder_engine::CaptureState::Off).map(|n| format!("Sharing {n}"));
    let state: &str = match &named {
        Some(n) => n.as_str(),
        None => state,
    };
    let cap = &app.config.capture;
    let modes = row![
        tile(skin, Icon::Monitor, "Everything on my monitor", "Desktop, apps and games: whatever is on screen.".into(), !cap.games_only, edit(|c| c.capture.games_only = false)),
        tile(skin, Icon::Gamepad2, "Only games", "Only captures while a game is in focus.".into(), cap.games_only, edit(|c| c.capture.games_only = true)),
    ]
    .spacing(skin.sp(1.0));
    column![
        modes,
        rows(
            skin,
            vec![
                setting(
                    skin,
                    "Screen",
                    "Pick the monitor you play on.",
                    row![status_dot(skin, color, 8.0), text(format!("{state}{res}")).size(skin.type_size(Type::Label)), button(skin, Kind::Secondary, Some(Icon::Monitor), "Choose…", Some(Message::ReselectScreen), Size::Sm)]
                        .spacing(10)
                        .align_y(Alignment::Center),
                ),
            ],
        ),
        advanced(
            app,
            Drawer::Setup,
            "Folders for games",
            changed(&[!app.config.storage.per_game_folders]),
            setting(skin, "A folder for each game", "Sorts clips into a folder per game.", switch(skin, app.config.storage.per_game_folders, |v| edit(move |c| c.storage.per_game_folders = v))),
        ),
        note(
            skin,
            Icon::Info,
            if cap.games_only {
                "Steam, Proton, Lutris, Heroic and Flatpak games are found automatically. Add others in Settings › Games.".into()
            } else {
                "To keep an app (like a password manager) out of clips, add it under Settings › Capture › Never record.".into()
            }
        ),
    ]
    .spacing(skin.sp(1.5))
    .into()
}

fn quality(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let p = cap.profile();
    let own = app.drawer_open(Drawer::Quality);
    let face = |name: &'static str, detail: String, glyph: Icon, selected: bool, msg: Message| -> El<'_> {
        pressable(
            column![
                icon(glyph, 16.0, if selected { skin.accent } else { skin.muted }),
                text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)),
                text(detail).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(text::Wrapping::None),
            ]
            .spacing(4),
        )
        .on_press(msg)
        .selected(selected)
        .padding([10.0, 12.0])
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.tile_i())
        .into()
    };
    let mut tiles = Row::with_children(
        [(Preset::Light720p60, "Light", Icon::Cpu), (Preset::Balanced1080p60, "Balanced", Icon::Gauge), (Preset::Sharp1440p60, "Sharp", Icon::Monitor), (Preset::High1440p120, "High refresh", Icon::Zap)].into_iter().map(
            |(pr, name, glyph)| {
                let prof = pr.profile();
                let selected = !own && QualityDraft::of(&prof) == QualityDraft::of(&p);
                let pick = edit(move |c| {
                    // Keep a 10-bit choice when switching presets.
                    let ten = c.capture.profile().bit_depth >= 10;
                    c.capture.preset = pr;
                    if ten {
                        c.capture.custom = pr.profile();
                        c.capture.preset = Preset::Custom;
                        set_ten_bit(&mut c.capture, true);
                    }
                });
                face(name, format!("{}p · {} fps", prof.height, prof.fps), glyph, selected, Message::Batch(vec![pick, Message::SetDrawer(Drawer::Quality, false)]))
            },
        ),
    )
    .spacing(skin.sp(1.0));
    tiles = tiles.push(face("Custom", "Your own mix".into(), Icon::SlidersHorizontal, own, Message::OwnQuality));
    let ten = p.bit_depth >= 10;
    let mut items = vec![setting(
        skin,
        "10-bit colour",
        "Smoother gradients. Needs a GPU from about 2016 or newer.",
        switch(skin, ten, |v| custom(move |prof| {
            let mut c = Capture { custom: prof.clone(), preset: Preset::Custom, ..Default::default() };
            set_ten_bit(&mut c, v);
            *prof = c.custom;
        })),
    )];
    if ten {
        items.push(setting(
            skin,
            "HDR",
            "Auto records HDR only when your screen is in HDR.",
            pick(skin, &HdrMode::ALL[..], Some(p.hdr), |m| custom(move |prof| prof.hdr = m)),
        ));
    }
    items.push(setting(skin, "Codec", "HEVC and AV1 look better at the same size. H.264 plays everywhere.", pick(skin, &Codec::ALL[..], Some(p.codec), |v| custom(move |prof| {
        prof.codec = v;
        if !v.supports_10bit() {
            prof.bit_depth = 8;
            prof.hdr = HdrMode::Off;
        }
    }))));
    let count = changed(&[ten, p.hdr != HdrMode::Off]);
    column![column![tiles, own_quality(app)], advanced(app, Drawer::Setup, "10-bit colour, HDR, codec", count, rows(skin, items))]
        .push(crate::transitions::fold(
            // (The sliders say so themselves.)
            note(skin, Icon::Info, format!("{}×{} at {} fps, {} {} Mb/s.", p.width, p.height, p.fps, if p.rate_control == cinder_core::preset::RateControl::Quality { "up to" } else { "about" }, p.bitrate_kbps / 1000)),
            1.0 - app.drawer_progress(Drawer::Quality),
        ))
        .spacing(skin.sp(1.75))
        .into()
}

fn buffer(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let d = Capture::default();
    let len = cap.replay_seconds;
    let quick: Vec<(u32, String, bool)> = [30u32, 60, 120, 300, 600, 900, 1800].into_iter().map(|s| (s, fmt_duration(Duration::from_secs(s as u64)), true)).collect();
    column![
        choices(skin, quick, Some(len), |s| edit(move |c| c.capture.replay_seconds = s)),
        rows(
            skin,
            vec![
                setting(
                    skin,
                    "Keep the last",
                    "",
                    slide(skin, *Capture::REPLAY_RANGE.start() as f32..=*Capture::REPLAY_RANGE.end() as f32, len as f32, 15.0, fmt_duration(Duration::from_secs(len as u64)), |v| {
                        edit(move |c| c.capture.replay_seconds = ((v / 15.0).round() * 15.0).max(15.0) as u32)
                    }),
                ),
                buffer_estimate(app),
            ],
        ),
        advanced(
            app,
            Drawer::Setup,
            "Memory and disk",
            changed(&[cap.replay_ram_limit_mb != d.replay_ram_limit_mb, cap.replay_spill_to_disk != d.replay_spill_to_disk]),
            rows(
                skin,
                vec![
                    setting(skin, "Memory limit", "", slide(skin, 256.0..=8192.0, cap.replay_ram_limit_mb as f32, 256.0, format!("{:.1} GB", cap.replay_ram_limit_mb as f32 / 1000.0), |v| edit(move |c| c.capture.replay_ram_limit_mb = v as u32))),
                    setting(
                        skin,
                        "Spill to disk",
                        "Older footage moves to disk instead of being lost when memory is full.",
                        switch(skin, cap.replay_spill_to_disk, |v| edit(move |c| c.capture.replay_spill_to_disk = v)),
                    ),
                ],
            ),
        ),
    ]
    .spacing(skin.sp(1.5))
    .into()
}

fn clip(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let buf = cap.replay_seconds;
    let mut quick: Vec<(Option<u32>, String, bool)> = vec![(None, format!("Whole buffer ({})", fmt_duration(Duration::from_secs(buf as u64))), true)];
    quick.extend([15u32, 30, 45, 60, 90, 120, 180, 300].into_iter().map(|s| (Some(s), fmt_duration(Duration::from_secs(s as u64)), s < buf)));
    let selected = Some(cap.clip_seconds.filter(|s| *s < buf));
    let mut page = column![choices(skin, quick, selected, |s| edit(move |c| c.capture.clip_seconds = s))].spacing(skin.sp(1.5));
    if cap.clip_seconds.is_some_and(|s| s < buf) {
        let len = cap.clip_length();
        page = page.push(setting(skin, "Exact length", "", slide(skin, Capture::MIN_CLIP_SECS as f32..=buf as f32, len as f32, 5.0, fmt_duration(Duration::from_secs(len as u64)), |v| {
            edit(move |c| c.capture.clip_seconds = Some((((v / 5.0).round() * 5.0) as u32).max(Capture::MIN_CLIP_SECS)))
        })));
    }
    page.push(advanced(
        app,
        Drawer::Setup,
        "What happens to the buffer",
        changed(&[cap.clear_after_save != Capture::default().clear_after_save]),
        setting(
            skin,
            "Clear the buffer after saving",
            "Each clip starts where the last one ended, so nothing repeats.",
            switch(skin, cap.clear_after_save, |v| edit(move |c| c.capture.clear_after_save = v)),
        ),
    ))
    .into()
}

/// 10-bit on (HEVC unless the codec already carries 10-bit, HDR following
/// the screen) or off (8-bit, no HDR).
fn set_ten_bit(c: &mut Capture, on: bool) {
    let p = &mut c.custom;
    if on {
        p.bit_depth = 10;
        if !p.codec.supports_10bit() {
            p.codec = Codec::Hevc;
        }
        if p.hdr == HdrMode::Off {
            p.hdr = HdrMode::Auto;
        }
    } else {
        p.bit_depth = 8;
        p.hdr = HdrMode::Off;
    }
}

fn mic(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let (choices, selected) = super::audio::mic_choices(app);
    let device = row![
        super::dropdown::pick(skin, &choices, Some(selected), |c: super::audio::MicChoice| edit(move |cfg| cfg.audio.mic_device = c.name.clone())),
        super::small_button(skin, "Refresh", Message::RefreshInputs),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let hint = match &app.inputs {
        None => "Looking for inputs…",
        Some(Err(_)) => "Could not list the inputs; the system default is used.",
        Some(Ok(_)) => "Only this input is recorded.",
    };
    let mut items = vec![setting(skin, "Record my microphone", "On its own track in every file, and in the Master mix.", switch(skin, a.mic_enabled, |v| edit(move |c| c.audio.mic_enabled = v)))];
    if a.mic_enabled {
        items.push(setting(skin, "Input", hint, device));
        items.push(setting(skin, "Noise suppression", "Removes keyboard clatter and fans.", switch(skin, a.mic_noise_suppression, |v| edit(move |c| c.audio.mic_noise_suppression = v))));
        items.push(super::meter(skin, "Level", &app.mic_meter, true));
    }
    let mut page = column![rows(skin, items)].spacing(skin.sp(1.5));
    if a.mic_enabled {
        let (d, m) = a.balance_gains();
        let mono = setting(skin, "Mono", "For mics that only come through on one side.", switch(skin, a.mic_mono, |v| edit(move |c| c.audio.mic_mono = v)));
        let balance = super::setting_block(
            skin,
            "Desktop and mic balance",
            "How loud each is in the Master track.",
            super::value_slider(
                skin,
                -1.0..=1.0,
                a.mix_balance,
                0.05,
                Some(("Desktop", "Mic")),
                format!("{:.0}% · {:.0}%", d * 100.0, m * 100.0),
                |v| edit(move |c| c.audio.mix_balance = (v * 20.0).round() / 20.0),
                None,
            ),
        );
        let count = changed(&[a.mic_mono, a.mix_balance != 0.0]);
        page = page.push(advanced(app, Drawer::Setup, "Mono, desktop and mic balance", count, rows(skin, vec![mono, balance])));
    }
    page.into()
}

fn keys(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    use cinder_core::ipc::Action;
    let key_row = |label: &'static str, action: Action| -> El<'_> { setting(skin, label, "", super::shortcut_picker(app, crate::app::KeyTarget::Action(action))) };
    let mut col: Column<'_, Message> = column![rows(
        skin,
        vec![
            key_row("Save clip", Action::SaveClip),
            key_row("Start / stop recording", Action::ToggleRecording),
            key_row("Screenshot", Action::Screenshot),
            key_row("Screenshot a region", Action::ScreenshotRegion),
            key_row("Mute / unmute mic", Action::ToggleMic),
        ],
    )]
    .spacing(skin.sp(1.5));
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        col = col.push(note(skin, Icon::Keyboard, "Your desktop will ask once to allow these. Allow them so they work in games.".into()));
    }
    let fb = &app.config.feedback;
    let d = cinder_core::config::Config::default().feedback;
    let sound = setting(skin, "Play a sound when a clip is saved", "So you know it worked without leaving the game.", switch(skin, fb.sound, |v| edit(move |c| c.feedback.sound = v)));
    let more = vec![
        setting(skin, "Sound volume", "", slide(skin, 0.0..=1.0, fb.sound_volume, 0.05, format!("{:.0}%", fb.sound_volume * 100.0), |v| edit(move |c| c.feedback.sound_volume = v))),
        setting(skin, "Desktop notifications", "", pick(skin, &NotifyWhen::ALL[..], Some(fb.notify), |v| edit(move |c| c.feedback.notify = v))),
    ];
    let count = changed(&[fb.sound_volume != d.sound_volume, fb.notify != d.notify]);
    col = col.push(super::divider(skin)).push(sound).push(advanced(app, Drawer::Setup, "Sound volume, notifications", count, rows(skin, more)));
    col = col.push(note(skin, Icon::Info, "Add keys for shorter clips in Settings › Hotkeys.".into()));
    col.into()
}

fn links(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let status: El<'_> = if app.cloudflared {
        row![status_dot(skin, skin.success, 8.0), text("Installed").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))].spacing(8).align_y(Alignment::Center).into()
    } else {
        super::viewer::install_button(skin)
    };
    let hint = if app.cloudflared { "Ready. Open a clip and choose Share to make a link." } else { "Not installed. Cinder notices by itself once it is." };
    let mut card = column![setting(skin, "cloudflared", hint, status)].spacing(skin.sp(1.5));
    if !app.cloudflared
        && let Some(c) = crate::links::install_command()
    {
        card = card.push(container(text(c).size(skin.type_size(Type::Label)).font(skin.mono())).padding([10, 14]).width(Length::Fill).style(skin.well()));
    }
    column![
        rows(skin, vec![card.into()]),
        note(skin, Icon::Info, "Nothing is public until you make a link, and they stop when you quit Cinder. Without cloudflared, Copy for Discord still works.".into()),
    ]
    .spacing(skin.sp(1.5))
    .into()
}

fn done(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let cap = &app.config.capture;
    let key = app.config.hotkeys.clip_key().unwrap_or("the Save clip button");
    let what = fmt_duration(Duration::from_secs(cap.clip_length() as u64));
    let hero = container(
        column![
            text(format!("Press {key}")).size(skin.type_size(Type::Heading) + 4.0).font(skin.weight(Weight::Semibold)),
            text(format!("to save the last {what}.")).size(skin.type_size(Type::Body)),
        ]
        .spacing(4)
        .align_x(Alignment::Center),
    )
    .padding(skin.sp(2.5))
    .center_x(Length::Fill)
    .style(skin.fill(skin.soft(skin.accent, 0.14), skin.radius));
    let p = cap.profile();
    let line = |k: &'static str, v: String| -> El<'_> {
        row![text(k).size(skin.type_size(Type::Label)).style(skin.muted_text()).width(Length::Fill), text(v).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))].spacing(8).into()
    };
    let a = &app.config.audio;
    let summary = container(
        column![
            line("Capturing", if cap.games_only { "Only games".into() } else { "Everything on screen".into() }),
            line("Video", format!("{}p · {} fps{}", p.height, p.fps, if p.bit_depth >= 10 { " · 10-bit" } else { "" })),
            line("Buffer", fmt_duration(Duration::from_secs(cap.replay_seconds as u64))),
            line("Clip", if cap.clip_seconds.is_some() { what.clone() } else { "Whole buffer".into() }),
            line("Microphone", if a.mic_enabled { "On, own track".into() } else { "Off".into() }),
        ]
        .spacing(6),
    )
    .padding([12, 16])
    .width(Length::Fill)
    .style(skin.well());
    let share = rows(
        skin,
        vec![
            setting(skin, "Discord upload limit", "Share fits clips to it. Pick your plan.", super::share_size(skin, app.config.storage.share_limit_mb)),
            setting(skin, "Start when you log in", "Ready to clip as soon as you log in.", switch(skin, app.config.general.start_on_login, |v| edit(move |c| c.general.start_on_login = v))),
        ],
    );
    let extras: Vec<El<'_>> = vec![summary.into(), share, note(skin, Icon::Bell, "You can change all of this later in Settings.".into())];
    column![hero, Column::with_children(extras).spacing(skin.sp(1.0))].spacing(skin.sp(2.0)).into()
}
