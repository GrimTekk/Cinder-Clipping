//! Home: the live dashboard. A preview of what is being captured with the
//! main controls under it, the buffer, game and audio at a glance, and the
//! latest captures.

use super::{
    badge, button, card, card_titled, icon, meter, overline, page_header, progress_bar, status_dot, status_line, switch, El, Kind,
    Size,
};
use crate::app::{edit, fmt_duration, Cinder, Message, Tab};
use crate::icons::Icon;
use crate::library::{human_age, human_bytes, LibraryItem, Totals};
use crate::style::{Skin, Type};
use crate::widgets::pressable;
use cinder_core::cleanup::MediaKind;
use cinder_core::config::GameAction;
use cinder_core::ipc::Action;
use cinder_engine::{RecordingState, ScreenshotKind};
use iced::font::Weight;
use iced::widget::{column, container, responsive, row, scrollable, space, stack, text, Row};
use iced::{Alignment, Color, Length};

/// Below this width the side column moves under the preview.
const STACK_BELOW: f32 = 1240.0;

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let (color, headline, detail) = status_line(app);
    let sub = row![
        status_dot(skin, color, 7.0),
        text(headline).size(skin.type_size(Type::Body) - 0.5).font(skin.weight(Weight::Medium)),
        text("·").style(skin.faint_text()),
        text(detail).size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let shots = row![
        button(skin, Kind::Secondary, Some(Icon::Camera), "Screenshot", Some(Message::Screenshot(ScreenshotKind::Monitor)), Size::Md),
        button(skin, Kind::Quiet, Some(Icon::Scan), "Region", Some(Message::Screenshot(ScreenshotKind::Region)), Size::Md),
        button(skin, Kind::Quiet, Some(Icon::AppWindow), "Window", Some(Message::Screenshot(ScreenshotKind::Window)), Size::Md),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    let header = page_header(skin, "Home", sub, vec![shots.into()]);

    let side = column![buffer_card(app), game_card(app), audio_card(app)].spacing(skin.sp(2.0));
    let top: El<'_> = if app.window_width < STACK_BELOW {
        column![hero(app), row![column![buffer_card(app), game_card(app)].spacing(skin.sp(2.0)).width(Length::FillPortion(1)), container(audio_card(app)).width(Length::FillPortion(1))].spacing(skin.sp(2.0))]
            .spacing(skin.sp(2.0))
            .into()
    } else {
        row![container(hero(app)).width(Length::FillPortion(13)), container(side).width(Length::FillPortion(7))].spacing(skin.sp(2.0)).into()
    };

    scrollable(column![header, top, recent(app)].spacing(skin.sp(2.5)).padding(iced::Padding { right: 12.0, ..Default::default() }))
        .style(skin.scroll())
        .height(Length::Fill)
        .into()
}

/// The preview and the main controls.
fn hero(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let recording = s.recording != RecordingState::Idle;

    let preview = responsive(move |size| {
        let h = (size.width * 9.0 / 16.0).min(520.0);
        let media: El<'_> = match &app.preview {
            // Drawn straight from a GPU texture at the preview's real size.
            Some(frame) => crate::video::surface(crate::video::Surface::HomePreview, frame.clone()),
            None => container(
                column![
                    super::brand_glyph(44.0),
                    text(match s.capture {
                        cinder_engine::CaptureState::Starting => "Waiting for your desktop to share the screen",
                        cinder_engine::CaptureState::Paused => "Capture is paused. Turn the replay buffer on to resume",
                        _ if s.replay_enabled => "Waiting for the first frame",
                        _ => "Preview appears while Cinder is capturing",
                    })
                        .size(skin.type_size(Type::Caption))
                        .style(skin.muted_text()),
                ]
                .spacing(12)
                .align_x(Alignment::Center),
            )
            .center(Length::Fill)
            .into(),
        };
        let framed = container(media).width(Length::Fill).height(h).clip(true).style(skin.media(skin.radius));
        stack![framed, preview_overlay(app)].into()
    })
    .height(Length::Shrink);

    let save = button(skin, Kind::Primary, Some(Icon::History), "Save clip", s.replay_enabled.then_some(Message::Run(Action::SaveClip)), Size::Lg);
    let rec = if recording {
        button(skin, Kind::Danger, Some(Icon::Square), "Stop", Some(Message::Run(Action::ToggleRecording)), Size::Lg)
    } else {
        button(skin, Kind::Secondary, Some(Icon::CircleDot), "Record", Some(Message::Run(Action::ToggleRecording)), Size::Lg)
    };
    let pause = button(
        skin,
        Kind::Secondary,
        Some(if s.recording == RecordingState::Paused { Icon::Play } else { Icon::Pause }),
        "",
        recording.then_some(Message::Run(Action::TogglePause)),
        Size::Lg,
    );
    let hk = &app.config.hotkeys;
    let hint = text(format!("{}  save  ·  {}  record", hk.save_clip, hk.toggle_recording)).size(skin.type_size(Type::Caption)).style(skin.faint_text());
    let controls = row![save, rec, pause, space::horizontal(), hint].spacing(skin.sp(1.0)).align_y(Alignment::Center);

    card(skin, column![preview, controls].spacing(skin.sp(2.0)))
}

