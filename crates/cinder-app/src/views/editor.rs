//! The Editor: a viewer with transport, an inspector for the selected clip
//! or the export, and a multi-lane timeline (video, one lane per audio track,
//! music) drawn on a canvas.

use super::{button, card, divider, empty_state, icon, icon_button, overline, page_header, segmented, subtitle, switch, El, Kind, Size as BtnSize, COMPACT_BELOW};
use crate::app::{Cinder, Message};
use crate::editor::{EdMsg, EditorState, ExportSet, Panel, WAVE_RATE};
use crate::icons::Icon;
use crate::style::{mix, Skin, Type};
use crate::widgets::pressable;
use cinder_core::config::Container;
use cinder_core::timeline::{AudioMode, BlurQuality, ExportCodec, ExportQuality, Resolution, Timeline, MAX_SPEED, MIN_SPEED, SPEED_STEPS};
use cinder_engine::media::render;
use iced::font::Weight;
use iced::mouse;
use iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Path, Stroke};
use super::menu::{more_button, MenuTarget};
use iced::widget::{column, container, row, scrollable, slider, space, stack, text, tooltip, Column, Row};
use iced::{Alignment, Color, Length, Point, Rectangle, Renderer, Size, Theme};

const RULER_H: f32 = 26.0;
const VIDEO_H: f32 = 64.0;
const AUDIO_H: f32 = 34.0;
const MUSIC_H: f32 = 40.0;
const LANE_GAP: f32 = 4.0;
const HEADER_W: f32 = 132.0;
const INSPECTOR_W: f32 = 320.0;
/// Pixels within which drags snap to cuts and the playhead.
const SNAP_PX: f32 = 8.0;
/// Pixels from a clip edge that grab the edge instead of the clip.
const EDGE_PX: f32 = 7.0;

fn ed(m: EdMsg) -> Message {
    Message::Ed(m)
}

/// Width of the page content area.
fn content_width(app: &Cinder) -> f32 {
    let sidebar = if app.window_width < COMPACT_BELOW { 76.0 } else { 232.0 };
    (app.window_width - sidebar - app.skin.sp(3.5) * 2.0).max(320.0)
}

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;

    let sub = if tl.clips.is_empty() {
        "Cut, stitch and speed-ramp your captures, then export".to_string()
    } else {
        let (w, h) = tl.output_size();
        format!(
            "{} clip{} · {} · {w}×{h} at {} fps{}",
            tl.clips.len(),
            if tl.clips.len() == 1 { "" } else { "s" },
            fmt_time(tl.duration()),
            tl.output_fps(),
            if tl.export.motion_blur.enabled { " · motion blur" } else { "" }
        )
    };
    let exporting = e.export.is_some();
    let actions: Vec<El<'_>> = vec![
        icon_button(skin, Icon::Undo2, e.can_undo().then_some(ed(EdMsg::Undo))),
        icon_button(skin, Icon::Redo2, e.can_redo().then_some(ed(EdMsg::Redo))),
        button(skin, if e.add_open { Kind::Secondary } else { Kind::Ghost }, Some(Icon::Plus), "Add clip", Some(ed(EdMsg::ToggleAddMenu)), BtnSize::Md),
        button(skin, Kind::Ghost, Some(Icon::Upload), "Import", Some(ed(EdMsg::Import)), BtnSize::Md),
        button(skin, Kind::Primary, Some(Icon::Download), "Export", (!exporting && !tl.clips.is_empty()).then_some(ed(EdMsg::Export)), BtnSize::Md),
    ];
    let header = page_header(skin, "Editor", subtitle(skin, sub), actions);

    let mut page = Column::new().spacing(skin.sp(2.0)).push(header);
    if let Some(job) = &e.export {
        page = page.push(export_banner(skin, job.progress, &job.output));
    }

    if tl.is_empty() {
        let actions = row![
            button(skin, Kind::Primary, Some(Icon::Plus), "Add from Library", Some(ed(EdMsg::ToggleAddMenu)), BtnSize::Md),
            button(skin, Kind::Secondary, Some(Icon::Upload), "Import a file", Some(ed(EdMsg::Import)), BtnSize::Md),
        ]
        .spacing(8);
        page = page.push(card(
            skin,
            empty_state(
                skin,
                Icon::Clapperboard,
                "Start an edit",
                "Add captures from your Library or import any video or audio file. You can also drop files onto the window.",
                Some(actions.into()),
            ),
        ));
        if e.add_open || tl.is_empty() {
            page = page.push(add_strip(app, true));
        }
        return scrollable(page).style(skin.scroll()).height(Length::Fill).into();
    }
    if e.add_open {
        page = page.push(add_strip(app, false));
    }

    // Size the viewer so the timeline stays in view.
    let width = content_width(app);
    let lanes_h = lanes_height(tl);
    let timeline_card_h = lanes_h + 40.0 + skin.sp(2.25) * 2.0 + skin.sp(1.5);
    let fixed = skin.sp(3.0) * 2.0 + 64.0 + skin.sp(2.0) * 3.0 + if e.add_open { 150.0 } else { 0.0 } + if exporting { 84.0 } else { 0.0 };
    let side = width >= 880.0;
    let viewer_w = if side { width - INSPECTOR_W - skin.sp(2.0) } else { width } - skin.sp(2.25) * 2.0;
    let viewer_h = (app.window_height - fixed - timeline_card_h - 8.0 - skin.sp(2.25) * 2.0).clamp(160.0, viewer_w * 9.0 / 16.0);

    let viewer = viewer(app, viewer_h);
    let inspector = inspector(app);
    let top: El<'_> = if side {
        row![container(viewer).width(Length::Fill), container(inspector).width(INSPECTOR_W).height(viewer_h + 56.0 + skin.sp(2.25) * 2.0)].spacing(skin.sp(2.0)).into()
    } else {
        column![viewer, container(inspector).height(360)].spacing(skin.sp(2.0)).into()
    };
    page = page.push(top).push(timeline(app, width - skin.sp(2.25) * 2.0));
    scrollable(page).style(skin.scroll()).height(Length::Fill).into()
}

fn export_banner<'a>(skin: Skin, progress: f32, output: &std::path::Path) -> El<'a> {
    let name = output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    card(
        skin,
        row![
            icon(Icon::Download, 18.0, skin.accent),
            column![
                row![
                    text(format!("Exporting {name}")).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(Length::Fill),
                    text(format!("{:.0}%", progress * 100.0)).size(skin.type_size(Type::Label)).font(skin.mono()),
                ],
                super::progress_bar(skin, progress, 6.0),
            ]
            .spacing(6)
            .width(Length::Fill),
            button(skin, Kind::Ghost, Some(Icon::X), "Cancel", Some(ed(EdMsg::CancelExport)), BtnSize::Sm),
        ]
        .spacing(skin.sp(1.5))
        .align_y(Alignment::Center),
    )
}

/// Library videos to add, newest first.
fn add_strip(app: &Cinder, big: bool) -> El<'_> {
    let skin = app.skin;
    let items: Vec<El<'_>> = app
        .library
        .iter()
        .filter(|i| i.is_video())
        .take(12)
        .map(|item| {
            let tile = column![
                container(super::library::thumb(app, item, 101.0, skin.r_sm())).width(180),
                text(item.display_title()).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None),
            ]
            .spacing(6)
            .width(180);
            pressable(container(tile).clip(true)).on_press(ed(EdMsg::Add(item.path.clone()))).padding(6).speed(skin.motion).style(skin.tile_i()).into()
        })
        .collect();
    let head = row![
        text("Add from Library").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill),
        if big { space::horizontal().width(0).into() } else { icon_button(skin, Icon::X, Some(ed(EdMsg::ToggleAddMenu))) },
    ]
    .align_y(Alignment::Center);
    let body: El<'_> = if items.is_empty() {
        text("No videos in your Library yet. Save a clip or record a session first.").size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text()).into()
    } else {
        scrollable(Row::with_children(items).spacing(skin.sp(1.0)).padding(iced::Padding { bottom: 10.0, ..Default::default() }))
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(4).scroller_width(4)))
            .style(skin.scroll())
            .into()
    };
    card(skin, column![head, body].spacing(skin.sp(1.5)))
}

