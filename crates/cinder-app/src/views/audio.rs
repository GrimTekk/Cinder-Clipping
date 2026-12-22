use super::settings::{changed, subsection};
use super::{advanced, app_look, button, hue, icon, icon_button, icon_tile, overline, page_header, panel, setting, small_button, subtitle, switch, El, Kind, Size};
use crate::app::{edit, Cinder, Drawer, Message, PickerTarget};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use cinder_core::config::Audio;
use iced::font::Weight;
use iced::widget::{column, container, row, slider, space, text, text_input, Column};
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
    let titles = &app.status.audio_tracks;
    let live = match titles.len() {
        0 => "Not capturing".to_string(),
        1 => "Recording 1 track".to_string(),
        n => format!("Recording {n} tracks"),
    };
    let mut page = column![page_header(skin, "Audio", subtitle(skin, live), vec![])].spacing(skin.sp(2.0));
    let mut pending = Column::new();
    if app.status.audio_pending {
        pending = pending.push(
            container(
                row![
                    icon(Icon::Clock, 16.0, skin.warning),
                    text("Changes apply from the next recording.").size(skin.type_size(Type::Label)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 14])
            .width(Length::Fill)
            .style(skin.well()),
        );
    }
    // (It brings the gap under it, so none is left without it.)
    let gap = if app.status.audio_pending { skin.sp(2.0) } else { 0.0 };
    let pending = crate::transitions::settle(skin, "pending", container(pending).padding(iced::Padding { bottom: gap, ..Default::default() }).width(Length::Fill));
    use super::Side::{Left, Right};
    page = page.push(column![pending, super::cards(skin, super::page_width(app), vec![(Left, tracks(app)), (Right, microphone(app)), (Right, fine_tuning(app))])]);
    // (Room at the edges for what a search lights up.)
    skin.page(container(page.padding(iced::Padding { bottom: 12.0, left: 3.0, ..Default::default() }))).id(crate::find::PAGE).height(Length::Fill).into()
}

