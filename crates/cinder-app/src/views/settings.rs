//! Settings: a category rail on the left and the selected page on the right.
//! Every page is built from the same rows, switches and pickers, and shows a
//! live preview of what its options do where that helps.

use super::{badge, button, card, card_titled, divider, drawer, icon, overline, page_header, rows, section, segmented, setting, small_button, status_dot, subtitle, switch, El, Kind, Size};
use crate::app::{edit, fmt_duration, Cinder, Drawer, Message, SettingsPage};
use crate::icons::Icon;
use crate::library::{human_bytes, Totals};
use crate::style::{c, mix, Skin, Type};
use crate::widgets::{pill_track, pressable};
use cinder_core::config::{Capture, Config, Container, GameAction, GameRule, General, HotkeyBackend, ImageFormat};
use cinder_core::ipc::Action;
use cinder_core::preset::{Codec, ColorRange, ColorSpace, EncoderBackend, EncoderProfile, Preset, RateControl};
use cinder_core::template::{self, CaptureKind, TemplateContext};
use cinder_core::theme::{Corner, Density, ThemeDef, ACCENT_SWATCHES};
use iced::font::Weight;
use iced::widget::{button as iced_button, column, container, pick_list, row, scrollable, slider, space, text, text_input, Column, Row};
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
        SettingsPage::Appearance => appearance(app),
    };
    let header = page_header(skin, page.label(), subtitle(skin, page.blurb()), vec![]);
    let content = scrollable(column![header, body].spacing(skin.sp(2.5)).padding(iced::Padding { right: 14.0, bottom: 12.0, ..Default::default() }))
        .style(skin.scroll())
        .height(Length::Fill);
    row![nav(app), container(content).width(Length::Fill).max_width(980)].spacing(skin.sp(3.0)).into()
}

fn nav(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let compact = app.window_width < 1180.0;
    let items = Column::with_children(SettingsPage::ALL.iter().map(|&p| {
        let selected = app.settings_page == p;
        let mut r = Row::new().spacing(12).align_y(Alignment::Center).push(icon(p.icon(), 16.0, if selected { skin.accent } else { skin.muted }));
        if !compact {
            r = r.push(text(p.label()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)));
        }
        pressable(r).on_press(Message::SelectSettings(p)).selected(selected).padding([9.0, 12.0]).width(Length::Fill).speed(skin.motion).style(skin.nav_i()).into()
    }))
    .spacing(2);
    let track = pill_track(items, SettingsPage::ALL.iter().position(|p| *p == app.settings_page))
        .background(skin.wash(if skin.dark { 0.07 } else { 0.06 }))
        .border(Border { radius: skin.radius.into(), ..Border::default() })
        .speed(skin.motion);
    let mut col = column![].spacing(skin.sp(1.0));
    if !compact {
        col = col.push(overline(skin, "Settings"));
    }
    container(col.push(track)).width(if compact { 60.0 } else { 196.0 }).into()
}

fn pick<'a, T>(skin: Skin, options: impl std::borrow::Borrow<[T]> + 'a, selected: Option<T>, on: impl Fn(T) -> Message + 'a) -> El<'a>
where
    T: ToString + PartialEq + Clone + 'a,
{
    pick_list(options, selected, on)
        .text_size(skin.type_size(Type::Label))
        .padding([7, 12])
        .style(skin.pick())
        .menu_style(skin.menu())
        .into()
}