// ---- viewer ----------------------------------------------------------------------

fn viewer(app: &Cinder, h: f32) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    // Native-resolution frames, drawn from GPU textures that are reused
    // frame to frame (no flicker, no blank frames while seeking).
    let picture: El<'_> = match &e.frame {
        Some(f) => crate::video::surface(crate::video::Surface::EditorViewer, f.clone()),
        None => container(icon(Icon::Film, 28.0, skin.soft(skin.muted, 0.4))).center(Length::Fill).into(),
    };
    let hit = tl.locate(e.playhead);
    let mut chips = Row::new().spacing(6);
    if let Some(hit) = hit {
        let c = &tl.clips[hit.index];
        chips = chips.push(container(text(format!("{} / {}", hit.index + 1, tl.clips.len())).size(11).font(skin.mono())).padding([3, 8]).style(skin.scrim_badge()));
        if (c.speed - 1.0).abs() > 1e-6 {
            chips = chips.push(container(text(speed_label(c.speed)).size(11).font(skin.mono())).padding([3, 8]).style(skin.scrim_badge()));
        }
    }
    let overlay = container(chips).padding(10).width(Length::Fill).height(Length::Fill);
    let screen = container(stack![picture, overlay]).width(Length::Fill).height(h).clip(true).style(skin.media(skin.r_sm()));

    let playing = e.is_playing();
    let transport = row![
        text(fmt_tc(e.playhead)).size(skin.type_size(Type::Body)).font(skin.mono()),
        text(format!(" / {}", fmt_tc(tl.duration()))).size(skin.type_size(Type::Body)).font(skin.mono()).style(skin.faint_text()),
        space::horizontal(),
        tip(skin, icon_button(skin, Icon::SkipBack, Some(ed(EdMsg::JumpCut(-1)))), "Previous cut", "Shift ←"),
        tip(skin, icon_button(skin, Icon::StepBack, Some(ed(EdMsg::Step(-1.0)))), "Back one frame", "←"),
        tip(skin, button(skin, Kind::Primary, Some(if playing { Icon::Pause } else { Icon::Play }), "", Some(ed(EdMsg::TogglePlay)), BtnSize::Md), if playing { "Pause" } else { "Play" }, "Space"),
        tip(skin, icon_button(skin, Icon::StepForward, Some(ed(EdMsg::Step(1.0)))), "Forward one frame", "→"),
        tip(skin, icon_button(skin, Icon::SkipForward, Some(ed(EdMsg::JumpCut(1)))), "Next cut", "Shift →"),
        space::horizontal(),
        listen_control(app),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .height(40);
    card(skin, column![screen, transport].spacing(skin.sp(1.0)))
}

/// Preview sound: mute, and how loud it plays. Exports are not affected.
fn listen_control(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let prefs = &app.config.editor;
    let silent = prefs.preview_muted || prefs.preview_volume <= 0.001;
    let level = if prefs.preview_muted { 0.0 } else { prefs.preview_volume };
    row![
        tip(skin, icon_button(skin, if silent { Icon::VolumeX } else { Icon::Volume2 }, Some(ed(EdMsg::ToggleListen))), if prefs.preview_muted { "Unmute preview" } else { "Mute preview" }, "M"),
        slider(0.0..=1.0, level, |v| ed(EdMsg::SetListen(v))).step(0.01_f32).style(skin.slider()).width(84),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}

// ---- inspector -------------------------------------------------------------------

fn inspector(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tabs = segmented(skin, &[(Panel::Clip, "Clip"), (Panel::Export, "Export")], e.panel, |p| ed(EdMsg::Panel(p)));
    let body = match e.panel {
        Panel::Clip => clip_panel(app),
        Panel::Export => export_panel(app),
    };
    container(
        column![
            container(tabs).width(Length::Fill),
            scrollable(container(body).padding(iced::Padding { right: 12.0, ..Default::default() })).style(skin.scroll()).height(Length::Fill),
        ]
        .spacing(skin.sp(1.5)),
    )
    .padding(skin.sp(2.0))
    .width(Length::Fill)
    .height(Length::Fill)
    .style(skin.card())
    .into()
}

fn label<'a>(skin: Skin, s: impl text::IntoFragment<'a>) -> El<'a> {
    text(s).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(skin.muted_text()).into()
}

fn kv<'a>(skin: Skin, k: &'a str, v: String) -> El<'a> {
    row![text(k).size(skin.type_size(Type::Label)).style(skin.muted_text()).width(Length::Fill), text(v).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))].spacing(8).into()
}

fn nudges<'a>(skin: Skin, title: &'a str, value: String, on: fn(f64) -> EdMsg) -> El<'a> {
    let b = |l: &'static str, by: f64| -> El<'a> { button(skin, Kind::Quiet, None, l, Some(ed(on(by))), BtnSize::Sm) };
    column![
        label(skin, title),
        row![b("−1s", -1.0), b("−0.1", -0.1), container(text(value).size(skin.type_size(Type::Label)).font(skin.mono())).center_x(Length::Fill), b("+0.1", 0.1), b("+1s", 1.0)]
            .spacing(2)
            .align_y(Alignment::Center),
    ]
    .spacing(6)
    .into()
}