/// Badges drawn over the preview.
fn preview_overlay(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let pulse = crate::app::pulse(app.now);
    let state_chip: El<'_> = match s.recording {
        RecordingState::Recording => chip_on_media(skin, Some(Color { a: 0.5 + 0.5 * pulse, ..skin.recording }), format!("REC  {}", fmt_duration(s.recording_elapsed))),
        RecordingState::Paused => chip_on_media(skin, Some(skin.warning), format!("PAUSED  {}", fmt_duration(s.recording_elapsed))),
        RecordingState::Idle if s.replay_enabled => chip_on_media(skin, Some(skin.success), format!("REPLAY  {}", fmt_duration(crate::app::buffer_shown(s)))),
        RecordingState::Idle => chip_on_media(skin, None, "IDLE".into()),
    };
    let mut specs = Row::new().spacing(6);
    if s.resolution.0 > 0 {
        specs = specs.push(chip_on_media(skin, None, format!("{}×{}", s.resolution.0, s.resolution.1)));
        specs = specs.push(chip_on_media(skin, None, format!("{} FPS", s.fps)));
    }
    if !s.encoder.is_empty() {
        specs = specs.push(chip_on_media(skin, None, s.encoder.to_uppercase()));
    }
    let mut top = row![state_chip, space::horizontal()].align_y(Alignment::Center);
    if !app.config.audio.mic_enabled || s.mic_muted {
        top = top.push(container(icon(Icon::MicOff, 14.0, Color::WHITE)).padding(6).style(skin.scrim_badge()));
    }
    container(column![top, space::vertical(), specs]).padding(12).width(Length::Fill).height(Length::Fill).into()
}

fn chip_on_media<'a>(skin: Skin, dot: Option<Color>, label: String) -> El<'a> {
    let mut r = Row::new().spacing(6).align_y(Alignment::Center);
    if let Some(c) = dot {
        r = r.push(status_dot(skin, c, 7.0));
    }
    r = r.push(text(label).size(skin.type_size(Type::Overline) + 0.5).font(skin.mono()).style(Skin::colored(Color::WHITE)));
    container(r).padding([4, 8]).style(skin.scrim_badge()).into()
}

fn buffer_card(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let on = s.replay_enabled;
    let shown = crate::app::buffer_shown(s);
    let frac = if s.buffer_target.is_zero() { 0.0 } else { shown.as_secs_f32() / s.buffer_target.as_secs_f32() };
    let big = row![
        text(fmt_duration(shown)).size(skin.type_size(Type::Display)).font(skin.weight(Weight::Semibold)).line_height(1.0),
        text(format!("/ {}", fmt_duration(s.buffer_target))).size(skin.type_size(Type::Body)).style(skin.muted_text()),
    ]
    .spacing(8)
    .align_y(Alignment::End);
    let facts = row![
        text(if s.buffer_disk_bytes > 0 { format!("Buffer {} in RAM · {} on disk", human_bytes(s.buffer_bytes), human_bytes(s.buffer_disk_bytes)) } else { format!("Buffer {} in RAM", human_bytes(s.buffer_bytes)) })
            .size(skin.type_size(Type::Caption))
            .style(skin.muted_text()),
        space::horizontal(),
        text(if on && s.buffer_full { "Full · oldest drops off" } else if on { "Filling" } else { "Paused" })
            .size(skin.type_size(Type::Caption))
            .style(skin.muted_text()),
    ];
    let total = (s.app_memory > 0).then(|| {
        text(format!("Cinder is using {} of memory in total", human_bytes(s.app_memory))).size(skin.type_size(Type::Caption)).style(skin.faint_text())
    });
    let toggle = switch(skin, on, |_| Message::Run(Action::ToggleReplay));
    let mut body = column![big, progress_bar(skin, if on { frac } else { 0.0 }, 6.0), facts].spacing(skin.sp(1.25));
    if let Some(t) = total {
        body = body.push(t);
    }
    card_titled(skin, "Replay buffer", Some(toggle), body)
}

