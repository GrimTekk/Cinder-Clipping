use super::{app_look, button, hue, icon, icon_button, icon_tile, page_header, panel, setting, small_button, subtitle, switch, El, Kind, Size};
use crate::app::{edit, Cinder, Message, PickerTarget};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use cinder_core::config::Audio;
use iced::font::Weight;
use iced::widget::{column, container, row, scrollable, slider, space, text, text_input, Column};
use iced::{Alignment, Length};

/// One entry of the microphone picker.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MicChoice {
    /// `node.name`; `None` follows the system default.
    pub(super) name: Option<String>,
    pub(super) label: String,
}

impl std::fmt::Display for MicChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// The picker's entries: the system default first, then every input, and
/// the configured one even when it is unplugged right now.
pub(super) fn mic_choices(app: &Cinder) -> (Vec<MicChoice>, MicChoice) {
    let a = &app.config.audio;
    let devices = match &app.inputs {
        Some(Ok(list)) => list.clone(),
        _ => Vec::new(),
    };
    let default_label = match devices.iter().find(|d| d.is_default) {
        Some(d) => format!("System default ({})", d.description),
        None => "System default".to_string(),
    };
    let mut choices = vec![MicChoice { name: None, label: default_label }];
    choices.extend(devices.iter().map(|d| MicChoice { name: Some(d.name.clone()), label: d.description.clone() }));
    let selected = match &a.mic_device {
        None => choices[0].clone(),
        Some(name) => match choices.iter().find(|c| c.name.as_ref() == Some(name)) {
            Some(c) => c.clone(),
            None => {
                let missing = MicChoice { name: Some(name.clone()), label: format!("{name} (not connected)") };
                choices.push(missing.clone());
                missing
            }
        },
    };
    (choices, selected)
}