fn clip_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    if e.selected_count() > 1 {
        return selection_panel(app);
    }
    let Some(id) = e.selected else {
        return column![
            text("No clip selected").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text("Click a clip on the timeline to trim it, change its speed or move it. Split cuts the clip under the playhead in two.")
                .size(skin.type_size(Type::Body) - 0.5)
                .style(skin.muted_text()),
            divider(skin),
            overline(skin, "Shortcuts"),
            shortcut(skin, "Space", "Play or pause"),
            shortcut(skin, "S", "Split at the playhead"),
            shortcut(skin, "Q / W", "Trim start / end to the playhead"),
            shortcut(skin, "Delete", "Remove the selected clips"),
            shortcut(skin, "Ctrl click", "Add a clip to the selection"),
            shortcut(skin, "Shift click", "Select a run of clips"),
            shortcut(skin, "Ctrl A / Esc", "Select all / none"),
            shortcut(skin, "M", "Mute or unmute the preview"),
            shortcut(skin, "Ctrl D", "Duplicate"),
            shortcut(skin, "← →", "Step one frame"),
            shortcut(skin, "Shift ← →", "Jump between cuts"),
            shortcut(skin, "Ctrl Z", "Undo"),
            shortcut(skin, "Ctrl wheel, + −", "Zoom the timeline"),
            shortcut(skin, "Right-click", "Quick actions on a clip"),
        ]
        .spacing(skin.sp(1.0))
        .into();
    };

    if let Some(i) = tl.index_of(id) {
        let c = &tl.clips[i];
        let speed_row = Row::with_children(SPEED_STEPS.iter().map(|&s| {
            pressable(text(speed_label(s)).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
                .on_press(ed(EdMsg::Speed(s)))
                .selected((c.speed - s).abs() < 1e-6)
                .padding([5.0, 7.0])
                .speed(skin.motion)
                .style(skin.chip_i())
                .into()
        }))
        .spacing(3)
        .wrap();
        let fine = row![
            slider(MIN_SPEED..=MAX_SPEED, c.speed, |s| ed(EdMsg::Speed((s * 20.0).round() / 20.0))).step(0.05).style(skin.slider()).width(Length::Fill),
            text(format!("{:.2}×", c.speed)).size(skin.type_size(Type::Label)).font(skin.mono()).width(52),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        return column![
            row![
                column![
                    text(c.name()).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
                    text(format!("Video · clip {} of {}", i + 1, tl.clips.len())).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                ]
                .spacing(2)
                .width(Length::Fill),
                more_button(app, MenuTarget::EditorClip(id), false),
            ]
            .align_y(Alignment::Center),
            column![
                kv(skin, "Plays for", fmt_time(c.duration())),
                kv(skin, "Source range", format!("{} – {}", fmt_tc(c.in_s), fmt_tc(c.out_s))),
                kv(skin, "Source", format!("{}×{} · {:.0} fps · {} audio", c.width, c.height, c.fps, c.audio_tracks)),
            ]
            .spacing(4),
            divider(skin),
            label(skin, "Speed"),
            speed_row,
            fine,
            divider(skin),
            nudges(skin, "In point", fmt_tc(c.in_s), EdMsg::NudgeIn),
            nudges(skin, "Out point", fmt_tc(c.out_s), EdMsg::NudgeOut),
            divider(skin),
            row![
                button(skin, Kind::Secondary, Some(Icon::Scissors), "Split", Some(ed(EdMsg::Split)), BtnSize::Sm),
                button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Duplicate", Some(ed(EdMsg::Duplicate)), BtnSize::Sm),
            ]
            .spacing(6),
            row![
                tip(skin, button(skin, Kind::Quiet, Some(Icon::StepBack), "Trim start", Some(ed(EdMsg::TrimStartToPlayhead)), BtnSize::Sm), "Cut everything before the playhead", "Q"),
                tip(skin, button(skin, Kind::Quiet, Some(Icon::StepForward), "Trim end", Some(ed(EdMsg::TrimEndToPlayhead)), BtnSize::Sm), "Cut everything after the playhead", "W"),
            ]
            .spacing(6),
            row![
                button(skin, Kind::Quiet, Some(Icon::ArrowLeftRight), "Earlier", (i > 0).then_some(ed(EdMsg::Shift(-1))), BtnSize::Sm),
                button(skin, Kind::Quiet, None, "Later", (i + 1 < tl.clips.len()).then_some(ed(EdMsg::Shift(1))), BtnSize::Sm),
                space::horizontal(),
                button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(skin.sp(1.25))
        .into();
    }

    if let Some(m) = tl.music.iter().find(|m| m.id == id) {
        let mid = m.id;
        return column![
            row![
                column![
                    text(m.name()).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
                    text("Music lane").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                ]
                .spacing(2)
                .width(Length::Fill),
                more_button(app, MenuTarget::EditorMusic(mid), false),
            ]
            .align_y(Alignment::Center),
            column![kv(skin, "Starts at", fmt_tc(m.at)), kv(skin, "Length", fmt_time(m.duration())), kv(skin, "Source range", format!("{} – {}", fmt_tc(m.in_s), fmt_tc(m.out_s)))].spacing(4),
            divider(skin),
            nudges(skin, "Start on the timeline", fmt_tc(m.at), EdMsg::NudgeIn),
            nudges(skin, "Out point", fmt_tc(m.out_s), EdMsg::NudgeOut),
            label(skin, "Volume"),
            row![
                slider(-40.0..=12.0, m.gain_db, move |g| ed(EdMsg::MusicGain(mid, g))).step(0.5_f32).style(skin.slider()).width(Length::Fill),
                text(format!("{:+.1} dB", m.gain_db)).size(skin.type_size(Type::Label)).font(skin.mono()).width(70),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            divider(skin),
            row![space::horizontal(), button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm)],
        ]
        .spacing(skin.sp(1.25))
        .into();
    }
    text("That clip is gone.").style(skin.muted_text()).into()
}

/// Several clips selected: what they add up to, and what can be done to all.
fn selection_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let clips: Vec<_> = tl.clips.iter().filter(|c| e.is_selected(c.id)).collect();
    let music = tl.music.iter().filter(|m| e.is_selected(m.id)).count();
    let length: f64 = clips.iter().map(|c| c.duration()).sum();
    let what = match (clips.len(), music) {
        (v, 0) => format!("{v} clips"),
        (0, m) => format!("{m} music clips"),
        (v, m) => format!("{v} clips and {m} music"),
    };
    let common_speed = clips.first().map(|c| c.speed).filter(|s| clips.iter().all(|c| (c.speed - s).abs() < 1e-6));
    let mut col = column![
        column![
            text(format!("{what} selected")).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text("Ctrl click adds or removes a clip, Shift click selects a run.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2),
        column![kv(skin, "Video length", fmt_time(length)), kv(skin, "Speed", common_speed.map(speed_label).unwrap_or_else(|| "Mixed".into()))].spacing(4),
    ]
    .spacing(skin.sp(1.25));
    if !clips.is_empty() {
        let speed_row = Row::with_children(SPEED_STEPS.iter().map(|&s| {
            pressable(text(speed_label(s)).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
                .on_press(ed(EdMsg::Speed(s)))
                .selected(common_speed.is_some_and(|c| (c - s).abs() < 1e-6))
                .padding([5.0, 7.0])
                .speed(skin.motion)
                .style(skin.chip_i())
                .into()
        }))
        .spacing(3)
        .wrap();
        col = col.push(divider(skin)).push(label(skin, "Speed for all")).push(speed_row);
    }
    col.push(divider(skin))
        .push(
            row![
                button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Duplicate", (!clips.is_empty()).then(|| ed(EdMsg::Duplicate)), BtnSize::Sm),
                button(skin, Kind::Quiet, None, "Select none", Some(ed(EdMsg::Select(None))), BtnSize::Sm),
                space::horizontal(),
                button(skin, Kind::Danger, Some(Icon::Trash2), "Remove all", Some(ed(EdMsg::Delete)), BtnSize::Sm),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .into()
}

fn shortcut<'a>(skin: Skin, keys: &'a str, what: &'a str) -> El<'a> {
    row![
        container(text(keys).size(skin.type_size(Type::Caption)).font(skin.mono())).padding([2, 7]).style(skin.raised()),
        text(what).size(skin.type_size(Type::Label)).style(skin.muted_text()),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn export_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let x = &tl.export;
    let set = |s: ExportSet| ed(EdMsg::Set(s));
    let res: Vec<(Resolution, &str)> = Resolution::ALL.iter().filter(|r| **r != Resolution::P1440).map(|r| (*r, r.label())).collect();
    let fps_opts = [(None, "Source"), (Some(30), "30"), (Some(60), "60"), (Some(120), "120")];
    let codecs: Vec<(ExportCodec, &str)> = ExportCodec::ALL.iter().map(|c| (*c, c.label())).collect();
    let quals: Vec<(ExportQuality, &str)> = ExportQuality::ALL.iter().map(|q| (*q, q.label())).collect();
    let (w, h) = tl.output_size();

    let mut col = column![
        column![
            kv(skin, "Output", format!("{w}×{h} · {} fps", tl.output_fps())),
            kv(skin, "Length", fmt_time(tl.duration())),
            kv(
                skin,
                "Saved in",
                app.config.storage.clips_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Clips".into())
            ),
        ]
        .spacing(4),
        divider(skin),
        label(skin, "Resolution"),
        segmented(skin, &res, x.resolution, move |r| set(ExportSet::Resolution(r))),
        label(skin, "Frame rate"),
        segmented(skin, &fps_opts, x.fps, move |f| set(ExportSet::Fps(f))),
        label(skin, "Codec and quality"),
        segmented(skin, &codecs, x.codec, move |c| set(ExportSet::Codec(c))),
        segmented(skin, &quals, x.quality, move |q| set(ExportSet::Quality(q))),
        label(skin, "Format"),
        segmented(skin, &[(Container::Mp4, "MP4"), (Container::Mkv, "MKV")], x.container, move |c| set(ExportSet::Container(c))),
        divider(skin),
        row![
            column![
                text("Motion blur").size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                text("Blends frames inside each output frame's shutter").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2)
            .width(Length::Fill),
            switch(skin, x.motion_blur.enabled, move |v| set(ExportSet::Blur(v))),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(skin.sp(1.0));

    if x.motion_blur.enabled {
        let k = render::blur_factor(tl);
        let n = render::blur_frames(tl);
        let src = tl.clips.iter().map(|c| c.fps * c.speed).fold(0.0, f64::max);
        let note = match x.motion_blur.quality {
            BlurQuality::Blend if k < 2 => format!(
                "Your footage plays at {:.0} fps, no faster than the export, so there are no extra frames to blend. Record with the Motion blur source preset (240 fps) or switch to Interpolated.",
                src
            ),
            BlurQuality::Blend => format!("Blends {n} of the {k} source frames behind each output frame."),
            BlurQuality::Interpolated => format!("Synthesises {k} frames per output frame, then averages {n}. Several times slower to export."),
        };
        col = col
            .push(label(skin, "Shutter angle"))
            .push(
                row![
                    slider(45.0..=360.0, x.motion_blur.shutter, move |v| set(ExportSet::Shutter((v / 15.0).round() * 15.0))).step(15.0_f32).style(skin.slider()).width(Length::Fill),
                    text(format!("{:.0}°", x.motion_blur.shutter)).size(skin.type_size(Type::Label)).font(skin.mono()).width(44),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(segmented(skin, &[(BlurQuality::Blend, "Blend frames"), (BlurQuality::Interpolated, "Interpolated")], x.motion_blur.quality, move |q| set(ExportSet::BlurQuality(q))))
            .push(text(note).size(skin.type_size(Type::Caption)).style(Skin::colored(if x.motion_blur.quality == BlurQuality::Blend && k < 2 { skin.warning } else { skin.muted })));
    }

    col = col
        .push(divider(skin))
        .push(label(skin, "Audio"))
        .push(segmented(skin, &[(AudioMode::Tracks, "Separate tracks"), (AudioMode::Mix, "One mix")], x.audio, move |a| set(ExportSet::Audio(a))));
    for (i, lane) in tl.lanes.iter().enumerate() {
        col = col.push(gain_row(skin, &lane.name, lane.gain_db, lane.muted, move |g| ed(EdMsg::LaneGain(i, g))));
    }
    if !tl.music.is_empty() {
        col = col.push(text("Music joins the first track, or the mix.").size(skin.type_size(Type::Caption)).style(skin.muted_text()));
    }
    col.push(space::vertical().height(4))
        .push(button(skin, Kind::Primary, Some(Icon::Download), "Export", (app.editor.export.is_none() && !tl.clips.is_empty()).then_some(ed(EdMsg::Export)), BtnSize::Md))
        .into()
}

fn gain_row<'a>(skin: Skin, name: &str, gain: f32, muted: bool, on: impl Fn(f32) -> Message + 'a) -> El<'a> {
    row![
        text(name.to_string()).size(skin.type_size(Type::Label)).style(if muted { Skin::colored(skin.soft(skin.muted, 0.5)) } else { Skin::colored(skin.text) }).width(64),
        slider(-30.0..=12.0, gain, on).step(0.5_f32).style(skin.slider()).width(Length::Fill),
        text(if muted { "muted".to_string() } else { format!("{gain:+.1} dB") }).size(skin.type_size(Type::Caption)).font(skin.mono()).width(64),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

// ---- timeline --------------------------------------------------------------------

fn lanes_height(tl: &Timeline) -> f32 {
    RULER_H + LANE_GAP + VIDEO_H + tl.lanes.len() as f32 * (AUDIO_H + LANE_GAP) + LANE_GAP + MUSIC_H
}

fn timeline(app: &Cinder, inner_w: f32) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let has_sel = e.selected_count() > 0;
    let n = e.selected_count();
    let (dup_tip, del_tip) = if n > 1 { ("Duplicate the selected clips", "Remove the selected clips") } else { ("Duplicate the selected clip", "Remove the selected clip") };

    // Editing tools, grouped: cut, then clip actions, then view controls.
    let on_clip = tl.locate(e.playhead).is_some();
    let toolbar = row![
        tip(skin, button(skin, Kind::Secondary, Some(Icon::Scissors), "Split", on_clip.then_some(ed(EdMsg::Split)), BtnSize::Sm), "Cut the clip at the playhead", "S"),
        tip(skin, icon_button(skin, Icon::StepBack, on_clip.then_some(ed(EdMsg::TrimStartToPlayhead))), "Trim start to playhead", "Q"),
        tip(skin, icon_button(skin, Icon::StepForward, on_clip.then_some(ed(EdMsg::TrimEndToPlayhead))), "Trim end to playhead", "W"),
        toolbar_gap(skin),
        tip(skin, button(skin, Kind::Quiet, Some(Icon::CopyPlus), "Duplicate", has_sel.then_some(ed(EdMsg::Duplicate)), BtnSize::Sm), dup_tip, "Ctrl D"),
        tip(skin, button(skin, Kind::Quiet, Some(Icon::Trash2), if n > 1 { "Delete all" } else { "Delete" }, has_sel.then_some(ed(EdMsg::Delete)), BtnSize::Sm), del_tip, "Del"),
        space::horizontal(),
        pressable(row![icon(Icon::Magnet, 14.0, if e.snap { skin.accent } else { skin.muted }), text("Snap").size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium))].spacing(6).align_y(Alignment::Center))
            .on_press(ed(EdMsg::ToggleSnap))
            .selected(e.snap)
            .padding([5.0, 10.0])
            .speed(skin.motion)
            .style(skin.chip_i()),
        tip(skin, icon_button(skin, Icon::ZoomOut, (e.zoom > 1.0).then_some(ed(EdMsg::Zoom(e.zoom / 1.5)))), "Zoom out", "−"),
        slider(0.0..=1.0, (e.zoom.ln() / 40f32.ln()).clamp(0.0, 1.0), |v| ed(EdMsg::Zoom(40f32.powf(v)))).step(0.01_f32).style(skin.slider()).width(110),
        tip(skin, icon_button(skin, Icon::ZoomIn, (e.zoom < 40.0).then_some(ed(EdMsg::Zoom(e.zoom * 1.5)))), "Zoom in", "+"),
        button(skin, Kind::Ghost, None, "Fit", (e.zoom > 1.0).then_some(ed(EdMsg::Zoom(1.0))), BtnSize::Sm),
        tip(skin, button(skin, Kind::Ghost, None, "Clear", Some(ed(EdMsg::Clear)), BtnSize::Sm), "Remove everything from the timeline", "Ctrl Z undoes"),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // Lane headers.
    let head = |glyph: Icon, name: String, h: f32, mute: Option<(bool, Message)>| -> El<'_> {
        let mut r = Row::new()
            .spacing(6)
            .align_y(Alignment::Center)
            .push(icon(glyph, 14.0, skin.muted))
            .push(text(name).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).wrapping(text::Wrapping::None).width(Length::Fill));
        if let Some((muted, msg)) = mute {
            r = r.push(
                pressable(text("M").size(11).font(skin.weight(Weight::Bold)))
                    .on_press(msg)
                    .selected(muted)
                    .padding([2.0, 7.0])
                    .speed(skin.motion)
                    .style(skin.chip_i()),
            );
        }
        container(r).height(h).padding([0, 10]).align_y(Alignment::Center).width(Length::Fill).style(skin.well()).into()
    };
    let mut headers = Column::new().spacing(LANE_GAP).width(HEADER_W);
    headers = headers.push(container(text(fmt_tc(e.playhead)).size(skin.type_size(Type::Caption)).font(skin.mono()).style(Skin::colored(skin.accent))).height(RULER_H).align_y(Alignment::Center).padding([0, 4]));
    headers = headers.push(head(Icon::Film, "Video".into(), VIDEO_H, None));
    for (i, l) in tl.lanes.iter().enumerate() {
        headers = headers.push(head(if l.muted { Icon::VolumeX } else { Icon::AudioLines }, l.name.clone(), AUDIO_H, Some((l.muted, ed(EdMsg::LaneMute(i))))));
    }
    headers = headers.push(space::vertical().height(0));
    headers = headers.push(head(Icon::Music, "Music".into(), MUSIC_H, Some((tl.music_lane.muted, ed(EdMsg::MusicMute)))));

    let view_w = (inner_w - HEADER_W - skin.sp(1.0)).max(200.0);
    let total = tl.duration().max(tl.music.iter().map(|m| m.end()).fold(0.0, f64::max)).max(1.0);
    // A little room past the end to drop music and see the last cut.
    let pps = (view_w / (total as f32 * 1.04)) * e.zoom;
    let canvas_w = (total as f32 * 1.04 * pps).max(view_w);
    let h = lanes_height(tl);
    let lanes = stack![
        Canvas::new(Lanes { skin, e, layer: Layer::Base, pps }).width(canvas_w).height(h),
        Canvas::new(Lanes { skin, e, layer: Layer::Overlay, pps }).width(canvas_w).height(h),
    ];
    let lanes: El<'_> = if e.zoom > 1.0 {
        scrollable(container(lanes).padding(iced::Padding { bottom: 8.0, ..Default::default() }))
            .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(5).scroller_width(5)))
            .style(skin.scroll())
            .width(view_w)
            .into()
    } else {
        lanes.into()
    };

    card(skin, column![toolbar, row![headers, lanes].spacing(skin.sp(1.0))].spacing(skin.sp(1.5)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Base,
    Overlay,
}

struct Lanes<'a> {
    skin: Skin,
    e: &'a EditorState,
    layer: Layer,
    /// Pixels per second.
    pps: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row_ {
    Ruler,
    Video,
    Audio(usize),
    Music,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Scrub,
    /// Pressed on a clip; becomes a move after a few pixels.
    Press { id: u64, x0: f32 },
    Move { id: u64, x: f32 },
    TrimIn { id: u64, x0: f32, orig: f64, speed: f64 },
    TrimOut { id: u64, x0: f32, orig: f64, speed: f64, start: f64, in_s: f64 },
    Music { id: u64, grab: f64 },
}

#[derive(Default)]
struct LaneState {
    drag: Option<Drag>,
    hover: Option<Point>,
    ctrl: bool,
    shift: bool,
}

impl Lanes<'_> {
    fn tl(&self) -> &Timeline {
        &self.e.timeline
    }
    fn x(&self, t: f64) -> f32 {
        t as f32 * self.pps
    }
    fn t(&self, x: f32) -> f64 {
        (x / self.pps).max(0.0) as f64
    }

    fn rows(&self) -> Vec<(Row_, f32, f32)> {
        let mut y = 0.0;
        let mut out = vec![(Row_::Ruler, y, RULER_H)];
        y += RULER_H + LANE_GAP;
        out.push((Row_::Video, y, VIDEO_H));
        y += VIDEO_H + LANE_GAP;
        for k in 0..self.tl().lanes.len() {
            out.push((Row_::Audio(k), y, AUDIO_H));
            y += AUDIO_H + LANE_GAP;
        }
        y += LANE_GAP;
        out.push((Row_::Music, y, MUSIC_H));
        out
    }

    fn row_at(&self, y: f32) -> Option<(Row_, f32, f32)> {
        self.rows().into_iter().find(|(_, ry, rh)| y >= *ry && y < ry + rh)
    }

    /// Clip spans on the video lane: (id, x0, x1, index).
    fn spans(&self) -> Vec<(u64, f32, f32, usize)> {
        let mut t = 0.0;
        self.tl()
            .clips
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let a = self.x(t);
                t += c.duration();
                (c.id, a, self.x(t), i)
            })
            .collect()
    }

    fn snap(&self, t: f64, skip_playhead: bool) -> f64 {
        if !self.e.snap {
            return t;
        }
        let mut targets = self.tl().cuts();
        if !skip_playhead {
            targets.push(self.e.playhead);
        }
        targets
            .into_iter()
            .map(|c| (c, ((c - t) as f32 * self.pps).abs()))
            .filter(|(_, d)| *d <= SNAP_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(c, _)| c)
            .unwrap_or(t)
    }

    /// Where a dragged clip would land: the index of the nearest cut.
    fn drop_index(&self, x: f32) -> usize {
        let cuts = self.tl().cuts();
        cuts.iter().enumerate().min_by(|a, b| (self.x(*a.1) - x).abs().total_cmp(&(self.x(*b.1) - x).abs())).map(|(i, _)| i).unwrap_or(0)
    }
}

impl canvas::Program<Message> for Lanes<'_> {
    type State = LaneState;

    fn update(&self, state: &mut LaneState, event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Message>> {
        if self.layer != Layer::Overlay {
            return None;
        }
        if let iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) = event {
            state.ctrl = m.control();
            state.shift = m.shift();
            return None;
        }
        let iced::Event::Mouse(event) = event else { return None };
        let tl = self.tl();
        match event {
            mouse::Event::WheelScrolled { delta } if state.ctrl && cursor.is_over(bounds) => {
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 40.0,
                };
                let z = self.e.zoom * if dy > 0.0 { 1.25 } else { 0.8 };
                Some(Action::publish(ed(EdMsg::Zoom(z))).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Right) => {
                let p = cursor.position_in(bounds)?;
                let at = cursor.position()?;
                let (row, _, _) = self.row_at(p.y)?;
                let target = match row {
                    Row_::Video | Row_::Audio(_) => self.spans().into_iter().find(|(_, a, b, _)| p.x >= *a && p.x <= *b).map(|(id, ..)| MenuTarget::EditorClip(id)),
                    Row_::Music => tl.music.iter().find(|m| p.x >= self.x(m.at) && p.x <= self.x(m.end())).map(|m| MenuTarget::EditorMusic(m.id)),
                    Row_::Ruler => None,
                }?;
                let id = match target {
                    MenuTarget::EditorClip(id) | MenuTarget::EditorMusic(id) => id,
                    MenuTarget::LibraryItem(_) => return None,
                };
                // Select it too (keeping a selection it's part of), so the
                // inspector shows what the menu acts on.
                state.drag = None;
                Some(Action::publish(Message::Batch(vec![ed(EdMsg::Focus(id)), Message::OpenMenu(target, at)])).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let (row, _, _) = self.row_at(p.y)?;
                let t = self.t(p.x);
                match row {
                    Row_::Ruler => {
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Seek(t))).and_capture())
                    }
                    Row_::Video => {
                        for (id, a, b, i) in self.spans() {
                            if p.x < a - EDGE_PX || p.x > b + EDGE_PX {
                                continue;
                            }
                            let c = &tl.clips[i];
                            if (state.ctrl || state.shift) && p.x >= a && p.x <= b {
                                state.drag = None;
                                let m = if state.shift { EdMsg::SelectRange(id) } else { EdMsg::SelectToggle(id) };
                                return Some(Action::publish(ed(m)).and_capture());
                            }
                            if (p.x - a).abs() <= EDGE_PX && b - a > EDGE_PX * 3.0 {
                                state.drag = Some(Drag::TrimIn { id, x0: p.x, orig: c.in_s, speed: c.speed });
                            } else if (p.x - b).abs() <= EDGE_PX && b - a > EDGE_PX * 3.0 {
                                state.drag = Some(Drag::TrimOut { id, x0: p.x, orig: c.out_s, speed: c.speed, start: self.t(a), in_s: c.in_s });
                            } else if p.x >= a && p.x <= b {
                                state.drag = Some(Drag::Press { id, x0: p.x });
                                return Some(Action::publish(ed(EdMsg::Select(Some(id)))).and_capture());
                            } else {
                                continue;
                            }
                            return Some(Action::publish(ed(EdMsg::Checkpoint)).and_capture());
                        }
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Seek(t))).and_capture())
                    }
                    Row_::Music => {
                        for m in &tl.music {
                            let (a, b) = (self.x(m.at), self.x(m.end()));
                            if p.x < a - EDGE_PX || p.x > b + EDGE_PX {
                                continue;
                            }
                            if (state.ctrl || state.shift) && p.x >= a && p.x <= b {
                                state.drag = None;
                                return Some(Action::publish(ed(EdMsg::SelectToggle(m.id))).and_capture());
                            }
                            state.drag = Some(if (p.x - a).abs() <= EDGE_PX && b - a > EDGE_PX * 3.0 {
                                Drag::TrimIn { id: m.id, x0: p.x, orig: m.in_s, speed: 1.0 }
                            } else if (p.x - b).abs() <= EDGE_PX && b - a > EDGE_PX * 3.0 {
                                Drag::TrimOut { id: m.id, x0: p.x, orig: m.out_s, speed: 1.0, start: m.at, in_s: m.in_s }
                            } else {
                                Drag::Music { id: m.id, grab: t - m.at }
                            });
                            return Some(Action::publish(ed(EdMsg::Select(Some(m.id)))).and_capture());
                        }
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Seek(t))).and_capture())
                    }
                    Row_::Audio(_) => {
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Seek(t))).and_capture())
                    }
                }
            }
            mouse::Event::CursorMoved { .. } => {
                state.hover = cursor.position_in(bounds);
                let Some(drag) = state.drag else {
                    return Some(Action::request_redraw());
                };
                let x = cursor.position()?.x - bounds.x;
                let t = self.t(x);
                let dt = ((x - match drag {
                    Drag::TrimIn { x0, .. } | Drag::TrimOut { x0, .. } => x0,
                    _ => x,
                }) / self.pps) as f64;
                let msg = match drag {
                    Drag::Scrub => EdMsg::Seek(self.snap(t, true)),
                    Drag::Press { id, x0 } => {
                        if (x - x0).abs() < 5.0 || tl.clips.len() < 2 {
                            return None;
                        }
                        state.drag = Some(Drag::Move { id, x });
                        return Some(Action::request_redraw().and_capture());
                    }
                    Drag::Move { id, .. } => {
                        state.drag = Some(Drag::Move { id, x });
                        return Some(Action::request_redraw().and_capture());
                    }
                    Drag::TrimIn { id, orig, speed, .. } => {
                        // A music clip's head stays put in time, so snap it.
                        let mut v = orig + dt * speed;
                        if let Some(m) = tl.music.iter().find(|m| m.id == id) {
                            let at = self.snap(m.at + (v - m.in_s), false);
                            v = m.in_s + (at - m.at);
                        }
                        EdMsg::TrimIn(id, v)
                    }
                    Drag::TrimOut { id, orig, speed, start, in_s, .. } => {
                        let end = self.snap(start + (orig + dt * speed - in_s) / speed, false);
                        EdMsg::TrimOut(id, in_s + (end - start) * speed)
                    }
                    Drag::Music { id, grab } => {
                        let len = tl.music.iter().find(|m| m.id == id).map(|m| m.duration()).unwrap_or(0.0);
                        let mut at = self.snap(t - grab, false);
                        // Snap the tail too.
                        if (at - (t - grab)).abs() < 1e-9 {
                            at = self.snap(t - grab + len, false) - len;
                        }
                        EdMsg::MusicAt(id, at)
                    }
                };
                Some(Action::publish(ed(msg)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let drag = state.drag.take()?;
                if let Drag::Move { id, x } = drag {
                    let from = tl.index_of(id)?;
                    let cut = self.drop_index(x);
                    let to = if cut > from { cut - 1 } else { cut };
                    return Some(Action::publish(ed(EdMsg::MoveClip(id, to))).and_capture());
                }
                Some(Action::request_redraw().and_capture())
            }
            mouse::Event::CursorLeft => {
                state.hover = None;
                Some(Action::request_redraw())
            }
            _ => None,
        }
    }

    fn draw(&self, state: &LaneState, renderer: &Renderer, _theme: &Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry> {
        match self.layer {
            Layer::Base => {
                // Stills and waveforms are many shapes: draw them once and
                // reuse the picture while only the playhead moves.
                let key = (self.e.revision, self.pps.to_bits(), bounds.width.to_bits(), self.skin.accent.r.to_bits() ^ (self.skin.dark as u32));
                if self.e.lanes_key.get() != key {
                    self.e.lanes_key.set(key);
                    self.e.lanes_cache.clear();
                }
                vec![self.e.lanes_cache.draw(renderer, bounds.size(), |frame| self.draw_base(frame, bounds.width))]
            }
            Layer::Overlay => {
                let mut frame = Frame::new(renderer, bounds.size());
                self.draw_overlay(&mut frame, bounds.width, state);
                vec![frame.into_geometry()]
            }
        }
    }

    fn mouse_interaction(&self, state: &LaneState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if self.layer != Layer::Overlay {
            return mouse::Interaction::default();
        }
        match state.drag {
            Some(Drag::Move { .. } | Drag::Music { .. }) => return mouse::Interaction::Grabbing,
            Some(Drag::TrimIn { .. } | Drag::TrimOut { .. }) => return mouse::Interaction::ResizingHorizontally,
            Some(_) => return mouse::Interaction::Pointer,
            None => {}
        }
        let Some(p) = cursor.position_in(bounds) else { return mouse::Interaction::default() };
        match self.row_at(p.y).map(|r| r.0) {
            Some(Row_::Ruler) => mouse::Interaction::Pointer,
            Some(Row_::Video) => {
                for (_, a, b, _) in self.spans() {
                    if b - a > EDGE_PX * 3.0 && ((p.x - a).abs() <= EDGE_PX || (p.x - b).abs() <= EDGE_PX) {
                        return mouse::Interaction::ResizingHorizontally;
                    }
                    if p.x >= a && p.x <= b {
                        return mouse::Interaction::Grab;
                    }
                }
                mouse::Interaction::default()
            }
            Some(Row_::Music) => {
                for m in &self.tl().music {
                    let (a, b) = (self.x(m.at), self.x(m.end()));
                    if b - a > EDGE_PX * 3.0 && ((p.x - a).abs() <= EDGE_PX || (p.x - b).abs() <= EDGE_PX) {
                        return mouse::Interaction::ResizingHorizontally;
                    }
                    if p.x >= a && p.x <= b {
                        return mouse::Interaction::Grab;
                    }
                }
                mouse::Interaction::default()
            }
            _ => mouse::Interaction::default(),
        }
    }
}

