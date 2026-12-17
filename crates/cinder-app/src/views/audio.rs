use super::{card_titled, drawer, meter, page_header, section, segmented, setting, subtitle, switch, El};
use crate::app::{edit, Cinder, Drawer, Message};
use crate::style::Type;
use cinder_core::config::AudioMode;
use iced::widget::{column, container, row, scrollable, slider, text, text_input};
use iced::{Alignment, Length};

fn split_list(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect()
}

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let a = &app.config.audio;

    let mode = segmented(skin, &[(AudioMode::AllSystem, "All system audio"), (AudioMode::AppIsolation, "Only chosen apps")], a.mode, |m| edit(move |c| c.audio.mode = m));

    let mut capture = column![
        setting(skin, "What to record", "Isolation skips browser tabs, notifications and anything you didn't pick.", mode),
    ]
    .spacing(skin.sp(1.5));
    if a.mode == AudioMode::AppIsolation {
        capture = capture.push(setting(
            skin,
            "Game track apps",
            "Leave empty to use the detected game. Comma separated process names.",
            text_input("detected game", &a.game_apps.join(", "))
                .on_input(|s| edit(move |c| c.audio.game_apps = split_list(&s)))
                .width(260)
                .padding([7, 10])
                .size(skin.type_size(Type::Label))
                .style(skin.input()),
        ));
    }

    let comms = column![
        setting(skin, "Comms / background track", "A separate track 4 for voice chat and music.", switch(skin, a.comms_enabled, |v| edit(move |c| c.audio.comms_enabled = v))),
        setting(
            skin,
            "Apps on this track",
            "Comma separated, e.g. discord, vesktop, spotify",
            text_input("discord, spotify", &a.comms_apps.join(", "))
                .on_input(|s| edit(move |c| c.audio.comms_apps = split_list(&s)))
                .width(260)
                .padding([7, 10])
                .size(skin.type_size(Type::Label))
                .style(skin.input()),
        ),
    ]
    .spacing(skin.sp(1.5));

    let m = &app.meters;
    let mic_live = a.mic_enabled && !app.status.mic_muted;
    let gate_on = a.mic_noise_gate_db.is_some();
    let gate_db = a.mic_noise_gate_db.unwrap_or(-45.0);
    // The live input with the gate threshold on it: anything in the shaded
    // part is silenced, so the slider can be set by eye while talking.
    let sensitivity = column![
        // The raw input (after gain), so the threshold can be set while
        // talking, even when muted or below the gate.
        super::meter::meter(skin, "Mic input", &m[4], a.mic_enabled, a.mic_noise_gate_db),
        row![
            text("Noise gate").size(skin.type_size(Type::Label)).font(skin.weight(iced::font::Weight::Medium)).width(96),
            slider(-70.0..=-10.0, gate_db, |v| edit(move |c| c.audio.mic_noise_gate_db = Some(v.round())))
                .step(1.0_f32)
                .width(Length::Fill)
                .style(skin.slider()),
            text(if gate_on { format!("{gate_db:.0} dB") } else { "off".into() }).size(skin.type_size(Type::Caption)).font(skin.mono()).width(44).align_x(Alignment::End),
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

    let mic = column![
        setting(skin, "Record microphone", "Off by default. Track 3 in every file when on.", switch(skin, a.mic_enabled, |v| edit(move |c| c.audio.mic_enabled = v))),
        setting(
            skin,
            "Noise suppression",
            "Removes fans, keyboard and background hum (RNNoise).",
            switch(skin, a.mic_noise_suppression, |v| edit(move |c| c.audio.mic_noise_suppression = v)),
        ),
        setting(
            skin,
            "Gain",
            "",
            row![
                slider(-20.0..=20.0, a.mic_gain_db, |v| edit(move |c| c.audio.mic_gain_db = (v * 2.0).round() / 2.0)).step(0.5_f32).width(200).style(skin.slider()),
                text(format!("{:+.1} dB", a.mic_gain_db)).size(skin.type_size(Type::Label)).font(skin.mono()).width(70),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ),
        container(sensitivity).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()),
    ]
    .spacing(skin.sp(1.5));

    let advanced = column![
        setting(skin, "Mixed master track", "Track 1, so normal players hear everything.", switch(skin, a.master_enabled, |v| edit(move |c| c.audio.master_enabled = v))),
        text("Each track is written with its name (Master, Game, Mic, Comms) so DaVinci Resolve and Premiere show them separately.")
            .size(skin.type_size(Type::Caption))
            .style(skin.muted_text()),
    ]
    .spacing(skin.sp(1.5));

    let meters = column![
        meter(skin, "1  Master", &m[0], a.master_enabled),
        meter(skin, "2  Game", &m[1], true),
        meter(skin, "3  Mic", &m[2], mic_live),
        meter(skin, "4  Comms", &m[3], a.comms_enabled),
    ]
    .spacing(skin.sp(1.25));

    let live = if a.mic_enabled { "4 tracks: Master, Game, Mic and Comms" } else { "Mic is off. Turn it on below to add track 3" };
    scrollable(
        column![
            page_header(skin, "Audio", subtitle(skin, live), vec![]),
            card_titled(skin, "Live levels", None, meters),
            section(skin, "Game and system audio", capture),
            section(skin, "Microphone", mic),
            section(skin, "Comms and music", comms),
            drawer(app, Drawer::AudioAdvanced, "Tracks and processing", advanced),
        ]
        .spacing(skin.sp(2.0))
        .padding(iced::Padding { right: 14.0, ..Default::default() }),
    )
    .style(skin.scroll())
    .into()
}

#[allow(dead_code)]
fn _assert_message_is_send(m: Message) -> impl Send {
    m
}