/// "Desktop 100% · Mic 25%" for the balance slider.
fn balance_label(a: &Audio) -> String {
    let (d, m) = a.balance_gains();
    format!("Desktop {:.0}% · Mic {:.0}%", d * 100.0, m * 100.0)
}

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;

    let _mic_live = a.mic_enabled && !app.status.mic_muted;
    let gate_on = a.mic_noise_gate_db.is_some();
    let gate_db = a.mic_noise_gate_db.unwrap_or(-45.0);
    // The live input with the gate threshold on it: anything in the shaded
    // part is silenced, so the slider can be set by eye while talking.
    let sensitivity = column![
        // The raw input (after gain), so the threshold can be set while
        // talking, even when muted or below the gate.
        super::meter::meter(skin, "Mic input", &app.mic_meter, a.mic_enabled, a.mic_noise_gate_db),
        row![
            text("Noise gate").size(skin.type_size(Type::Label)).font(skin.weight(iced::font::Weight::Medium)).width(96),
            slider(-70.0..=-10.0, gate_db, |v| edit(move |c| c.audio.mic_noise_gate_db = Some(v.round())))
                .step(1.0_f32)
                .width(Length::Fill)
                .style(skin.slider()),
            text(if gate_on { format!("{gate_db:.0} dB") } else { "off".into() }).size(skin.type_size(Type::Label)).font(skin.mono()).width(super::READOUT_W).align_x(Alignment::End),
            switch(skin, gate_on, move |v| edit(move |c| c.audio.mic_noise_gate_db = v.then_some(gate_db))),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        text(if !a.mic_enabled {
            "Turn the microphone on to see its level."
        } else if gate_on {
            "This bar is your microphone as it comes in. Sound in the shaded part is silenced; raise the gate until keyboard and fan noise stay inside it while your voice goes past it."
        } else {
            "Turn the gate on to silence the mic between words."
        })
        .size(skin.type_size(Type::Caption))
        .style(skin.muted_text()),
    ]
    .spacing(skin.sp(1.25));

    // Inputs that are another app's processed output (Easy Effects,
    // NoiseTorch and the like) arrive after that app's own processing delay.
    let processed = a.mic_device.as_deref().is_some_and(|d| {
        let d = d.to_ascii_lowercase();
        ["easyeffects", "noisetorch", "noise_suppress", "rnnoise", "filter-chain", "effect_output"].iter().any(|k| d.contains(k))
    });
    let sensitivity = if processed && a.mic_enabled {
        sensitivity.push(
            container(
                row![
                    icon(Icon::CircleAlert, 15.0, skin.warning),
                    text("This input comes from an effects app (like Easy Effects), so it reaches Cinder only after that app's processing delay, and the bar lags your voice. Pick your microphone itself under Input for no delay; Cinder's own noise suppression can stand in for the effects.")
                        .size(skin.type_size(Type::Caption)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .style(skin.well()),
        )
    } else {
        sensitivity
    };
    let (choices, selected) = mic_choices(app);
    let device_hint = match &app.inputs {
        None => "Looking for inputs…",
        Some(Err(_)) => "Could not list the inputs, so the system default is used. Try Refresh.",
        Some(Ok(_)) => "Only this input is recorded, and only on the Mic track. If it is unplugged, the system default stands in.",
    };
    let device = row![
        super::dropdown::pick(skin, &choices, Some(selected), |c: MicChoice| edit(move |cfg| cfg.audio.mic_device = c.name.clone())),
        small_button(skin, "Refresh", Message::RefreshInputs),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mic = column![
        setting(skin, "Input device", device_hint, device),
        setting(skin, "Mono", "Puts the mic in both ears. For mics that only fill the left or right channel.", switch(skin, a.mic_mono, |v| edit(move |c| c.audio.mic_mono = v))),
        setting(
            skin,
            "Noise suppression",
            "Removes fans, keyboard and background hum. Built in (RNNoise), nothing to install.",
            switch(skin, a.mic_noise_suppression, |v| edit(move |c| c.audio.mic_noise_suppression = v)),
        ),
        setting(
            skin,
            "Gain",
            "",
            super::settings::slide(skin, -20.0..=20.0, a.mic_gain_db, 0.5, format!("{:+.1} dB", a.mic_gain_db), |v| edit(move |c| c.audio.mic_gain_db = (v * 2.0).round() / 2.0)),
        ),
        container(sensitivity).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()),
    ]
    .spacing(skin.sp(1.5));

    let balance = super::value_slider(
        skin,
        -1.0..=1.0,
        a.mix_balance,
        0.05,
        Some(("Desktop", "Mic")),
        balance_label(a),
        |v| edit(move |c| c.audio.mix_balance = (v * 20.0).round() / 20.0),
        (a.mix_balance.abs() > 0.001).then(|| ("Centre", edit(|c| c.audio.mix_balance = 0.0))),
    );

    let offset_ms = a.sync_offset_ms.clamp(-Audio::SYNC_RANGE_MS, Audio::SYNC_RANGE_MS);
    let range = Audio::SYNC_RANGE_MS as f32;
    let typed = text_input("0", &offset_ms.to_string())
        .on_input(|s| {
            let t = s.trim();
            if t.is_empty() || t == "-" || t == "+" {
                return edit(|c| c.audio.sync_offset_ms = 0);
            }
            match t.trim_start_matches('+').parse::<i32>() {
                Ok(v) => edit(move |c| c.audio.sync_offset_ms = v.clamp(-Audio::SYNC_RANGE_MS, Audio::SYNC_RANGE_MS)),
                Err(_) => Message::Noop,
            }
        })
        .width(76)
        .padding([7, 10])
        .size(skin.type_size(Type::Label))
        .style(skin.input());
    let sync = row![
        container(super::value_slider(
            skin,
            -range..=range,
            offset_ms as f32,
            5.0,
            Some(("Earlier", "Later")),
            if offset_ms == 0 { "In sync".into() } else { format!("{offset_ms:+} ms") },
            |v| edit(move |c| c.audio.sync_offset_ms = ((v / 5.0).round() * 5.0) as i32),
            None,
        ))
        .width(Length::Fill),
        typed,
        text("ms").size(skin.type_size(Type::Label)).style(skin.muted_text()),
        container(small_button(skin, "Reset", edit(|c| c.audio.sync_offset_ms = 0))).width(72).align_x(Alignment::End),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let mix = column![
        super::setting_block(skin, "Desktop and mic balance", "How loud your desktop sound (Game and the app tracks) and your mic are in the Master track. The separate tracks keep their full level.", balance),
        super::setting_block(
            skin,
            "Audio sync offset",
            "Moves every audio track against the video in saved files. Positive plays the sound later, negative earlier. Applies to new clips and recordings.",
            sync
        ),
    ]
    .spacing(skin.sp(1.5));

    let titles = &app.status.audio_tracks;
    let live = match titles.len() {
        0 => "Not capturing right now".to_string(),
        1 => "Recording 1 track".to_string(),
        n => format!("Recording {n} tracks"),
    };
    let mut page = column![page_header(skin, "Audio", subtitle(skin, live), vec![])].spacing(skin.sp(2.0));
    if app.status.audio_pending {
        page = page.push(
            container(
                row![
                    icon(Icon::Clock, 16.0, skin.warning),
                    text("Your changes start with the next recording. This one keeps its tracks, so nothing moves halfway through.").size(skin.type_size(Type::Label)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 14])
            .width(Length::Fill)
            .style(skin.well()),
        );
    }
    page = page.push(tracks(app));
    if let Some(off) = not_recorded(app) {
        page = page.push(off);
    }
    page = page
        .push(panel(skin, Icon::Mic, hue::BLUE, "Microphone", "Your voice, on its own track.", None, mic))
        .push(panel(skin, Icon::SlidersHorizontal, hue::PURPLE, "Mix and sync", "How the Master track is balanced, and timing.", None, mix));
    scrollable(page.padding(iced::Padding { right: 14.0, ..Default::default() })).style(skin.scroll()).into()
}

/// The meter of the track with this title, while it is being written.
fn level<'a>(app: &'a Cinder, title: &str) -> Option<&'a crate::app::Meter> {
    app.status.audio_tracks.iter().position(|t| t == title).and_then(|i| app.meters.get(i))
}

/// One track: a coloured icon, its name and what it holds, its live level
/// and its control.
fn track_row<'a>(app: &'a Cinder, look: (Icon, iced::Color), name: String, about: String, on: bool, control: El<'a>) -> El<'a> {
    let skin = app.skin;
    let idle = crate::app::Meter::default();
    let m = level(app, &name).copied().unwrap_or(idle);
    row![
        icon_tile(skin, look.0, look.1, 32.0),
        column![
            text(name).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None),
            text(about).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(text::Wrapping::None),
        ]
        .spacing(2)
        .width(Length::FillPortion(5))
        .clip(true),
        container(super::meter::compact(skin, &m, on)).width(Length::FillPortion(4)),
        container(control).width(96).align_x(Alignment::End),
    ]
    .spacing(14)
    .align_y(Alignment::Center)
    .into()
}

/// Every track in the file, top to bottom, with the games on Game.
fn tracks(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let mut col = Column::new().spacing(skin.sp(1.5));

    col = col.push(track_row(
        app,
        (Icon::Layers, hue::PURPLE),
        "Master".into(),
        "Everything below, mixed, for players that only play one track".into(),
        a.master_enabled,
        switch(skin, a.master_enabled, |v| edit(move |c| c.audio.master_enabled = v)),
    ));

    // Games making sound, each with its own mute (a game that is muted is
    // still listed, so it can be brought back).
    let mut games: Vec<(String, bool)> = Vec::new();
    for p in &app.playing {
        if let Some(g) = &p.game
            && !games.iter().any(|(n, _)| n == g)
        {
            games.push((g.clone(), a.muted_games.iter().any(|m| m.eq_ignore_ascii_case(g))));
        }
    }
    let about = match games.len() {
        0 => "Detected and added games. None is making sound right now.".to_string(),
        1 => "Sound from your game".to_string(),
        n => format!("Sound from {n} games"),
    };
    col = col.push(super::divider(skin)).push(track_row(app, (Icon::Gamepad2, hue::GREEN), "Game".into(), about, true, space::horizontal().width(0).into()));
    for (g, muted) in games {
        let name = g.clone();
        col = col.push(
            row![
                space::horizontal().width(46),
                icon(if muted { Icon::VolumeX } else { Icon::Volume2 }, 15.0, if muted { skin.muted } else { hue::GREEN }),
                text(g).size(skin.type_size(Type::Label)).width(Length::Fill).style(Skin::colored(if muted { skin.muted } else { skin.text })),
                small_button(skin, if muted { "Unmute" } else { "Mute" }, Message::MuteGame(name, !muted)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }

    let mic_live = a.mic_enabled && !app.status.mic_muted;
    let (_, mic_choice) = mic_choices(app);
    col = col.push(super::divider(skin)).push(track_row(
        app,
        (Icon::Mic, hue::BLUE),
        "Mic".into(),
        if a.mic_enabled { mic_choice.label.clone() } else { "Off".into() },
        mic_live,
        switch(skin, a.mic_enabled, |v| edit(move |c| c.audio.mic_enabled = v)),
    ));

    for entry in a.app_track_list() {
        let original = cinder_engine::games::app_display_name(&entry);
        let renamed = a.track_name(&entry).map(str::to_string);
        let name = renamed.clone().unwrap_or_else(|| original.clone());
        // Renaming: the name becomes a box; Enter keeps it, Esc gives up.
        if let Some((_, draft)) = app.renaming_track.as_ref().filter(|(e, _)| *e == entry) {
            col = col.push(super::divider(skin)).push(
                row![
                    icon_tile(skin, app_look(&original).0, app_look(&original).1, 32.0),
                    column![
                        iced::widget::text_input(&original, draft)
                            .id(iced::widget::Id::new("track-rename"))
                            .on_input(Message::TrackRenameInput)
                            .on_submit(Message::TrackRenameDone)
                            .padding([6, 10])
                            .size(skin.type_size(Type::Body))
                            .style(skin.input()),
                        text(format!("Shown and written as this name. Cinder still records {original} by what it really is; leave it blank to go back.")).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                    ]
                    .spacing(4)
                    .width(Length::Fill),
                    button(skin, Kind::Ghost, None, "Cancel", Some(Message::TrackRenameCancel), Size::Sm),
                    button(skin, Kind::Primary, Some(Icon::Check), "Rename", Some(Message::TrackRenameDone), Size::Sm),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            );
            continue;
        }
        let about = match &renamed {
            Some(_) => format!("Its own track · {original}"),
            None => "Its own track".into(),
        };
        col = col.push(super::divider(skin)).push(track_row(
            app,
            app_look(&original),
            name,
            about,
            true,
            row![
                icon_button(skin, Icon::Pencil, Some(Message::TrackRenameStart(entry.clone()))),
                icon_button(skin, Icon::X, Some(Message::Unlist(PickerTarget::AppTrack, entry.clone()))),
            ]
            .spacing(2)
            .into(),
        ));
    }

    let add = button(skin, Kind::Secondary, Some(Icon::Plus), "Add an app", Some(Message::OpenAppPicker(PickerTarget::AppTrack)), Size::Sm);
    col = col.push(super::divider(skin)).push(
        row![add, text("Chat, music or anything else: each app gets a track of its own, so it can be turned down or cut later.").size(skin.type_size(Type::Caption)).style(skin.muted_text())]
            .spacing(12)
            .align_y(Alignment::Center),
    );
    panel(skin, Icon::AudioLines, hue::GREEN, "Tracks", "What is recorded, each on its own track.", None, col)
}

/// Apps making sound that no track records, with a one-click home for each.
fn not_recorded(app: &Cinder) -> Option<El<'_>> {
    let skin = app.skin;
    let mut seen: Vec<&str> = Vec::new();
    let off: Vec<&cinder_engine::PlayingApp> = app
        .playing
        .iter()
        .filter(|p| p.track.is_none() && p.game.is_none() && !p.blocked)
        .filter(|p| {
            let new = !seen.contains(&p.matcher.as_str());
            seen.push(&p.matcher);
            new
        })
        .collect();
    if off.is_empty() {
        return None;
    }
    let mut col = Column::new().spacing(skin.sp(1.25));
    for (i, p) in off.into_iter().enumerate() {
        if i > 0 {
            col = col.push(super::divider(skin));
        }
        let look = app_look(&p.name);
        col = col.push(
            row![
                icon_tile(skin, look.0, look.1, 28.0),
                text(p.name.clone()).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)).width(Length::Fill).wrapping(text::Wrapping::None),
                button(skin, Kind::Ghost, Some(Icon::Gamepad2), "It's a game", Some(Message::AddGameRule(p.name.clone(), p.matcher.clone())), Size::Sm),
                button(skin, Kind::Secondary, Some(Icon::Plus), "Give it a track", Some(Message::PickedApp(PickerTarget::AppTrack, p.name.clone(), p.matcher.clone())), Size::Sm),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    Some(panel(skin, Icon::EyeOff, hue::ORANGE, "Playing, not recorded", "These apps are making sound but aren't a game or on a track.", None, col))
}

#[allow(dead_code)]
fn _assert_message_is_send(m: Message) -> impl Send {
    m
}