impl Lanes<'_> {
    fn draw_base(&self, frame: &mut Frame, w: f32) {
        let skin = self.skin;
        let tl = self.tl();
        let lane_bg = skin.wash(if skin.dark { 0.035 } else { 0.05 });
        for (row, y, h) in self.rows() {
            if row != Row_::Ruler {
                frame.fill(&Path::rounded_rectangle(Point::new(0.0, y), Size::new(w, h), 6.0.into()), lane_bg);
            }
        }

        // Ruler.
        let step = ruler_step(self.pps);
        let mut t = 0.0;
        let label_size = (skin.font_size - 3.0).max(9.5);
        while self.x(t) <= w {
            let x = self.x(t).round();
            frame.fill_rectangle(Point::new(x, RULER_H - 8.0), Size::new(1.0, 8.0), skin.soft(skin.muted, 0.6));
            frame.fill_text(canvas::Text {
                content: fmt_ruler(t, step),
                position: Point::new(x + 4.0, 5.0),
                color: skin.soft(skin.muted, 0.9),
                size: label_size.into(),
                font: skin.mono(),
                ..canvas::Text::default()
            });
            for s in 1..4 {
                let xs = self.x(t + step * s as f64 / 4.0).round();
                frame.fill_rectangle(Point::new(xs, RULER_H - 4.0), Size::new(1.0, 4.0), skin.soft(skin.muted, 0.3));
            }
            t += step;
        }

        let rows = self.rows();
        let video_y = rows[1].1;
        let mut start = 0.0;
        for c in &tl.clips {
            let d = c.duration();
            let (x0, x1) = (self.x(start), self.x(start + d));
            let cw = (x1 - x0 - 2.0).max(1.0);
            let assets = self.e.assets.get(&c.source);

            // Video block with tiled stills.
            frame.fill(&Path::rounded_rectangle(Point::new(x0 + 1.0, video_y), Size::new(cw, VIDEO_H), 6.0.into()), skin.raised);
            if let Some(a) = assets.filter(|a| !a.stills.is_empty()) {
                let th = VIDEO_H - 6.0;
                let tw = th * a.aspect.max(0.3);
                let inner = (cw - 6.0).max(0.0);
                let n = (inner / tw).ceil().max(1.0) as usize;
                let real_w = inner / n as f32;
                for j in 0..n {
                    if real_w < 2.0 {
                        break;
                    }
                    let mid = (j as f64 + 0.5) / n as f64 * d;
                    if let Some(h) = a.still_at(c.source_at(mid)) {
                        let r = Rectangle::new(Point::new(x0 + 4.0 + j as f32 * real_w, video_y + 3.0), Size::new(real_w - 0.5, th));
                        frame.draw_image(r, canvas::Image::new(h.clone()).filter_method(iced::widget::image::FilterMethod::Linear));
                    }
                }
            }

            // Audio blocks.
            for (k, lane) in tl.lanes.iter().enumerate() {
                let (_, y, h) = rows[2 + k];
                let has = (k as u32) < c.audio_tracks;
                let base = if lane.muted || !has { skin.soft(skin.muted, 0.10) } else { skin.soft(lane_color(skin, k), 0.20) };
                frame.fill(&Path::rounded_rectangle(Point::new(x0 + 1.0, y), Size::new(cw, h), 5.0.into()), base);
                if let (true, Some(wave)) = (has, assets.and_then(|a| a.waves.get(k))) {
                    let color = if lane.muted { skin.soft(skin.muted, 0.45) } else { lane_color(skin, k) };
                    draw_wave(frame, wave, x0 + 1.0, cw, y, h, |px| c.source_at((px / self.pps) as f64), color);
                }
            }
            start += d;
        }

        // Music.
        let (_, my, mh) = *rows.last().expect("music row");
        for m in &tl.music {
            let (x0, x1) = (self.x(m.at), self.x(m.end()));
            let cw = (x1 - x0 - 2.0).max(1.0);
            let muted = tl.music_lane.muted;
            frame.fill(&Path::rounded_rectangle(Point::new(x0 + 1.0, my), Size::new(cw, mh), 6.0.into()), skin.soft(if muted { skin.muted } else { skin.accent_alt }, 0.18));
            if let Some(wave) = self.e.assets.get(&m.source).and_then(|a| a.waves.first()) {
                let color = if muted { skin.soft(skin.muted, 0.45) } else { skin.accent_alt };
                draw_wave(frame, wave, x0 + 1.0, cw, my + 14.0, mh - 14.0, |px| m.in_s + (px / self.pps) as f64, color);
            }
        }
    }

    fn draw_overlay(&self, frame: &mut Frame, w: f32, state: &LaneState) {
        let skin = self.skin;
        let tl = self.tl();
        let rows = self.rows();
        let video_y = rows[1].1;
        let full_h = rows.last().map(|r| r.1 + r.2).unwrap_or(0.0);
        let hair = skin.hairline();

        for (id, a, b, i) in self.spans() {
            let c = &tl.clips[i];
            let cw = (b - a - 2.0).max(1.0);
            let selected = self.e.is_selected(id);
            let primary = self.e.selected == Some(id);
            let moving = matches!(state.drag, Some(Drag::Move { id: m, .. }) if m == id);
            let rect = Path::rounded_rectangle(Point::new(a + 1.0, video_y), Size::new(cw, VIDEO_H), 6.0.into());
            if moving {
                frame.fill(&rect, Color { a: 0.55, ..skin.bg });
            }
            frame.stroke(&rect, Stroke::default().with_color(if selected { skin.accent } else { Color { a: 0.35, ..Color::BLACK } }).with_width(if selected { 2.0 } else { 1.0 }));

            // Name and speed, on a scrim so they read over any footage.
            if cw > 46.0 {
                let mut label = c.name();
                let max_chars = ((cw - 20.0) / 6.5).max(3.0) as usize;
                if label.chars().count() > max_chars {
                    label = label.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…";
                }
                let lw = (label.chars().count() as f32 * 6.0 + 12.0).min(cw - 8.0);
                frame.fill(&Path::rounded_rectangle(Point::new(a + 5.0, video_y + 5.0), Size::new(lw, 17.0), 4.0.into()), Color { a: 0.62, ..Color::BLACK });
                frame.fill_text(canvas::Text {
                    content: label,
                    position: Point::new(a + 11.0, video_y + 7.5),
                    color: Color::WHITE,
                    size: 11.0.into(),
                    font: skin.weight(Weight::Medium),
                    ..canvas::Text::default()
                });
                if (c.speed - 1.0).abs() > 1e-6 && cw > 110.0 {
                    let s = speed_label(c.speed);
                    let sw = s.chars().count() as f32 * 6.8 + 12.0;
                    frame.fill(&Path::rounded_rectangle(Point::new(a + cw - sw - 4.0, video_y + VIDEO_H - 22.0), Size::new(sw, 17.0), 4.0.into()), skin.accent);
                    frame.fill_text(canvas::Text {
                        content: s,
                        position: Point::new(a + cw - sw + 2.0, video_y + VIDEO_H - 19.5),
                        color: skin.on_accent,
                        size: 11.0.into(),
                        font: skin.mono(),
                        ..canvas::Text::default()
                    });
                }
            }
            if selected && primary {
                for x in [a + 1.0, a + cw - 4.0] {
                    frame.fill(&Path::rounded_rectangle(Point::new(x, video_y + VIDEO_H / 2.0 - 12.0), Size::new(5.0, 24.0), 2.5.into()), skin.accent);
                }
            }
            // Hairlines on the audio lanes line up with the cut.
            for (row, y, h) in &rows {
                if let Row_::Audio(_) = row {
                    frame.stroke(&Path::rounded_rectangle(Point::new(a + 1.0, *y), Size::new(cw, *h), 5.0.into()), Stroke::default().with_color(if selected { skin.soft(skin.accent, 0.6) } else { hair }).with_width(1.0));
                }
            }
        }

        // Music labels and selection.
        let (_, my, mh) = *rows.last().expect("music row");
        for m in &tl.music {
            let (a, b) = (self.x(m.at), self.x(m.end()));
            let cw = (b - a - 2.0).max(1.0);
            let selected = self.e.is_selected(m.id);
            frame.stroke(
                &Path::rounded_rectangle(Point::new(a + 1.0, my), Size::new(cw, mh), 6.0.into()),
                Stroke::default().with_color(if selected { skin.accent_alt } else { hair }).with_width(if selected { 2.0 } else { 1.0 }),
            );
            if cw > 40.0 {
                frame.fill_text(canvas::Text {
                    content: m.name(),
                    position: Point::new(a + 8.0, my + 3.0),
                    color: skin.text,
                    size: 10.5.into(),
                    font: skin.weight(Weight::Medium),
                    max_width: cw - 12.0,
                    ..canvas::Text::default()
                });
            }
        }
        if tl.music.is_empty() && w > 300.0 {
            frame.fill_text(canvas::Text {
                content: "Import an audio file to add music".into(),
                position: Point::new(12.0, my + mh / 2.0 - 7.0),
                color: skin.soft(skin.muted, 0.7),
                size: 11.5.into(),
                ..canvas::Text::default()
            });
        }

        // Where a dragged clip will land.
        if let Some(Drag::Move { x, .. }) = state.drag {
            let cut = self.tl().cuts()[self.drop_index(x)];
            let cx = self.x(cut);
            frame.fill(&Path::rounded_rectangle(Point::new(cx - 1.5, video_y - 2.0), Size::new(3.0, VIDEO_H + 4.0), 1.5.into()), skin.accent);
        }

        // Hover line, with its time on the ruler.
        if let (Some(p), None) = (state.hover, state.drag) {
            frame.fill_rectangle(Point::new(p.x.round(), 0.0), Size::new(1.0, full_h), skin.soft(skin.text, 0.18));
            if p.y < RULER_H + 4.0 {
                time_badge(frame, skin, p.x, 2.0, &fmt_tc(self.t(p.x)), skin.soft(skin.text, 0.85), skin.bg, w);
            }
        }

        // While trimming, show exactly where the edge is.
        if let Some(Drag::TrimIn { id, .. } | Drag::TrimOut { id, .. }) = state.drag {
            let head = matches!(state.drag, Some(Drag::TrimIn { .. }));
            let edge = if let Some((a, b)) = tl.clip_span(id) {
                Some((if head { a } else { b }, if head { tl.clips.iter().find(|c| c.id == id).map(|c| c.in_s) } else { tl.clips.iter().find(|c| c.id == id).map(|c| c.out_s) }))
            } else {
                tl.music.iter().find(|m| m.id == id).map(|m| (if head { m.at } else { m.end() }, Some(if head { m.in_s } else { m.out_s })))
            };
            if let Some((t, src)) = edge {
                let x = self.x(t);
                frame.fill_rectangle(Point::new(x.round() - 0.5, 0.0), Size::new(1.5, full_h), skin.accent);
                let label = match src {
                    Some(s) => format!("{}  ·  src {}", fmt_tc(t), fmt_tc(s)),
                    None => fmt_tc(t),
                };
                time_badge(frame, skin, x, 2.0, &label, skin.accent, skin.on_accent, w);
            }
        }

        // Playhead.
        let px = self.x(self.e.playhead).round();
        frame.fill_rectangle(Point::new(px - 0.5, 6.0), Size::new(2.0, full_h - 6.0), skin.accent);
        let head = Path::new(|b| {
            b.move_to(Point::new(px - 6.0, 2.0));
            b.line_to(Point::new(px + 7.0, 2.0));
            b.line_to(Point::new(px + 7.0, 10.0));
            b.line_to(Point::new(px + 0.5, 16.0));
            b.line_to(Point::new(px - 6.0, 10.0));
            b.close();
        });
        frame.fill(&head, skin.accent);
    }
}