fn slide<'a>(skin: Skin, range: std::ops::RangeInclusive<f32>, value: f32, step: f32, label: String, on: impl Fn(f32) -> Message + 'a) -> El<'a> {
    row![
        slider(range, value, on).step(step).width(200).style(skin.slider()),
        text(label).size(skin.type_size(Type::Label)).font(skin.mono()).width(84).align_x(Alignment::End),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn input<'a>(skin: Skin, placeholder: &'a str, value: &str, width: f32, on: impl Fn(String) -> Message + 'a) -> El<'a> {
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
fn custom(f: impl Fn(&mut EncoderProfile) + Send + Sync + 'static) -> Message {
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
            .width(340)
            .padding([7, 10])
            .size(skin.type_size(Type::Label))
            .style(skin.input()),
        super::icon_button(skin, Icon::FolderOpen, Some(Message::OpenPath(value.to_path_buf()))),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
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
                setting(skin, "Start hidden in the tray", "Capture still starts; open the window from the tray.", switch(skin, g.start_minimized, |v| edit(move |c| c.general.start_minimized = v))),
                setting(skin, "Keep running when the window closes", "The replay buffer keeps going with almost no CPU use.", switch(skin, g.close_to_tray, |v| edit(move |c| c.general.close_to_tray = v))),
                setting(skin, "Desktop notifications when hidden", "", switch(skin, g.notifications, |v| edit(move |c| c.general.notifications = v))),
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
    let tray = card_titled(
        skin,
        "Tray menu",
        None,
        row![column![text("Quick actions at the top of the tray menu.").size(skin.type_size(Type::Caption)).style(skin.muted_text()), choices].spacing(skin.sp(1.5)).width(Length::Fill), preview]
            .spacing(skin.sp(3.0)),
    );

    let socket = section(
        skin,
        "Control socket",
        column![
            row![status_dot(skin, if matches!(app.ipc_socket, Some(Ok(_))) { skin.success } else { skin.warning }, 7.0), text(ipc_line).size(skin.type_size(Type::Label)).font(skin.mono())].spacing(8).align_y(Alignment::Center),
            text("cinder-ctl and compositor keybinds talk to this socket. Run cinder-ctl --help for the actions.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(6),
    );
    let quit = row![space::horizontal(), button(skin, Kind::Danger, Some(Icon::Power), "Quit Cinder", Some(Message::Run(Action::Quit)), Size::Md)];
    column![startup, tray, socket, quit].spacing(skin.sp(2.0)).into()
}

fn action_label(a: Action) -> &'static str {
    match a {
        Action::SaveClip => "Save clip",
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
        Action::SaveClip => Icon::History,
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
    let bytes_per_s = p.estimated_bytes_per_second(4);
    let buffer_bytes = bytes_per_s * cap.replay_seconds as u64;
    let over_ram = buffer_bytes > cap.replay_ram_limit_mb as u64 * 1_000_000;

    // Live summary of what the current settings produce.
    let spec = |label: &str, value: String| -> El<'_> {
        column![overline(skin, label), text(value).size(skin.type_size(Type::Heading)).font(skin.weight(Weight::Semibold))].spacing(4).width(Length::Fill).into()
    };
    let summary = card(
        skin,
        column![
            row![
                spec("Output", format!("{}×{}", p.width, p.height)),
                spec("Frame rate", format!("{} fps", p.fps)),
                spec("Codec", p.codec.to_string()),
                spec("Per minute", format!("≈ {}", human_bytes(bytes_per_s * 60))),
                spec("Buffer in RAM", format!("≈ {}", human_bytes(buffer_bytes))),
            ]
            .spacing(skin.sp(2.0)),
            text(format!("Encoder: {}. Estimates assume busy game footage with four audio tracks.", if app.status.encoder.is_empty() { format!("{:?} (chosen when capture starts)", p.backend) } else { app.status.encoder.clone() }))
                .size(skin.type_size(Type::Caption))
                .style(skin.muted_text()),
        ]
        .spacing(skin.sp(1.5)),
    );

    let tiles: Vec<El<'_>> = Preset::ALL.iter().map(|&pr| {
        let selected = cap.preset == pr;
        let prof = pr.profile();
        let (name, glyph) = match pr {
            Preset::Balanced1080p60 => ("Balanced", Icon::Gauge),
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
        .on_press(edit(move |c| c.capture.preset = pr))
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
        (true, true) => "Bigger than your memory limit: the oldest part lives on disk until it is needed.",
        (true, false) => "Bigger than your memory limit, and spilling is off: the buffer will be shorter than this.",
        _ => "",
    };
    let ram_hint = if cap.replay_spill_to_disk { "The newest footage stays in RAM; older footage spills to disk." } else { "Footage past this is dropped." };
    let (screen_color, screen_text) = match app.status.capture {
        cinder_engine::CaptureState::Live => (skin.success, "Sharing your screen"),
        cinder_engine::CaptureState::Paused => (skin.muted, "Shared, paused while nothing is recording"),
        cinder_engine::CaptureState::Starting => (skin.accent, "Waiting for your desktop"),
        cinder_engine::CaptureState::Off => (skin.muted, "Not sharing"),
    };
    let screen = row![
        status_dot(skin, screen_color, 8.0),
        text(screen_text).size(skin.type_size(Type::Label)),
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
                setting(
                    skin,
                    "Screen",
                    "Your desktop asks once; changing settings never asks again. Use this to share a different screen or window.",
                    screen,
                ),
                setting(skin, "Replay buffer", "Always keep the last few minutes ready to save.", switch(skin, cap.replay_enabled, |v| edit(move |c| c.capture.replay_enabled = v))),
                setting(
                    skin,
                    "Buffer length",
                    replay_hint,
                    slide(skin, *Capture::REPLAY_RANGE.start() as f32..=*Capture::REPLAY_RANGE.end() as f32, cap.replay_seconds as f32, 5.0, fmt_duration(Duration::from_secs(cap.replay_seconds as u64)), |v| {
                        edit(move |c| c.capture.replay_seconds = ((v / 5.0).round() * 5.0) as u32)
                    }),
                ),
                setting(skin, "Memory limit for the buffer", ram_hint, slide(skin, 256.0..=8192.0, cap.replay_ram_limit_mb as f32, 256.0, format!("{:.1} GB", cap.replay_ram_limit_mb as f32 / 1000.0), |v| edit(move |c| c.capture.replay_ram_limit_mb = v as u32))),
                setting(
                    skin,
                    "Spill to disk",
                    "Keeps long buffers at high bitrates without using more RAM. Files live in your cache folder and are deleted when Cinder closes.",
                    switch(skin, cap.replay_spill_to_disk, |v| edit(move |c| c.capture.replay_spill_to_disk = v)),
                ),
                setting(skin, "Include the buffer in recordings", "Recordings start with the moments just before you pressed record.", switch(skin, cap.include_buffer_in_recordings, |v| edit(move |c| c.capture.include_buffer_in_recordings = v))),
            ],
        ),
    );

    let files = section(
        skin,
        "Files",
        rows(
            skin,
            vec![
                setting(skin, "Container", "MKV survives crashes and keeps named tracks. Convert to MP4 any time from the Library.", segmented(skin, &[(Container::Mkv, "MKV"), (Container::Mp4, "MP4")], cap.container, |v| edit(move |c| c.capture.container = v))),
                setting(skin, "Also save an MP4 copy", "A fast remux after each capture, no quality loss.", switch(skin, cap.auto_convert_mp4, |v| edit(move |c| c.capture.auto_convert_mp4 = v))),
                setting(skin, "Screenshot format", "", segmented(skin, &[(ImageFormat::Png, "PNG"), (ImageFormat::Webp, "WebP"), (ImageFormat::Jpg, "JPG")], cap.screenshot_format, |v| edit(move |c| c.capture.screenshot_format = v))),
                setting(skin, "Copy screenshots to the clipboard", "", switch(skin, cap.screenshot_to_clipboard, |v| edit(move |c| c.capture.screenshot_to_clipboard = v))),
            ],
        ),
    );

    column![summary, card_titled(skin, "Quality preset", None, presets), recording, files, drawer(app, Drawer::Encoder, "Encoder and fine-grained control", encoder_pro(app, &p))]
        .spacing(skin.sp(2.0))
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
        "Encoder",
        vec![
            setting(skin, "Encoder", "Auto uses VAAPI on AMD and Intel, NVENC on NVIDIA.", pick(skin, &EncoderBackend::ALL[..], Some(p.backend), |v| custom(move |p| p.backend = v))),
            setting(skin, "Codec", "", pick(skin, &Codec::ALL[..], Some(p.codec), |v| custom(move |p| p.codec = v))),
            setting(skin, "Encoder preset", "p1 to p7 (NVENC), ultrafast to veryslow (x264). Empty uses the default.", input(skin, "default", &p.encoder_preset, 160.0, |s| custom(move |p| p.encoder_preset = s.trim().to_owned()))),
        ],
    );
    let mut rc_rows = vec![setting(skin, "Rate control", "", pick(skin, &RateControl::ALL[..], Some(p.rate_control), |v| custom(move |p| p.rate_control = v)))];
    if p.rate_control.uses_bitrate() {
        rc_rows.push(setting(skin, "Target bitrate (kbps)", "", custom_num(skin, p.bitrate_kbps, |p, v| p.bitrate_kbps = v)));
        rc_rows.push(setting(skin, "Max bitrate (kbps)", "Peak allowed in VBR.", custom_num(skin, p.max_bitrate_kbps, |p, v| p.max_bitrate_kbps = v)));
    } else {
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
            setting(skin, "Colour space", "", segmented(skin, &[(ColorSpace::Bt709, "BT.709"), (ColorSpace::Bt2020, "BT.2020")], p.color_space, |v| custom(move |p| p.color_space = v))),
        ],
    );
    let extra = group(
        "Audio and advanced",
        vec![
            setting(skin, "Audio bitrate per track (kbps)", "", custom_num(skin, p.audio_bitrate_kbps, |p, v| p.audio_bitrate_kbps = v)),
            setting(skin, "Extra FFmpeg options", "key=value pairs, comma separated.", input(skin, "rc-lookahead=20, spatial_aq=1", &p.extra_options, 300.0, |s| custom(move |p| p.extra_options = s.clone()))),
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
    let rows_def: Vec<(&str, &str, &String, fn(&mut Config, String))> = vec![
        ("Save clip", "save-clip", &h.save_clip, |c, v| c.hotkeys.save_clip = v),
        ("Start / stop recording", "toggle-recording", &h.toggle_recording, |c, v| c.hotkeys.toggle_recording = v),
        ("Pause / resume recording", "toggle-pause", &h.pause_recording, |c, v| c.hotkeys.pause_recording = v),
        ("Screenshot", "screenshot", &h.screenshot, |c, v| c.hotkeys.screenshot = v),
        ("Screenshot a region", "screenshot-region", &h.screenshot_region, |c, v| c.hotkeys.screenshot_region = v),
        ("Mute / unmute mic", "toggle-mic", &h.toggle_mic, |c, v| c.hotkeys.toggle_mic = v),
    ];
    let list = rows(
        skin,
        rows_def
            .iter()
            .map(|(label, action, value, set)| {
                let set = *set;
                let valid = value.trim().is_empty() || Combo::parse(value).is_some();
                // What the desktop actually bound, when it says.
                let bound = cinder_core::ipc::Action::parse(action).and_then(|a| st.bound.iter().find(|(b, _)| *b == a)).map(|(_, t)| t.clone()).filter(|t| !t.is_empty());
                let hint: &str = if !valid { "Not a key combination Cinder understands, e.g. Alt+F10 or Ctrl+Shift+S." } else { "" };
                let mut right = Row::new().spacing(12).align_y(Alignment::Center);
                if let Some(b) = bound {
                    right = right.push(text(format!("Desktop: {b}")).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
                }
                right = right.push(keycaps(skin, value)).push(input(skin, "unbound", value, 150.0, move |s| edit(move |c| set(c, s.clone()))));
                setting(skin, label, hint, right)
            })
            .collect(),
    );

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
        row![icon(Icon::CircleCheck, 16.0, skin.success), text("Shortcuts work everywhere, including over fullscreen games.").size(skin.type_size(Type::Label))].spacing(8).align_y(Alignment::Center).into()
    } else {
        row![icon(Icon::CircleAlert, 16.0, skin.warning), text("Shortcuts only work while Cinder's window is focused. See below for how to make them global.").size(skin.type_size(Type::Label))]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    };
    let mut status = column![
        summary,
        setting(skin, "How shortcuts are caught", "Automatic picks the best method this desktop offers.", pick(skin, &HotkeyBackend::ALL[..], Some(h.backend), |v| edit(move |c| c.hotkeys.backend = v))),
        divider(skin),
        state_row(skin, "Desktop shortcuts portal", "The standard way on Wayland desktops (KDE, GNOME, Hyprland and others).", &st.portal),
        state_row(skin, "X11 key grabs", "Used on X11 sessions.", &st.x11),
        state_row(skin, "Keyboard devices", "Reads the keyboard directly, so it works on any desktop and over fullscreen games.", &st.evdev),
    ]
    .spacing(skin.sp(1.5));
    for bad in &st.invalid {
        status = status.push(row![icon(Icon::CircleAlert, 14.0, skin.warning), text(format!("\"{bad}\" isn't a key combination; that shortcut is off.")).size(skin.type_size(Type::Caption))].spacing(8).align_y(Alignment::Center));
    }
    if let Some(n) = &st.note {
        status = status.push(text(n.clone()).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    if app.hotkeys_can_configure() {
        status = status.push(row![space::horizontal(), button(skin, Kind::Secondary, Some(Icon::Keyboard), "Change them in desktop settings", Some(Message::ConfigureShortcuts), Size::Sm)]);
    }

    let mut snippet = String::from("# Any desktop or compositor: bind a key to run, e.g.\n");
    for (_, action, value, _) in &rows_def {
        snippet.push_str(&format!("#   {value:<16} cinder-ctl {action}\n"));
    }
    snippet.push_str("\n# Hyprland example (~/.config/hypr/hyprland.conf)\n");
    for (_, action, value, _) in &rows_def {
        let (mods, key) = hypr_bind(value);
        snippet.push_str(&format!("bind = {mods}, {key}, exec, cinder-ctl {action}\n"));
    }
    let pro = column![
        text("Every action is also a command, so any desktop's own keyboard settings (GNOME, KDE, Sway, i3, Hyprland…) can run it.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        container(text(snippet).font(skin.mono()).size(skin.type_size(Type::Caption))).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()),
    ]
    .spacing(skin.sp(1.0));

    column![
        card_titled(
            skin,
            "Global shortcuts",
            None,
            column![list, text("They do exactly what the buttons in Cinder do, and also work while Cinder's window is focused.").size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(skin.sp(2.0)),
        ),
        section(skin, "Status", status),
        drawer(app, Drawer::Hotkeys, "Desktop keybinds", pro),
    ]
    .spacing(skin.sp(2.0))
    .into()
}

/// "Alt+Shift+F12" drawn as key caps.
fn keycaps<'a>(skin: Skin, combo: &str) -> El<'a> {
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
                text_color: Some(skin.text),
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

    let overview = card_titled(skin, "Space used", Some(text(human_bytes(totals.total_bytes())).size(skin.type_size(Type::Heading)).font(skin.weight(Weight::Semibold)).into()), storage_breakdown(skin, &totals, app.status.buffer_bytes));

    let folders = section(
        skin,
        "Folders",
        rows(
            skin,
            vec![
                setting(skin, "Clips", "", path_input(skin, &s.clips_dir, |c, v| c.storage.clips_dir = v)),
                setting(skin, "Sessions and recordings", "", path_input(skin, &s.sessions_dir, |c, v| c.storage.sessions_dir = v)),
                setting(skin, "Screenshots", "", path_input(skin, &s.screenshots_dir, |c, v| c.storage.screenshots_dir = v)),
            ],
        ),
    );
    let tokens = Row::with_children(["{game}", "{date}", "{time}", "{mode}", "{res}", "{fps}", "{n}"].into_iter().map(|t| {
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
    let names = card_titled(
        skin,
        "File names",
        None,
        column![
            input(skin, "{game} {date} {time}", &s.filename_template, 520.0, |v| edit(move |c| c.storage.filename_template = v.clone())),
            tokens,
            container(row![icon(Icon::Film, 14.0, skin.muted), text(format!("{preview}.{ext}")).font(skin.mono()).size(skin.type_size(Type::Label))].spacing(8).align_y(Alignment::Center))
                .padding([8, 12])
                .width(Length::Fill)
                .style(skin.well()),
        ]
        .spacing(skin.sp(1.25)),
    );

    let rules = rows(
        skin,
        vec![
            text("Starred items are never removed automatically.").size(skin.type_size(Type::Caption)).style(skin.muted_text()).into(),
            setting(skin, "Limit total storage", "Removes the oldest unstarred sessions first, then clips, then screenshots.", switch(skin, r.max_total_gb.is_some(), |v| edit(move |c| c.storage.cleanup.max_total_gb = v.then_some(200.0)))),
            setting(skin, "Storage limit", "", slide(skin, 10.0..=2000.0, r.max_total_gb.unwrap_or(200.0) as f32, 10.0, format!("{:.0} GB", r.max_total_gb.unwrap_or(200.0)), |v| edit(move |c| if c.storage.cleanup.max_total_gb.is_some() {
                c.storage.cleanup.max_total_gb = Some(((v / 10.0).round() * 10.0) as f64)
            }))),
            setting(skin, "Remove sessions older than", "Days. Off when empty.", row![switch(skin, r.delete_sessions_older_than_days.is_some(), |v| edit(move |c| c.storage.cleanup.delete_sessions_older_than_days = v.then_some(30))), num(skin, r.delete_sessions_older_than_days.unwrap_or(30), |c, v: u32| if c.storage.cleanup.delete_sessions_older_than_days.is_some() {
                c.storage.cleanup.delete_sessions_older_than_days = Some(v.max(1))
            })].spacing(12).align_y(Alignment::Center)),
            setting(skin, "Remove clips older than", "Days.", row![switch(skin, r.delete_clips_older_than_days.is_some(), |v| edit(move |c| c.storage.cleanup.delete_clips_older_than_days = v.then_some(90))), num(skin, r.delete_clips_older_than_days.unwrap_or(90), |c, v: u32| if c.storage.cleanup.delete_clips_older_than_days.is_some() {
                c.storage.cleanup.delete_clips_older_than_days = Some(v.max(1))
            })].spacing(12).align_y(Alignment::Center)),
            setting(skin, "Clear buffer cache files on exit", "", switch(skin, r.clear_temp_on_exit, |v| edit(move |c| c.storage.cleanup.clear_temp_on_exit = v))),
            setting(skin, "Move to trash instead of deleting", "Restore files from your desktop's trash.", switch(skin, r.use_trash, |v| edit(move |c| c.storage.cleanup.use_trash = v))),
        ],
    );

    column![overview, folders, names, drawer(app, Drawer::StorageRules, "Automatic cleanup", rules)].spacing(skin.sp(2.0)).into()
}

/// Stacked bar and legend: clips, sessions, screenshots, buffer.
fn storage_breakdown<'a>(skin: Skin, t: &Totals, buffer: u64) -> El<'a> {
    let parts = [
        ("Clips", t.clips.0, t.clips.1, skin.accent),
        ("Sessions", t.sessions.0, t.sessions.1, skin.accent_alt),
        ("Screenshots", t.screenshots.0, t.screenshots.1, skin.success),
        ("Buffer (RAM)", buffer, 0, skin.warning),
    ];
    let total: u64 = parts.iter().map(|p| p.1).sum::<u64>().max(1);
    let bar = Row::with_children(parts.iter().filter(|p| p.1 > 0).map(|p| {
        let portion = ((p.1 as f64 / total as f64) * 1000.0).max(8.0) as u16;
        container(space::horizontal()).width(Length::FillPortion(portion)).height(10).style(skin.fill(p.3, 3.0)).into()
    }))
    .spacing(3)
    .width(Length::Fill);
    let legend = Row::with_children(parts.iter().map(|p| {
        column![
            row![status_dot(skin, p.3, 8.0), text(p.0).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(6).align_y(Alignment::Center),
            text(if p.2 > 0 { format!("{} · {}", human_bytes(p.1), p.2) } else { human_bytes(p.1) }).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
        ]
        .spacing(4)
        .width(Length::FillPortion(1))
        .into()
    }))
    .spacing(skin.sp(2.0));
    let bar: El<'a> = if t.total_bytes() + buffer == 0 { container(space::horizontal()).width(Length::Fill).height(10).style(skin.fill(skin.wash(0.08), 3.0)).into() } else { bar.into() };
    column![bar, legend].spacing(skin.sp(1.75)).into()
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

    let detection = section(
        skin,
        "Detection",
        rows(
            skin,
            vec![
                setting(skin, "Detect games automatically", "Names files and tags clips by game.", switch(skin, g.detection_enabled, |v| edit(move |c| c.games.detection_enabled = v))),
                setting(
                    skin,
                    "Find games automatically",
                    "Steam (native and Proton), Wine, Lutris, Heroic and Bottles games, plus anything installed as a game, including Flatpak and Snap ones like Sober.",
                    switch(skin, g.detect_launchers, |v| edit(move |c| c.games.detect_launchers = v)),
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
            row![
                input(skin, "Name", &r.name, 180.0, move |s| edit(move |c| if let Some(r) = c.games.rules.get_mut(i) {
                    r.name = s.clone()
                })),
                input(skin, "program, Flatpak id or window class", &r.matcher, 220.0, move |s| edit(move |c| if let Some(r) = c.games.rules.get_mut(i) {
                    r.matcher = s.clone()
                })),
                space::horizontal(),
                segmented(skin, &actions, r.action, move |a| edit(move |c| if let Some(r) = c.games.rules.get_mut(i) {
                    r.action = a
                })),
                super::icon_button(skin, Icon::Trash2, Some(edit(move |c| {
                    if i < c.games.rules.len() {
                        c.games.rules.remove(i);
                    }
                }))),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        })
        .collect();
    let add = button(skin, Kind::Ghost, Some(Icon::Plus), "Add by name", Some(edit(|c| c.games.rules.push(GameRule { name: "New game".into(), matcher: String::new(), action: GameAction::AutoRecord }))), Size::Sm);
    let rules_body: El<'_> = if rule_rows.is_empty() {
        text("No rules yet. Rules decide per game whether to record whole sessions, keep only the buffer, or ignore it.").size(skin.type_size(Type::Caption)).style(skin.muted_text()).into()
    } else {
        rows(skin, rule_rows)
    };
    let rules = card_titled(skin, "Your games and rules", Some(add), rules_body);
    let add_game = card_titled(
        skin,
        "Add a game",
        None,
        column![
            text("For games Cinder doesn't spot on its own. Pick one that's running, choose its program file, or type a name above.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            row![
                button(skin, Kind::Primary, Some(Icon::AppWindow), "Choose a running app…", Some(Message::OpenAppPicker), Size::Md),
                button(skin, Kind::Secondary, Some(Icon::FolderOpen), "Browse for a program…", Some(Message::PickGameExecutable), Size::Md),
            ]
            .spacing(8),
        ]
        .spacing(skin.sp(1.25)),
    );
    column![now, detection, add_game, rules].spacing(skin.sp(2.0)).into()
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
    let cards = Row::with_children(all_themes.into_iter().map(|t| theme_card(skin, t, a))).spacing(skin.sp(1.5)).wrap();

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
    .align_y(Alignment::Center);

    let mut theme_notes = row![
        text(format!("Themes are TOML files in {}.", Config::themes_dir().display())).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill),
        button(skin, Kind::Ghost, Some(Icon::FolderOpen), "Open folder", Some(Message::OpenPath(Config::themes_dir())), Size::Sm),
        button(skin, Kind::Ghost, Some(Icon::RefreshCw), "Reload", Some(Message::ReloadThemes), Size::Sm),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    for e in &app.theme_errors {
        theme_notes = theme_notes.push(text(e).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
    }

    let tweaks = section(
        skin,
        "Fine-tuning",
        rows(
            skin,
            vec![
                setting(skin, "Accent colour", "", swatches),
                setting(skin, "Corner radius", "", slide(skin, 0.0..=20.0, a.radius, 1.0, format!("{:.0} px", a.radius), |v| edit(move |c| c.appearance.radius = v))),
                setting(skin, "Density", "", segmented(skin, &[(Density::Compact, "Compact"), (Density::Normal, "Normal"), (Density::Comfy, "Comfy")], a.density, |d| edit(move |c| c.appearance.density = d))),
                setting(skin, "Text size", "", slide(skin, 12.0..=18.0, a.font_size, 0.5, format!("{:.1} px", a.font_size), |v| edit(move |c| c.appearance.font_size = v))),
                setting(skin, "Border strength", "", slide(skin, 0.0..=2.0, a.border_strength, 0.1, format!("{:.0}%", a.border_strength * 100.0), |v| edit(move |c| c.appearance.border_strength = v))),
                setting(skin, "Sidebar position", "", segmented(skin, &[(false, "Left"), (true, "Right")], a.sidebar_right, |v| edit(move |c| c.appearance.sidebar_right = v))),
                setting(skin, "Animation speed", "", slide(skin, 0.25..=2.0, a.animation_speed, 0.05, format!("{:.2}×", 1.0 / a.animation_speed), |v| edit(move |c| c.appearance.animation_speed = v))),
                setting(skin, "Reduce motion", "Turns animations off.", switch(skin, a.reduce_motion, |v| edit(move |c| c.appearance.reduce_motion = v))),
                setting(skin, "Notification position", "", pick(skin, &Corner::ALL[..], Some(a.toast_corner), |v| edit(move |c| c.appearance.toast_corner = v))),
            ],
        ),
    );

    column![card_titled(skin, "Theme", None, column![cards, theme_notes].spacing(skin.sp(2.0))), tweaks].spacing(skin.sp(2.0)).into()
}

/// A miniature of the app in the theme's colours.
fn theme_card<'a>(skin: Skin, t: ThemeDef, a: &cinder_core::theme::Appearance) -> El<'a> {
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

/// The "choose a running app" dialog for Settings > Games.
pub fn app_picker_layer(app: &Cinder) -> Option<El<'_>> {
    let picker = app.app_picker.as_ref()?;
    let skin = app.skin;
    let q = picker.search.to_ascii_lowercase();
    let body: El<'_> = match &picker.apps {
        None => container(text("Looking at what's running…").size(skin.type_size(Type::Body)).style(skin.muted_text())).padding(skin.sp(3.0)).center_x(Length::Fill).into(),
        Some(apps) => {
            let shown: Vec<_> = apps.iter().filter(|a| q.is_empty() || a.name.to_ascii_lowercase().contains(&q) || a.detail.to_ascii_lowercase().contains(&q)).collect();
            if shown.is_empty() {
                container(text("Nothing matches. Start the game first, or use Browse for a program.").size(skin.type_size(Type::Body)).style(skin.muted_text())).padding(skin.sp(3.0)).center_x(Length::Fill).into()
            } else {
                let rows = Column::with_children(shown.into_iter().map(|a| {
                    let mut name = Row::new().spacing(8).align_y(Alignment::Center).push(text(a.name.clone()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)));
                    if a.likely_game {
                        name = name.push(badge(skin, "GAME", skin.accent));
                    }
                    let added = app.config.games.rules.iter().any(|r| r.matcher.eq_ignore_ascii_case(&a.matcher));
                    let (n, m) = (a.name.clone(), a.matcher.clone());
                    row![
                        icon(if a.windowed { Icon::AppWindow } else { Icon::Gamepad2 }, 16.0, skin.muted),
                        column![name, text(a.detail.clone()).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2).width(Length::Fill),
                        if added {
                            badge(skin, "ADDED", skin.success)
                        } else {
                            button(skin, Kind::Secondary, Some(Icon::Plus), "Add", Some(Message::AddGameRule(n, m)), Size::Sm)
                        },
                    ]
                    .spacing(12)
                    .padding([8, 6])
                    .align_y(Alignment::Center)
                    .into()
                }))
                .spacing(2);
                scrollable(rows.padding(iced::Padding { right: 12.0, ..Default::default() })).style(skin.scroll()).height(Length::Fill).into()
            }
        }
    };
    let dialog = container(
        column![
            row![
                text("Choose a running app").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill),
                super::icon_button(skin, Icon::X, Some(Message::CloseAppPicker)),
            ]
            .align_y(Alignment::Center),
            text_input("Search", &picker.search).on_input(Message::AppPickerSearch).padding([8, 12]).size(skin.type_size(Type::Label)).style(skin.input()),
            body,
        ]
        .spacing(skin.sp(1.5)),
    )
    .padding(skin.sp(2.5))
    .width(560)
    .height((app.window_height * 0.7).clamp(320.0, 640.0))
    .style(skin.popover());
    let backdrop = iced::widget::mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(skin.fill(Color { a: 0.45, ..Color::BLACK }, 0.0)))
        .on_press(Message::CloseAppPicker);
    Some(iced::widget::stack![backdrop, container(iced::widget::opaque(dialog)).center(Length::Fill)].into())
}

#[cfg(test)]
mod tests {
    use super::hypr_bind;

    #[test]
    fn converts_shortcuts_for_hyprland() {
        assert_eq!(hypr_bind("Alt+Shift+F12"), ("ALT SHIFT".into(), "F12".into()));
        assert_eq!(hypr_bind("F9"), ("".into(), "F9".into()));
    }
}