fn game_card(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let s = &app.status;
    let detection = app.config.games.detection_enabled;
    let body: El<'_> = match (&s.game, detection) {
        (Some(g), _) => {
            let rule = app.config.games.rules.iter().find(|r| r.name.eq_ignore_ascii_case(g)).map(|r| r.action).unwrap_or(app.config.games.default_action);
            let (label, color) = match rule {
                GameAction::AutoRecord => ("Recording the session", skin.recording),
                GameAction::BufferOnly => ("Replay buffer only", skin.success),
                GameAction::Ignore => ("Ignored", skin.muted),
            };
            row![
                container(icon(Icon::Gamepad2, 20.0, skin.accent)).padding(10).style(skin.fill(skin.soft(skin.accent, 0.12), skin.radius)),
                column![text(g.clone()).size(skin.type_size(Type::Heading)).font(skin.weight(Weight::Semibold)), badge(skin, label, color)].spacing(6),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
        }
        (None, true) => row![
            container(icon(Icon::Gamepad2, 20.0, skin.muted)).padding(10).style(skin.fill(skin.wash(0.05), skin.radius)),
            column![
                text("No game running").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                text("Steam, Proton, Wine, Flatpak and installed games are picked up automatically.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into(),
        (None, false) => row![
            text("Game detection is off.").size(skin.type_size(Type::Body)).style(skin.muted_text()).width(Length::Fill),
            button(skin, Kind::Secondary, None, "Turn on", Some(edit(|c| c.games.detection_enabled = true)), Size::Sm),
        ]
        .align_y(Alignment::Center)
        .into(),
    };
    let manage = button(skin, Kind::Ghost, None, "Rules", Some(Message::OpenGamesSettings), Size::Sm);
    card_titled(skin, "Game", Some(manage), body)
}

fn audio_card(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let m = &app.meters;
    let mic_on = a.mic_enabled && !app.status.mic_muted;
    let meters = column![
        meter(skin, "Master", &m[0], a.master_enabled),
        meter(skin, "Game", &m[1], true),
        meter(skin, "Mic", &m[2], mic_on),
        meter(skin, "Comms", &m[3], a.comms_enabled),
    ]
    .spacing(skin.sp(1.0));
    let mic = pressable(
        row![icon(if mic_on { Icon::Mic } else { Icon::MicOff }, 15.0, if mic_on { skin.accent } else { skin.muted }), text(if mic_on { "Mic on" } else { "Mic off" }).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium))]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .on_press(if a.mic_enabled { Message::Run(Action::ToggleMic) } else { edit(|c| c.audio.mic_enabled = true) })
    .selected(mic_on)
    .padding([5.0, 10.0])
    .speed(skin.motion)
    .style(skin.chip_i());
    card_titled(skin, "Audio", Some(mic.into()), meters)
}

/// The latest captures, as a strip of thumbnails.
fn recent(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let totals = Totals::of(&app.library);
    let summary = text(format!("{} captures · {}", totals.count(), human_bytes(totals.total_bytes()))).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let all = button(skin, Kind::Ghost, Some(Icon::ChevronRight), "Library", Some(Message::SelectTab(Tab::Library)), Size::Sm);
    let items: Vec<&LibraryItem> = app.library.iter().take(5).collect();
    let body: El<'_> = if items.is_empty() {
        row![
            container(icon(Icon::Film, 18.0, skin.muted)).padding(10).style(skin.fill(skin.wash(0.05), skin.radius)),
            text("Your clips, recordings and screenshots will show up here.").size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    } else {
        let mut r = Row::with_children(items.into_iter().map(|i| recent_tile(app, i))).spacing(skin.sp(1.5));
        for _ in app.library.len().min(5)..5 {
            r = r.push(space::horizontal().width(Length::FillPortion(1)));
        }
        r.into()
    };
    card(skin, column![row![column![overline(skin, "Recent"), summary].spacing(4).width(Length::Fill), all].align_y(Alignment::Center), body].spacing(skin.sp(1.75)))
}

fn recent_tile<'a>(app: &'a Cinder, item: &'a LibraryItem) -> El<'a> {
    let skin = app.skin;
    let thumb = super::library::thumb(app, item, 96.0, skin.radius);
    let kind = match item.kind {
        MediaKind::Clip => "Clip",
        MediaKind::Session => "Session",
        MediaKind::Screenshot => "Screenshot",
        MediaKind::BufferTemp => "Temp",
    };
    let body = column![
        thumb,
        column![
            container(text(item.display_title().to_string()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(iced::widget::text::Wrapping::None)).width(Length::Fill).clip(true),
            text(format!("{kind} · {}", human_age(item.modified))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2)
        .padding([0, 4]),
    ]
    .spacing(8);
    let path = item.path.clone();
    let tile = pressable(body)
        .on_press(Message::OpenInLibrary(path))
        .padding(4)
        .width(Length::FillPortion(1))
        .speed(skin.motion)
        .style(move |i| {
            let mut s = skin.row_i()(i);
            s.border.radius = skin.r_lg().into();
            s
        });
    container(super::menu::with_menu(tile, super::menu::MenuTarget::LibraryItem(item.path.clone()))).width(Length::FillPortion(1)).into()
}