/// A small timecode label on the ruler, kept inside the timeline.
#[allow(clippy::too_many_arguments)]
fn time_badge(frame: &mut Frame, skin: Skin, x: f32, y: f32, label: &str, bg: Color, fg: Color, width: f32) {
    let w = label.chars().count() as f32 * 6.4 + 12.0;
    let bx = (x - w / 2.0).clamp(0.0, (width - w).max(0.0));
    frame.fill(&Path::rounded_rectangle(Point::new(bx, y), Size::new(w, 18.0), 4.0.into()), bg);
    frame.fill_text(canvas::Text {
        content: label.to_string(),
        position: Point::new(bx + 6.0, y + 3.0),
        color: fg,
        size: 11.0.into(),
        font: skin.mono(),
        ..canvas::Text::default()
    });
}

/// A control with a tooltip: what it does, and its key.
fn tip<'a>(skin: Skin, control: El<'a>, what: &'a str, key: &'a str) -> El<'a> {
    let body = row![
        text(what).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)),
        container(text(key).size(skin.type_size(Type::Caption) - 0.5).font(skin.mono())).padding([1, 6]).style(skin.raised()),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    tooltip(control, container(body).padding([6, 10]).style(skin.popover()), tooltip::Position::Top).gap(6).into()
}

/// A little space between groups of toolbar buttons.
fn toolbar_gap<'a>(skin: Skin) -> El<'a> {
    container(container(space::vertical().height(18)).width(1).style(skin.fill(skin.hairline(), 0.0))).padding([0, 4]).into()
}