/// The everyday microphone settings.
fn microphone(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let (choices, selected) = mic_choices(app);
    let device_hint = match &app.inputs {
        None => "Looking for inputs…",
        Some(Err(_)) => "Couldn't list inputs, using the system default.",
        Some(Ok(_)) => "",
    };
    let device = row![
        super::dropdown::pick(skin, &choices, Some(selected), |c: MicChoice| edit(move |cfg| cfg.audio.mic_device = c.name.clone())),
        icon_button(skin, Icon::RefreshCw, Some(Message::RefreshInputs)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut mic = column![
        setting(skin, "Input device", device_hint, device),
        super::divider(skin),
        setting(
            skin,
            "Volume",
            "",
            super::settings::slide(skin, -20.0..=20.0, a.mic_gain_db, 0.5, format!("{:+.1} dB", a.mic_gain_db), |v| edit(move |c| c.audio.mic_gain_db = (v * 2.0).round() / 2.0)),
        ),
        super::divider(skin),
        setting(
            skin,
            "Noise suppression",
            "Removes fan and keyboard noise.",
            switch(skin, a.mic_noise_suppression, |v| edit(move |c| c.audio.mic_noise_suppression = v)),
        ),
    ]
    .spacing(skin.sp(1.5));

    // Inputs that are another app's processed output (Easy Effects,
    // NoiseTorch and the like) arrive after that app's own processing delay.
    let processed = a.mic_device.as_deref().is_some_and(|d| {
        let d = d.to_ascii_lowercase();
        ["easyeffects", "noisetorch", "noise_suppress", "rnnoise", "filter-chain", "effect_output"].iter().any(|k| d.contains(k))
    });
    if processed && a.mic_enabled {
        mic = mic.push(
            container(
                row![
                    icon(Icon::CircleAlert, 15.0, skin.warning),
                    text("This input goes through an effects app, so it lags a little. Pick your actual mic to avoid that.").size(skin.type_size(Type::Caption)).width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([10, 12])
            .width(Length::Fill)
            .style(skin.well()),
        );
    }
    panel(skin, Icon::Mic, hue::BLUE, "Microphone", "Your voice, on its own track.", None, mic)
}

/// Noise gate, mono, balance and sync: rarely touched.
fn fine_tuning(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;
    let gate_on = a.mic_noise_gate_db.is_some();
    let gate_db = a.mic_noise_gate_db.unwrap_or(-45.0);
    // The live input with the gate threshold on it: anything in the shaded
    // part is silenced, so the slider can be set by eye while talking.
    let gate_slider = row![
        slider(-70.0..=-10.0, gate_db, |v| edit(move |c| c.audio.mic_noise_gate_db = Some(v.round())))
            .step(1.0_f32)
            .width(Length::Fill)
            .style(skin.slider()),
        text(if gate_on { format!("{gate_db:.0} dB") } else { "off".into() }).size(skin.type_size(Type::Label)).font(skin.mono()).width(super::READOUT_W).align_x(Alignment::End),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let mut gate = column![setting(skin, "Noise gate", "Silences the mic between words.", switch(skin, gate_on, move |v| edit(move |c| c.audio.mic_noise_gate_db = v.then_some(gate_db))))].spacing(skin.sp(1.25));
    if gate_on {
        // The raw input (after gain), so the threshold can be set while
        // talking, even when muted or below the gate.
        gate = gate.push(super::meter::meter(skin, "Mic input", &app.mic_meter, a.mic_enabled, a.mic_noise_gate_db)).push(gate_slider).push(
            text(if a.mic_enabled { "Raise it until noise stays in the shaded part and your voice goes past." } else { "Turn the microphone on to see its level." })
                .size(skin.type_size(Type::Caption))
                .style(skin.muted_text()),
        );
    }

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
    let end = |s: &'static str| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let sync = row![
        end("Earlier"),
        slider(-range..=range, offset_ms as f32, |v| edit(move |c| c.audio.sync_offset_ms = ((v / 5.0).round() * 5.0) as i32)).step(5.0_f32).width(Length::Fill).style(skin.slider()),
        end("Later"),
        typed,
        text("ms").size(skin.type_size(Type::Label)).style(skin.muted_text()),
        small_button(skin, "Reset", edit(|c| c.audio.sync_offset_ms = 0)),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let more = column![
        subsection(
            skin,
            "Microphone",
            vec![
                setting(skin, "Mono", "For mics only heard on one side.", switch(skin, a.mic_mono, |v| edit(move |c| c.audio.mic_mono = v))),
                gate.into(),
            ],
        ),
        subsection(
            skin,
            "Mix and timing",
            vec![
                super::setting_block(skin, "Desktop and mic balance", "Applies to the Master track only.", balance),
                super::setting_block(skin, "Audio sync offset", "Shifts sound against video in new captures.", sync),
            ],
        ),
    ]
    .spacing(skin.sp(3.0));
    let d = Audio::default();
    let count = changed(&[a.mic_mono != d.mic_mono, a.mic_noise_gate_db != d.mic_noise_gate_db, a.mix_balance != d.mix_balance, a.sync_offset_ms != d.sync_offset_ms]);
    advanced(app, Drawer::Audio, "Mono, noise gate, mix balance, sync", count, more)
}

/// The meter of the track with this title, while it is being written.
fn level<'a>(app: &'a Cinder, title: &str) -> Option<&'a crate::app::Meter> {
    app.status.audio_tracks.iter().position(|t| t == title).and_then(|i| app.meters.get(i))
}

/// What a row is, on hover, so the rows themselves stay one line.
fn explain<'a>(skin: Skin, over: El<'a>, what: String) -> El<'a> {
    use iced::widget::tooltip;
    tooltip(over, container(text(what).size(skin.type_size(Type::Caption))).padding([6, 10]).style(skin.popover()), tooltip::Position::Top).gap(6).into()
}

/// One track on one line: a coloured icon, its name, its live level and its
/// control.
fn track_row<'a>(app: &'a Cinder, look: (Icon, iced::Color), name: String, about: String, m: Option<crate::app::Meter>, on: bool, control: El<'a>) -> El<'a> {
    let skin = app.skin;
    let m = m.or_else(|| level(app, &name).copied()).unwrap_or_default();
    let label = text(name).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None);
    row![
        icon_tile(skin, look.0, look.1, 30.0),
        container(explain(skin, label.into(), about)).width(Length::FillPortion(2)).clip(true),
        container(super::meter::compact(skin, &m, on)).width(Length::FillPortion(3)),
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
        "Everything mixed, for players that only play one track".into(),
        None,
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
        0 => "Game sound. No game is playing right now.".to_string(),
        1 => "Game sound. 1 game playing.".to_string(),
        n => format!("Game sound. {n} games playing."),
    };
    col = col.push(super::divider(skin)).push(track_row(app, (Icon::Gamepad2, hue::GREEN), "Game".into(), about, None, true, space::horizontal().width(0).into()));
    for (g, muted) in games {
        let name = g.clone();
        let line = row![
                space::horizontal().width(30),
                icon(if muted { Icon::VolumeX } else { Icon::Volume2 }, 15.0, if muted { skin.muted } else { hue::GREEN }),
                text(g).size(skin.type_size(Type::Label)).width(Length::Fill).style(Skin::colored(if muted { skin.muted } else { skin.text })),
                small_button(skin, if muted { "Unmute" } else { "Mute" }, Message::MuteGame(name.clone(), !muted)),
            ]
            .spacing(14)
            .align_y(Alignment::Center);
        col = col.push(super::menu::with_menu(line, super::menu::MenuTarget::Game(name)));
    }

    let mic_live = a.mic_enabled && !app.status.mic_muted;
    let (_, mic_choice) = mic_choices(app);
    // Before anything is captured there is no track to measure: the raw
    // input shows that the mic is heard.
    let raw = level(app, "Mic").is_none().then_some(app.mic_meter);
    col = col.push(super::divider(skin)).push(track_row(
        app,
        (Icon::Mic, hue::BLUE),
        "Mic".into(),
        if a.mic_enabled { mic_choice.label.clone() } else { "Off".into() },
        raw,
        mic_live,
        switch(skin, a.mic_enabled, |v| edit(move |c| c.audio.mic_enabled = v)),
    ));

    let listed = a.app_track_list();
    for entry in &listed {
        let entry = entry.clone();
        let original = cinder_engine::games::app_display_name(&entry);
        let renamed = a.track_name(&entry).map(str::to_string);
        let name = renamed.clone().unwrap_or_else(|| original.clone());
        // Renaming: the name becomes a box; Enter keeps it, Esc gives up.
        if let Some((_, draft)) = app.renaming_track.as_ref().filter(|(e, _)| *e == entry) {
            col = col.push(super::divider(skin)).push(
                row![
                    icon_tile(skin, app_look(&original).0, app_look(&original).1, 30.0),
                    column![
                        iced::widget::text_input(&original, draft)
                            .id(iced::widget::Id::new("track-rename"))
                            .on_input(Message::TrackRenameInput)
                            .on_submit(Message::TrackRenameDone)
                            .padding([6, 10])
                            .size(skin.type_size(Type::Body))
                            .style(skin.input()),
                        text(format!("Leave it blank to go back to {original}.")).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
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
            Some(_) => format!("Its own track for {original}"),
            None => "Its own track".into(),
        };
        col = col.push(super::divider(skin)).push(track_row(
            app,
            app_look(&original),
            name,
            about,
            None,
            true,
            row![
                icon_button(skin, Icon::Pencil, Some(Message::TrackRenameStart(entry.clone()))),
                icon_button(skin, Icon::X, Some(Message::Unlist(PickerTarget::AppTrack, entry.clone()))),
            ]
            .spacing(2)
            .into(),
        ));
    }

    col = col.push(super::divider(skin));
    if listed.is_empty() {
        col = col.push(
            column![
                text("No apps have their own track yet").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                text("Give your voice chat or music one, to turn it down or cut it later.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(3),
        );
    }
    if let Some(running) = not_recorded(app) {
        col = col.push(running);
    }
    col = col.push(button(skin, Kind::Secondary, Some(Icon::Plus), "Add an app", Some(Message::OpenAppPicker(PickerTarget::AppTrack)), Size::Sm));
    panel(skin, Icon::AudioLines, hue::GREEN, "Tracks", "Each is recorded separately.", None, col)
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
    let mut col = column![overline(skin, "Playing now, not recorded")].spacing(skin.sp(1.0));
    for p in off {
        let look = app_look(&p.name);
        col = col.push(
            row![
                icon_tile(skin, look.0, look.1, 30.0),
                container(text(p.name.clone()).size(skin.type_size(Type::Body)).wrapping(text::Wrapping::None)).width(Length::Fill).clip(true),
                button(skin, Kind::Ghost, Some(Icon::Gamepad2), "It's a game", Some(Message::AddGameRule(p.name.clone(), p.matcher.clone())), Size::Sm),
                button(skin, Kind::Secondary, Some(Icon::Plus), "Give it a track", Some(Message::PickedApp(PickerTarget::AppTrack, p.name.clone(), p.matcher.clone())), Size::Sm),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    Some(col.into())
}