/// Mirrored peak bars across a block. `source_at` maps a pixel offset in
/// the block to a source time.
#[allow(clippy::too_many_arguments)]
fn draw_wave(frame: &mut Frame, wave: &[f32], x0: f32, w: f32, y: f32, h: f32, source_at: impl Fn(f32) -> f64, color: Color) {
    if wave.is_empty() {
        return;
    }
    let mid = y + h / 2.0;
    let half = h / 2.0 - 3.0;
    let path = Path::new(|b| {
        let mut px = 1.0;
        while px < w - 1.0 {
            let t = source_at(px);
            let i = ((t * WAVE_RATE as f64) as usize).min(wave.len() - 1);
            let j = (i + 1).min(wave.len() - 1);
            let v = wave[i].max(wave[j]);
            // Loudness reads better on a gentle curve than linearly.
            let a = (v.sqrt() * half).max(0.5);
            b.rectangle(Point::new(x0 + px, mid - a), Size::new(1.4, a * 2.0));
            px += 2.5;
        }
    });
    frame.fill(&path, color);
}

fn lane_color(skin: Skin, k: usize) -> Color {
    match k % 4 {
        0 => skin.accent,
        1 => mix(skin.accent, skin.warning, 0.55),
        2 => skin.success,
        _ => skin.accent_alt,
    }
}

/// Tick spacing that leaves at least ~90 px between labels.
fn ruler_step(pps: f32) -> f64 {
    [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0].into_iter().find(|&s| s as f32 * pps >= 90.0).unwrap_or(600.0)
}

fn fmt_ruler(t: f64, step: f64) -> String {
    let m = (t / 60.0).floor() as u64;
    let s = t - m as f64 * 60.0;
    if step < 1.0 { format!("{m}:{s:04.1}") } else { format!("{m}:{:02}", s.round() as u64) }
}

/// m:ss.ff
pub fn fmt_tc(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    format!("{}:{:05.2}", m as u64, t - m * 60.0)
}

fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    if t < 60.0 {
        format!("{t:.1} s")
    } else {
        let m = (t / 60.0).floor();
        format!("{}:{:02}", m as u64, (t - m * 60.0).round() as u64)
    }
}

fn speed_label(s: f64) -> String {
    match s {
        x if (x - 0.25).abs() < 1e-6 => "¼×".into(),
        x if (x - 0.5).abs() < 1e-6 => "½×".into(),
        x if (x - 0.75).abs() < 1e-6 => "¾×".into(),
        x if (x - x.round()).abs() < 1e-6 => format!("{}×", x as u32),
        x => format!("{x:.2}×").replace(".50×", ".5×"),
    }
}
