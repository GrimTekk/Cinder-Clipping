//! The Editor: a viewer with transport, an inspector for the selected clip
//! or the export, and a multi-lane timeline (video, one lane per audio track,
//! music) drawn on a canvas.

use super::{button, card, divider, empty_state, icon, icon_button, overline, page_header, segmented_wide, subtitle, switch, El, Kind, Size as BtnSize, COMPACT_BELOW};
use crate::app::{Cinder, Message};
use crate::editor::{Place, EdMsg, EditorState, ExportSet, Panel, TextSet, Track, WAVE_RATE};
use crate::icons::Icon;
use crate::style::{mix, Skin, Type};
use crate::widgets::pressable;
use cinder_core::config::Container;
use cinder_core::pieces::PieceView;
use cinder_core::timeline::{AudioMode, BlurQuality, ExportCodec, ExportPreset, ExportQuality, Resolution, Timeline, TransitionKind, TransitionSpan, TRANSITION_LEN, MAX_SPEED, MIN_SPEED, SPEED_STEPS};
use cinder_engine::media::render;
use iced::font::Weight;
use iced::mouse;
use iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Path, Stroke};
use super::menu::MenuTarget;
use iced::widget::{column, container, row, scrollable, slider, space, stack, text, Column, Row};
use iced::{Alignment, Color, Length, Point, Rectangle, Renderer, Size, Theme};

const RULER_H: f32 = 26.0;
const VIDEO_H: f32 = 64.0;
const AUDIO_H: f32 = 34.0;
const MUSIC_H: f32 = 40.0;
/// The timeline's own scrollbar, under the lanes.
const SCROLL_H: f32 = 10.0;
/// One row of texts; more when they overlap.
const TEXT_H: f32 = 24.0;
const LANE_GAP: f32 = 4.0;
const HEADER_W: f32 = 132.0;
/// What a header holds besides the name: its icon, the marks and padding.
const HEADER_PAD: f32 = 46.0;
/// Room for a muted or soloed mark.
const MARK_W: f32 = 17.0;
/// The widest the lane headers grow for long track names.
const HEADER_MAX: f32 = 230.0;

/// Lane headers wide enough for the longest track name, within limits.
fn header_width(tl: &cinder_core::timeline::Timeline) -> f32 {
    let longest = tl.shown_lanes().into_iter().map(|i| tl.lanes[i].title().chars().count() as f32 * 6.8 + marks_width(&tl.lanes[i])).fold(0.0, f32::max);
    (HEADER_PAD + longest).clamp(HEADER_W, HEADER_MAX)
}

fn marks_width(l: &cinder_core::timeline::Lane) -> f32 {
    MARK_W * (l.muted as u8 + l.solo as u8) as f32
}

/// `s`, cut to `max` letters with an ellipsis when it is longer.
pub(crate) fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}
/// Pixels within which drags snap to cuts and the playhead.
const SNAP_PX: f32 = 8.0;
/// Pixels from a clip edge that grab the edge instead of the clip.
const EDGE_PX: f32 = 7.0;
/// Transitions lie along the bottom of the video lane, so that the clips'
/// edges above them can still be trimmed.
const JOIN_H: f32 = 20.0;
/// The narrowest they are drawn, to stay easy to grab.
const JOIN_MIN: f32 = 20.0;
/// The + on a cut: its size, and how near the pointer brings it up.
const PLUS_R: f32 = 9.0;
const PLUS_NEAR: f32 = 34.0;

fn once(m: EdMsg) -> EdMsg {
    EdMsg::Once(Box::new(m))
}

fn ed(m: EdMsg) -> Message {
    Message::Ed(m)
}

/// Width of the page content area.
fn content_width(app: &Cinder) -> f32 {
    let sidebar = if app.window_width < COMPACT_BELOW { 76.0 } else { 232.0 };
    (app.window_width - sidebar - app.skin.sp(3.5) - app.skin.gutter()).max(320.0)
}

/// Whether the options go beside the picture, and how wide they are there.
fn beside(app: &Cinder) -> bool {
    content_width(app) >= 880.0
}

/// As wide as they go, unless dragged narrower; the picture always keeps
/// the larger share.
pub fn panel_width(app: &Cinder) -> f32 {
    use crate::editor::{PANEL_MAX, PANEL_MIN};
    app.editor.panel_w.unwrap_or(PANEL_MAX).clamp(PANEL_MIN, PANEL_MAX).min(content_width(app) * 0.42)
}

/// The row of buttons under the picture.
const TRANSPORT_H: f32 = 40.0;

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;

    let sub = if tl.clips.is_empty() {
        "Cut, stitch and speed-ramp your captures, then save".to_string()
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
        tip(skin, button(skin, Kind::Ghost, Some(Icon::Trash2), "Clear", (!tl.is_empty() && !e.saving_over()).then_some(Message::AskClearEdit), BtnSize::Md), "Empty the timeline and start over", ""),
        tip(skin, button(skin, Kind::Primary, Some(Icon::Check), "Save", (!exporting && !tl.clips.is_empty()).then_some(ed(EdMsg::SaveOpen)), BtnSize::Md), "As a new clip, or over this one", "Ctrl S"),
    ];
    let header = page_header(skin, "Editor", subtitle(skin, sub), actions);

    let mut page = Column::new().spacing(skin.sp(2.0)).push(header);
    // What comes and goes above the picture unfolds, with the gap under it.
    let gap = || space::vertical().height(skin.sp(2.0));
    let saving = e.export.shown(app.now);
    let saving_t = saving.as_ref().map_or(0.0, |s| s.t);
    let mut above = Column::new();
    if let Some(s) = &saving {
        above = above.push(crate::transitions::inert(crate::transitions::fold(column![export_banner(skin, s.it), gap()], s.t), s.leaving));
    }

    if tl.is_empty() {
        let actions = row![
            button(skin, Kind::Primary, Some(Icon::Plus), "Add from Library", Some(ed(EdMsg::ToggleAddMenu)), BtnSize::Md),
            button(skin, Kind::Secondary, Some(Icon::Upload), "Import a file", Some(ed(EdMsg::Import)), BtnSize::Md),
        ]
        .spacing(8);
        page = page.push(above.push(card(
            skin,
            empty_state(
                skin,
                Icon::Clapperboard,
                "Start an edit",
                "Add captures from your Library or import any video or audio file. You can also drop files onto the window.",
                Some(actions.into()),
            ),
        )));
        page = page.push(add_strip(app, true));
        return crate::transitions::reveal(skin.page(page).height(Length::Fill), app.anim_progress(crate::app::Anim::EditorCleared), 8.0, skin.bg).into();
    }
    let adding = app.drawer_progress(crate::app::Drawer::AddClip);
    if adding > 0.0 {
        above = above.push(crate::transitions::fold(column![add_strip(app, false), gap()], adding));
    }

    // Size the viewer so the timeline stays in view and the page is filled,
    // short of a frame that is mostly bars.
    let width = content_width(app);
    let lanes_h = lanes_height(tl);
    let timeline_card_h = lanes_h + 40.0 + skin.sp(2.25) * 2.0 + skin.sp(1.5);
    let fixed = skin.sp(3.0) * 2.0 + 80.0 + skin.sp(2.0) * 3.0 + 150.0 * adding + 84.0 * saving_t;
    let side = beside(app);
    let panel_w = panel_width(app);
    let viewer_w = if side { width - panel_w - skin.sp(2.0) } else { width } - skin.sp(2.25) * 2.0;
    let viewer_h = (app.window_height - fixed - timeline_card_h - 8.0 - skin.sp(2.25) * 2.0).clamp(160.0, (viewer_w * 0.75).max(160.0));

    let viewer = viewer(app, viewer_h);
    let inspector = inspector(app);
    let top: El<'_> = if side {
        // Between the picture and the panel: a handle to drag the panel
        // wider or narrower.
        let dragging = app.editor.panel_drag.is_some();
        let grip = container(container(space::vertical().height(36)).width(4).style(skin.fill(if dragging { skin.accent } else { skin.wash(0.18) }, 2.0))).center_y(Length::Fill).center_x(skin.sp(2.0));
        let grip = iced::widget::mouse_area(grip).on_press(ed(EdMsg::PanelGrab)).interaction(iced::mouse::Interaction::ResizingHorizontally);
        row![container(viewer).width(Length::Fill), grip, container(inspector).width(panel_w).height(viewer_h + skin.sp(1.0) + TRANSPORT_H + skin.sp(2.25) * 2.0)].height(Length::Shrink).into()
    } else {
        column![viewer, container(inspector).height(360)].spacing(skin.sp(2.0)).into()
    };
    page = page.push(above.push(top)).push(timeline(app, width - skin.sp(2.25) * 2.0));
    skin.page(page).height(Length::Fill).into()
}

fn export_banner(skin: Skin, job: &crate::editor::ExportJob) -> El<'_> {
    let progress = job.progress;
    let name = job.output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    card(
        skin,
        row![
            icon(Icon::Download, 18.0, skin.accent),
            column![
                row![
                    text(if job.over { format!("Saving over {name}. Editing goes on when it is done.") } else { format!("Saving {name}") }).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(Length::Fill),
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
            let tile = pressable(container(tile).clip(true)).on_press(ed(EdMsg::Add(item.path.clone()))).padding(6).speed(skin.motion).style(skin.tile_i());
            super::menu::with_menu(tile, super::menu::MenuTarget::EditorSource(item.path.clone()))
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
            .direction(scrollable::Direction::Horizontal(Skin::scrollbar()))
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
        Some(f) => crate::video::surface(crate::video::Surface::EditorViewer, f.clone(), crate::video::Look { radius: skin.r_sm(), boxed: true, ..Default::default() }),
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
    let mut layers = stack![picture];
    // The keystroke overlay, exactly as the export will burn it in.
    if let Some(keys) = super::overlay::editor_layer(app) {
        layers = layers.push(keys);
    }
    if let Some(texts) = crate::titles::layer(skin, e) {
        layers = layers.push(texts);
    }
    // In the shape of the picture that is saved, so there are no bars.
    let (w, tall) = tl.output_size();
    let aspect = if tl.clips.is_empty() { 16.0 / 9.0 } else { w as f32 / tall.max(1) as f32 };
    let screen = container(layers.push(overlay)).width(Length::Fill).height(Length::Fill).clip(true).style(skin.media(skin.r_sm()));
    let screen = container(crate::pictures::framed(screen, aspect)).width(Length::Fill).height(h);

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
    .height(TRANSPORT_H);
    card(skin, column![screen, transport].spacing(skin.sp(1.0)))
}

/// Preview sound: mute, and how loud it plays. Exports are not affected.
fn listen_control(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let prefs = &app.config.editor;
    let silent = prefs.preview_muted || prefs.preview_volume <= 0.001;
    let level = if prefs.preview_muted { 0.0 } else { prefs.preview_volume };
    row![
        tip(skin, icon_button(skin, if silent { Icon::VolumeX } else { Icon::Volume2 }, Some(ed(EdMsg::ToggleListen))), if prefs.preview_muted { "Unmute preview" } else { "Mute preview" }, if app.editor.track.is_none() && app.editor.selected_pieces().is_empty() { "M" } else { "" }),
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
    let tabs = segmented_wide(skin, &[(Panel::Clip, if e.track.is_some() { "Track" } else if e.selected.is_some_and(|id| e.timeline.text(id).is_some()) { "Text" } else if e.selected.is_some_and(|id| e.timeline.piece(id).is_some()) { "Sound" } else { "Clip" }), (Panel::Audio, "Audio")], e.panel, |p| ed(EdMsg::Panel(p)));
    let body = match e.panel {
        Panel::Clip => clip_panel(app),
        Panel::Audio => audio_panel(app),
    };
    container(
        column![
            container(tabs).width(Length::Fill),
            crate::transitions::reveal(
                scrollable(container(body).padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()).height(Length::Fill),
                app.anim_progress(crate::app::Anim::EditorPanel),
                6.0,
                skin.surface,
            ),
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

fn clip_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    if let Some(t) = e.track {
        return track_panel(app, t);
    }
    if e.selected_count() > 1 {
        return selection_panel(app);
    }
    let Some(id) = e.selected else {
        return column![
            text("Nothing selected").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text("Click a clip on the timeline to edit it, or a sound under it to edit only that track. A track's name opens its mix.")
                .size(skin.type_size(Type::Body) - 0.5)
                .style(skin.muted_text()),
            whole_edit(app),
            divider(skin),
            overline(skin, "Shortcuts"),
            shortcut(skin, "Space / K", "Play or pause"),
            shortcut(skin, "J / L", "Back / forward one second"),
            shortcut(skin, "S", "Split what is selected, else the clip"),
            shortcut(skin, "Q / W", "Trim start / end to the playhead"),
            shortcut(skin, "T", "Add text at the playhead"),
            shortcut(skin, "+ on a cut", "Add a transition there"),
            shortcut(skin, "Del / Backspace", "Remove what is selected"),
            shortcut(skin, "Ctrl click", "Add a clip to the selection"),
            shortcut(skin, "Shift click", "Select a run of clips"),
            shortcut(skin, "Ctrl A / Esc", "Select all / none"),
            shortcut(skin, "Ctrl S", "Save the edit"),
            shortcut(skin, "M", "Mute the selected sound or track"),
            shortcut(skin, "Shift M", "Solo the selected track"),
            shortcut(skin, "Double-click", "Rename a track"),
            shortcut(skin, "Ctrl D", "Duplicate"),
            shortcut(skin, "← → or , .", "Step one frame"),
            shortcut(skin, "Shift ← →", "Jump between cuts"),
            shortcut(skin, "Ctrl Z", "Undo"),
            shortcut(skin, "Ctrl wheel, + − 0", "Zoom the timeline (0 fits it)"),
            shortcut(skin, "Wheel, Shift wheel", "Scroll a zoomed timeline"),
            shortcut(skin, "Right-click", "Actions for a clip or track"),
        ]
        .spacing(skin.sp(1.0))
        .into();
    };

    if let Some(i) = tl.index_of(id) {
        let c = &tl.clips[i];
        let speed_row = Row::with_children(SPEED_STEPS.iter().map(|&s| {
            pressable(text(speed_label(s)).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
                .on_press(ed(once(EdMsg::Speed(s))))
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
        use super::{group, hue};
        return column![
            column![
                text(c.name()).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
                text(format!("Clip {} of {} · plays {}", i + 1, tl.clips.len(), fmt_time(c.duration()))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2),
            group(
                skin,
                Icon::Scissors,
                hue::YELLOW,
                "Cut",
                column![
                    row![
                        tip(skin, button(skin, Kind::Secondary, Some(Icon::Scissors), "Split", Some(ed(EdMsg::Split)), BtnSize::Sm), "Cut the clip at the playhead", "S"),
                        tip(skin, button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Duplicate", Some(ed(EdMsg::Duplicate)), BtnSize::Sm), "Copy it right after itself", "Ctrl D"),
                    ]
                    .spacing(6),
                    row![
                        tip(skin, button(skin, Kind::Quiet, Some(Icon::StepBack), "Trim start", Some(ed(EdMsg::TrimStartToPlayhead)), BtnSize::Sm), "Cut everything before the playhead", "Q"),
                        tip(skin, button(skin, Kind::Quiet, Some(Icon::StepForward), "Trim end", Some(ed(EdMsg::TrimEndToPlayhead)), BtnSize::Sm), "Cut everything after the playhead", "W"),
                    ]
                    .spacing(6),
                ]
                .spacing(6),
            ),
            group(skin, Icon::FastForward, hue::ORANGE, "Speed", column![speed_row, fine].spacing(skin.sp(1.0))),
            group(
                skin,
                Icon::Info,
                hue::PURPLE,
                "Source",
                column![kv(skin, "Used", format!("{} – {}", fmt_tc(c.in_s), fmt_tc(c.out_s))), kv(skin, "Picture", format!("{}×{} · {:.0} fps", c.width, c.height, c.fps)), kv(skin, "Sound", format!("{} tracks", c.audio_tracks))].spacing(4),
            ),
            row![space::horizontal(), button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm)],
            whole_edit(app),
        ]
        .spacing(skin.sp(1.25))
        .into();
    }

    if let Some(m) = tl.music.iter().find(|m| m.id == id) {
        let mid = m.id;
        use super::{group, hue};
        return column![
            column![
                text(m.name()).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
                text(format!("Music · starts at {} · plays {}", fmt_tc(m.at), fmt_time(m.duration()))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            ]
            .spacing(2),
            group(
                skin,
                Icon::Volume2,
                hue::GREEN,
                "Volume",
                row![
                    slider(-40.0..=12.0, m.gain_db, move |g| ed(EdMsg::MusicGain(mid, g))).step(0.5_f32).style(skin.slider()).width(Length::Fill),
                    text(format!("{:+.1} dB", m.gain_db)).size(skin.type_size(Type::Label)).font(skin.mono()).width(70),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ),
            text("Drag it along the music lane to move it, or its ends to trim it.").size(skin.type_size(Type::Caption)).style(skin.faint_text()),
            row![space::horizontal(), button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm)],
        ]
        .spacing(skin.sp(1.25))
        .into();
    }
    if let Some(t) = tl.text(id) {
        return text_panel(app, t);
    }
    if tl.transition(id).is_some() {
        return transition_panel(app, id);
    }
    if let Some(p) = tl.piece(id) {
        return piece_panel(app, &p);
    }
    text("That clip is gone.").style(skin.muted_text()).into()
}

/// Colours texts come in.
const TEXT_COLORS: [u32; 10] = [0xFFFFFF, 0x111111, 0xFFD84D, 0xFF8A3D, 0xFF4D4D, 0xFF5CA8, 0xB07CFF, 0x4DA3FF, 0x3DDCC4, 0x6BE04B];

/// A selected text: its words, look and place.
fn text_panel<'a>(app: &'a Cinder, t: &'a cinder_core::timeline::TextItem) -> El<'a> {
    use super::{group, hue};
    let skin = app.skin;
    let e = &app.editor;
    let words: El<'a> = match &e.typing {
        Some(y) => iced::widget::text_editor(&y.content)
            .id(iced::widget::Id::new("text-words"))
            .placeholder("Type something")
            .on_action(|a| ed(EdMsg::Typed(a)))
            .min_height(64)
            .padding([8, 10])
            .size(skin.type_size(Type::Body))
            .font(skin.font())
            .style(skin.area_input())
            .into(),
        None => space::vertical().height(64).into(),
    };
    let mut col = column![
        column![
            text("Text").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text(format!("{} – {} · shows for {}", fmt_tc(t.at), fmt_tc(t.end()), fmt_time(t.len))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2),
        words,
    ]
    .spacing(skin.sp(1.25));
    if let Some(y) = e.typing.as_ref().filter(|y| !y.odd.is_empty()) {
        col = col.push(text(format!("{} shows here but is left out of exports: no font has it as a shape.", y.odd)).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
    }
    if t.at >= e.timeline.duration() - 1e-6 {
        col = col.push(text("It starts after the video ends, so it never shows. Drag it back on the timeline.").size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
    } else if !t.shows_at(e.playhead) {
        col = col.push(
            row![
                text("Not on screen at the playhead.").size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill),
                button(skin, Kind::Quiet, None, "Go to it", Some(ed(EdMsg::Seek(t.at))), BtnSize::Sm),
            ]
            .align_y(Alignment::Center),
        );
    }
    col.push(text_style(app, t))
        .push(group(
            skin,
            Icon::Move,
            hue::BLUE,
            "Place",
            column![
                row![place_button(skin, "Top", 0.1), place_button(skin, "Middle", 0.5), place_button(skin, "Bottom", 0.88)].spacing(6),
                text("Or drag it on the picture; its corners resize it.").size(skin.type_size(Type::Caption)).style(skin.faint_text()),
            ]
            .spacing(skin.sp(0.75)),
        ))
        .push(
            row![
                tip(skin, button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Duplicate", Some(ed(EdMsg::Duplicate)), BtnSize::Sm), "Copy it right after itself", "Ctrl D"),
                space::horizontal(),
                button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm),
            ]
            .align_y(Alignment::Center),
        )
        .into()
}

/// A selected piece of sound: one track's, under one clip.
fn piece_panel<'a>(app: &'a Cinder, p: &PieceView) -> El<'a> {
    use super::{group, hue};
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let name = tl.lanes.get(p.lane).map_or("Sound", |l| l.title());
    let i = tl.index_of(p.clip).unwrap_or(0);
    let cut = e.can_cut().then_some(());
    let edited = tl.clips.get(i).is_some_and(|c| c.pieces.contains_key(&p.lane));
    column![
        column![
            text(name).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
            text(format!("Sound of clip {} · {} – {}", i + 1, fmt_tc(p.start), fmt_tc(p.end))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2),
        group(
            skin,
            Icon::Scissors,
            hue::YELLOW,
            "Cut this track only",
            row![
                tip(skin, button(skin, Kind::Secondary, Some(Icon::Scissors), "Split", cut.map(|_| ed(EdMsg::Split)), BtnSize::Sm), "At the playhead; the rest stays whole", "S"),
                tip(skin, button(skin, Kind::Quiet, Some(Icon::StepBack), "Start", cut.map(|_| ed(EdMsg::TrimStartToPlayhead)), BtnSize::Sm), "Trim the start to the playhead", "Q"),
                tip(skin, button(skin, Kind::Quiet, Some(Icon::StepForward), "End", cut.map(|_| ed(EdMsg::TrimEndToPlayhead)), BtnSize::Sm), "Trim the end to the playhead", "W"),
            ]
            .spacing(6)
            .wrap(),
        ),
        piece_mix(app, p),
        row![
            tip(skin, button(skin, Kind::Quiet, Some(Icon::Undo2), "Restore", edited.then(|| ed(EdMsg::RestoreSound(p.clip, p.lane))), BtnSize::Sm), "This track under this clip, as it was recorded", ""),
            button(skin, Kind::Quiet, Some(Icon::Film), "Select clip", Some(ed(EdMsg::Select(Some(p.clip)))), BtnSize::Sm),
            space::horizontal(),
            tip(skin, button(skin, Kind::Danger, Some(Icon::Trash2), "", Some(ed(EdMsg::Delete)), BtnSize::Sm), "Remove; leaves silence", "Del"),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    ]
    .spacing(skin.sp(1.25))
    .into()
}

/// Volume, mute and fades of every selected piece of sound; `p` is the one
/// they are read from.
fn piece_mix<'a>(app: &'a Cinder, p: &PieceView) -> El<'a> {
    use super::{group, hue};
    let skin = app.skin;
    let longest = ((p.end - p.start) as f32).clamp(0.1, cinder_core::pieces::MAX_FADE as f32);
    let fade = |s: f64| if s < 0.01 { "Off".to_string() } else { format!("{s:.2} s") };
    group(
        skin,
        Icon::Volume2,
        hue::GREEN,
        "Sound",
        column![
            fader(skin, "Volume", -40.0..=12.0, p.gain_db, 0.5, format!("{:+.1} dB", p.gain_db), |g| ed(EdMsg::PieceGain(g))),
            fader(skin, "Fade in", 0.0..=longest, p.fade_in as f32, 0.05, fade(p.fade_in), |v| ed(EdMsg::PieceFade(true, v as f64))),
            fader(skin, "Fade out", 0.0..=longest, p.fade_out as f32, 0.05, fade(p.fade_out), |v| ed(EdMsg::PieceFade(false, v as f64))),
            row![
                tip(skin, button(skin, if p.muted { Kind::Primary } else { Kind::Secondary }, Some(if p.muted { Icon::VolumeX } else { Icon::Volume2 }), if p.muted { "Unmute" } else { "Mute" }, Some(ed(EdMsg::PieceMute)), BtnSize::Sm), "Only here, not the whole track", "M"),
                button(skin, Kind::Quiet, Some(Icon::Undo2), "Reset", (p.muted || p.gain_db.abs() > 0.01 || p.fade_in + p.fade_out > 1e-6).then_some(ed(EdMsg::PieceReset)), BtnSize::Sm),
            ]
            .spacing(6),
        ]
        .spacing(skin.sp(0.75)),
    )
}

/// A selected transition: its kind and length.
fn transition_panel(app: &Cinder, id: u64) -> El<'_> {
    use super::{group, hue};
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let note = |s: &'static str| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let remove = row![space::horizontal(), button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm)];
    let Some(s) = tl.transitions().into_iter().find(|s| s.id == id) else {
        return column![text("Transition").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)), note("Its clips have no room for it now."), remove].spacing(skin.sp(1.25)).into();
    };
    let (from, to) = (&tl.clips[s.index - 1], &tl.clips[s.index]);
    let mut col = column![
        column![
            text("Transition").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text(format!("Between clips {} and {}, at {}", s.index, s.index + 1, fmt_tc(s.cut))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2),
        transition_style(app, &s),
    ]
    .spacing(skin.sp(1.25));
    // Both sides of a plain split show the same footage while they overlap.
    let seamless = from.source == to.source && (from.out_s - to.in_s).abs() < 0.02 && (from.speed - to.speed).abs() < 1e-6;
    if seamless && matches!(s.kind, TransitionKind::Crossfade | TransitionKind::Wipe) {
        col = col.push(text("The second clip carries straight on from the first, so this won't show. Trim either one, or pick another kind.").size(skin.type_size(Type::Caption)).style(Skin::colored(skin.warning)));
    } else if (from.source_duration - from.out_s) / from.speed + 0.02 < s.end - s.cut || to.in_s / to.speed + 0.02 < s.cut - s.start {
        col = col.push(note("A clip has no footage left past the cut, so its edge picture is held still. Trim it a little to keep it moving."));
    }
    col.push(group(skin, Icon::Move, hue::BLUE, "Place", note("Drag it along the cut to move it, or its ends to resize it. The video stays the same length.")))
        .push(remove)
        .into()
}

/// Kind and length, for every selected transition; `s` is the one they are
/// read from.
fn transition_style<'a>(app: &'a Cinder, s: &TransitionSpan) -> El<'a> {
    use super::{group, hue};
    let skin = app.skin;
    let (b, a) = app.editor.timeline.transition_room(s.id);
    let longest = (b + a).min(*TRANSITION_LEN.end()).max(TRANSITION_LEN.start() + 0.05);
    group(
        skin,
        Icon::Combine,
        hue::PINK,
        "Style",
        column![
            choices(skin, &TransitionKind::ALL.map(|k| (k, k.name())), s.kind, |k| ed(EdMsg::TransitionKind(k))),
            fader(skin, "Length", *TRANSITION_LEN.start() as f32..=longest as f32, s.len() as f32, 0.05, format!("{:.2} s", s.len()), |v| ed(EdMsg::TransitionLen(v as f64))),
        ]
        .spacing(skin.sp(1.0)),
    )
}

/// Chips to pick one of a few, wrapping when the panel is narrow.
fn choices<'a, T: Copy + PartialEq>(skin: Skin, options: &[(T, &'a str)], picked: T, on: impl Fn(T) -> Message) -> El<'a> {
    Row::with_children(options.iter().map(|&(v, name)| {
        pressable(text(name).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
            .on_press(on(v))
            .selected(v == picked)
            .padding([5.0, 10.0])
            .speed(skin.motion)
            .style(skin.chip_i())
            .into()
    }))
    .spacing(4)
    .wrap()
    .into()
}

fn place_button<'a>(skin: Skin, name: &'a str, y: f32) -> El<'a> {
    button(skin, Kind::Quiet, None, name, Some(ed(EdMsg::TextStyle(TextSet::Row(y)))), BtnSize::Sm)
}

/// Size, weight, colour and backing, for every selected text; `t` is the one
/// they are read from.
fn text_style<'a>(app: &'a Cinder, t: &cinder_core::timeline::TextItem) -> El<'a> {
    use super::{group, hue};
    use cinder_core::timeline::{TextBacking, TextWeight, TEXT_SIZES};
    let skin = app.skin;
    let set = |s: TextSet| ed(EdMsg::TextStyle(s));
    let px = t.size * app.editor.timeline.output_size().1 as f32;
    let colors = Row::with_children(TEXT_COLORS.iter().map(|&c| {
        iced::widget::button(space::horizontal())
            .width(22)
            .height(22)
            .on_press(set(TextSet::Color(c)))
            .style(skin.swatch(Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8), t.color == c))
            .into()
    }))
    .spacing(5)
    .wrap();
    group(
        skin,
        Icon::Type,
        hue::PINK,
        "Style",
        column![
            fader(skin, "Size", *TEXT_SIZES.start()..=0.3, t.size, 0.002, format!("{px:.0} px"), |v| ed(EdMsg::TextSize(v))),
            choices(skin, &[(TextWeight::Regular, "Regular"), (TextWeight::SemiBold, "Medium"), (TextWeight::Bold, "Bold")], t.weight, move |w| set(TextSet::Weight(w))),
            colors,
            choices(skin, &[(TextBacking::None, "Plain"), (TextBacking::Shadow, "Shadow"), (TextBacking::Outline, "Outline"), (TextBacking::Box, "Box")], t.backing, move |b| set(TextSet::Backing(b))),
        ]
        .spacing(skin.sp(1.0)),
    )
}

/// Several clips selected: what they add up to, and what can be done to all.
fn selection_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let clips: Vec<_> = tl.clips.iter().filter(|c| e.is_selected(c.id)).collect();
    let music = tl.music.iter().filter(|m| e.is_selected(m.id)).count();
    let length: f64 = clips.iter().map(|c| c.duration()).sum();
    let texts: Vec<_> = tl.texts.iter().filter(|t| e.is_selected(t.id)).collect();
    let joins: Vec<_> = tl.transitions().into_iter().filter(|s| e.is_selected(s.id)).collect();
    let sounds = e.selected_pieces();
    let count = |n: usize, one: &str, many: &str| (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }));
    let what = [count(clips.len(), "clip", "clips"), count(music, "music", "music"), count(texts.len(), "text", "texts"), count(joins.len(), "transition", "transitions"), count(sounds.len(), "sound", "sounds")].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let common_speed = clips.first().map(|c| c.speed).filter(|s| clips.iter().all(|c| (c.speed - s).abs() < 1e-6));
    let mut col = column![
        column![
            text(format!("{what} selected")).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text("Ctrl click adds or removes a clip, Shift click selects a run.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2),
    ]
    .spacing(skin.sp(1.25));
    if !clips.is_empty() {
        col = col.push(column![kv(skin, "Video length", fmt_time(length)), kv(skin, "Speed", common_speed.map(speed_label).unwrap_or_else(|| "Mixed".into()))].spacing(4));
        let speed_row = Row::with_children(SPEED_STEPS.iter().map(|&s| {
            pressable(text(speed_label(s)).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)))
                .on_press(ed(once(EdMsg::Speed(s))))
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
    if let Some(t) = texts.iter().find(|t| e.selected == Some(t.id)).or(texts.first()) {
        col = col.push(text_style(app, t));
    }
    if let Some(s) = joins.iter().find(|s| e.selected == Some(s.id)).or(joins.first()) {
        col = col.push(transition_style(app, s));
    }
    if let Some(p) = sounds.iter().find(|p| e.selected == Some(p.id)).or(sounds.first()) {
        col = col.push(piece_mix(app, p));
    }
    col.push(divider(skin))
        .push(
            row![
                button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Duplicate", tl.ids().any(|id| e.is_selected(id)).then_some(ed(EdMsg::Duplicate)), BtnSize::Sm),
                button(skin, Kind::Quiet, None, "Select none", Some(ed(EdMsg::Select(None))), BtnSize::Sm),
                space::horizontal(),
                button(skin, Kind::Danger, Some(Icon::Trash2), "Remove", Some(ed(EdMsg::Delete)), BtnSize::Sm),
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

/// A selected track: its mute, solo and name, and how it is mixed.
fn track_panel(app: &Cinder, track: Track) -> El<'_> {
    use super::{group, hue};
    use cinder_core::timeline::MAX_LANE_OFFSET_MS;
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let head = |name: String, about: String| -> El<'_> {
        column![
            text(name).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).wrapping(text::Wrapping::None),
            text(about).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2)
        .into()
    };
    let (lane, name, about) = match track {
        Track::Text => {
            let n = tl.texts.len();
            return column![
                head("Text".into(), format!("{n} text{} over the picture", if n == 1 { "" } else { "s" })),
                tip(skin, button(skin, Kind::Secondary, Some(Icon::Plus), "Add text", Some(ed(EdMsg::AddText)), BtnSize::Sm), "At the playhead", "T"),
            ]
            .spacing(skin.sp(1.25))
            .into();
        }
        Track::Video => {
            let n = tl.clips.len();
            return column![
                head("Video".into(), format!("{n} clip{} · {}", if n == 1 { "" } else { "s" }, fmt_time(tl.duration()))),
                tip(skin, button(skin, Kind::Secondary, Some(Icon::Film), "Select everything", Some(ed(EdMsg::SelectAll)), BtnSize::Sm), "Every clip, text and piece of music", "Ctrl A"),
            ]
            .spacing(skin.sp(1.25))
            .into();
        }
        Track::Audio(i) => {
            let Some(l) = tl.lanes.get(i) else { return text("That track is gone.").style(skin.muted_text()).into() };
            (l, l.title().to_string(), if l.label.is_some() { format!("Audio track · {} in the file", l.name) } else { "Audio track".to_string() })
        }
        Track::Music => (&tl.music_lane, "Music".to_string(), format!("Audio track · {} piece{}", tl.music.len(), if tl.music.len() == 1 { "" } else { "s" })),
    };
    let state = if lane.muted && !lane.solo {
        " · muted"
    } else if !app.editor.heard(track) {
        " · quiet, another track is soloed"
    } else {
        ""
    };
    let mut actions = row![
        tip(skin, button(skin, if lane.muted { Kind::Primary } else { Kind::Secondary }, Some(if lane.muted { Icon::VolumeX } else { Icon::Volume2 }), if lane.muted { "Unmute" } else { "Mute" }, Some(ed(EdMsg::TrackMute(track))), BtnSize::Sm), "In the preview and exports", "M"),
        tip(skin, button(skin, if lane.solo { Kind::Primary } else { Kind::Secondary }, Some(Icon::Headphones), if lane.solo { "Unsolo" } else { "Solo" }, Some(ed(EdMsg::TrackSolo(track))), BtnSize::Sm), "Only while listening here", "Shift M"),
    ]
    .spacing(6);
    if let Track::Audio(i) = track {
        actions = actions.push(tip(skin, button(skin, Kind::Quiet, Some(Icon::Pencil), "Rename", Some(ed(EdMsg::LaneRename(i))), BtnSize::Sm), "Here and in exports; the file keeps its own name", "Double-click"));
    }
    let volume = match track {
        Track::Audio(i) => fader(skin, "Volume", -40.0..=12.0, lane.gain_db, 0.5, format!("{:+.1} dB", lane.gain_db), move |g| ed(EdMsg::LaneGain(i, g))),
        _ => fader(skin, "Volume", -40.0..=12.0, lane.gain_db, 0.5, format!("{:+.1} dB", lane.gain_db), |g| ed(EdMsg::MusicLaneGain(g))),
    };
    let mut sound = column![volume].spacing(skin.sp(0.75));
    let mut col = column![head(name, format!("{about}{state}")), actions.wrap()].spacing(skin.sp(1.25));
    let Track::Audio(i) = track else {
        return col.push(group(skin, Icon::Volume2, hue::GREEN, "Sound", sound)).into();
    };
    let pan = if lane.pan.abs() < 0.01 { "Centre".to_string() } else if lane.pan < 0.0 { format!("L {:.0}", -lane.pan * 100.0) } else { format!("R {:.0}", lane.pan * 100.0) };
    let offset = if lane.offset_ms == 0 { "In sync".to_string() } else { format!("{:+} ms", lane.offset_ms) };
    let max = MAX_LANE_OFFSET_MS as f32;
    let nudge = |label: &'static str, by: i32| -> El<'_> { button(skin, Kind::Quiet, None, label, Some(ed(once(EdMsg::LaneOffset(i, lane.offset_ms + by)))), BtnSize::Sm) };
    sound = sound.push(fader(skin, "Balance", -1.0..=1.0, lane.pan, 0.01, pan, move |p| ed(EdMsg::LanePan(i, p))));
    col = col.push(group(skin, Icon::Volume2, hue::GREEN, "Sound", sound)).push(group(
        skin,
        Icon::Clock,
        hue::BLUE,
        "Sync",
        column![
            fader(skin, "Offset", -max..=max, lane.offset_ms as f32, 5.0, offset, move |v| ed(EdMsg::LaneOffset(i, v.round() as i32))),
            row![nudge("−10 ms", -10), nudge("−1 frame", -17), nudge("+1 frame", 17), nudge("+10 ms", 10)].spacing(2).wrap(),
        ]
        .spacing(skin.sp(0.75)),
    ));
    if !lane.is_neutral() {
        col = col.push(row![space::horizontal(), button(skin, Kind::Quiet, Some(Icon::Undo2), "Reset mix and sync", Some(ed(EdMsg::ResetLane(i))), BtnSize::Sm)]);
    }
    col.into()
}

/// The mixer: every track's volume side by side, heard at once while the
/// preview plays. A track's name opens the rest of its settings.
fn audio_panel(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let mut col = column![
        column![
            text("Mixer").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text("Click a track for mute, solo, balance and sync.").size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(2)
    ]
    .spacing(skin.sp(1.0));
    if tl.lanes.is_empty() && tl.music.is_empty() {
        return col.push(text("The clips on the timeline have no sound.").size(skin.type_size(Type::Body) - 0.5).style(skin.muted_text())).into();
    }
    let strip = |track: Track, name: &str, glyph: Icon, tint: Color, lane: &cinder_core::timeline::Lane, on: fn(Track, f32) -> EdMsg| -> El<'_> {
        let heard = e.heard(track);
        let title = pressable(
            row![
                container(space::horizontal().width(3)).height(16).style(skin.fill(if heard { tint } else { skin.soft(skin.muted, 0.4) }, 2.0)),
                icon(glyph, 15.0, if heard { skin.text } else { skin.muted }),
                text(ellipsize(name, 28)).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).width(Length::Fill),
                track_marks(skin, lane),
                icon(Icon::ChevronRight, 14.0, skin.muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .on_press(ed(EdMsg::SelectTrack(track)))
        .padding([5.0, 6.0])
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.row_i());
        let fade = fader(skin, "Volume", -40.0..=12.0, lane.gain_db, 0.5, format!("{:+.1} dB", lane.gain_db), move |g| ed(on(track, g)));
        let body = container(column![title, container(fade).padding([0, 6])].spacing(4)).padding(skin.sp(0.75)).width(Length::Fill).style(skin.well());
        super::menu::with_menu(body, MenuTarget::EditorTrack(track))
    };
    for i in tl.shown_lanes() {
        let l = &tl.lanes[i];
        col = col.push(strip(Track::Audio(i), l.title(), Icon::AudioLines, lane_color(skin, i), l, |t, g| match t {
            Track::Audio(i) => EdMsg::LaneGain(i, g),
            _ => EdMsg::MusicLaneGain(g),
        }));
    }
    if !tl.music.is_empty() {
        col = col.push(strip(Track::Music, "Music", Icon::Music, skin.accent_alt, &tl.music_lane, |_, g| EdMsg::MusicLaneGain(g)));
    }
    // What is not shown, and why, so no track seems to have gone missing.
    let mut notes: Vec<String> = Vec::new();
    if tl.lanes.len() > 1 && tl.lanes[0].name == cinder_core::timeline::MASTER {
        notes.push("Master is left out: exports rebuild it from these tracks.".into());
    }
    let silent: Vec<&str> = tl.lanes.iter().filter(|l| l.silent).map(|l| l.name.as_str()).collect();
    if !silent.is_empty() {
        notes.push(format!("Hidden, silent in every clip: {}.", silent.join(", ")));
    }
    for n in notes {
        col = col.push(text(n).size(skin.type_size(Type::Caption)).style(skin.faint_text()));
    }
    col.into()
}

/// Small marks for a muted or soloed track.
fn track_marks<'a>(skin: Skin, lane: &cinder_core::timeline::Lane) -> El<'a> {
    let mut r = Row::new().spacing(4);
    if lane.muted {
        r = r.push(icon(Icon::VolumeX, 13.0, skin.recording));
    }
    if lane.solo {
        r = r.push(icon(Icon::Headphones, 13.0, skin.warning));
    }
    r.into()
}

/// A labelled slider with its value, all strips' columns lined up.
fn fader<'a>(skin: Skin, name: &'a str, range: std::ops::RangeInclusive<f32>, value: f32, step: f32, shown: String, on: impl Fn(f32) -> Message + 'a) -> El<'a> {
    row![
        text(name).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(58),
        slider(range, value, on).step(step).style(skin.slider()).width(Length::Fill),
        text(shown).size(skin.type_size(Type::Caption)).font(skin.mono()).width(62).align_x(iced::alignment::Horizontal::Right),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// What is the same for every clip of the edit: the key overlay and motion
/// blur.
fn whole_edit(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let x = &tl.export;
    let set = |s: ExportSet| ed(EdMsg::Set(s));
    use super::{group, hue};
    let switch_row = |title: &'static str, about: &'static str, on: bool, f: fn(bool) -> ExportSet| -> El<'_> {
        row![
            column![text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)), text(about).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2).width(Length::Fill),
            switch(skin, on, move |v| ed(EdMsg::Set(f(v)))),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    };
    let layout = |name: &'static str| button(skin, Kind::Quiet, Some(Icon::Keyboard), name, Some(Message::OpenOverlaySettings), BtnSize::Sm);
    // Always here, so it can be found: without keys it says how to get them.
    let keys: El<'_> = if app.editor.has_keys() {
        column![switch_row("Show my keys", "Keyboard, mouse and key history in the video", x.keys, ExportSet::Keys), layout("Edit layout")].spacing(skin.sp(0.75)).into()
    } else {
        let why = if app.config.overlay.enabled { "These clips have no keys noted. New ones will, now that the overlay is on." } else { "These clips have no keys noted. Turn the overlay on, and new clips can show them." };
        column![
            row![
                text("Show my keys").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).style(skin.muted_text()).width(Length::Fill),
                super::switch_off(skin),
            ]
            .align_y(Alignment::Center),
            text(why).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            layout("Set up overlay"),
        ]
        .spacing(skin.sp(0.75))
        .into()
    };
    let more = {
        let k = render::blur_factor(tl);
        let n = render::blur_frames(tl);
        let src = tl.clips.iter().map(|c| c.fps * c.speed).fold(0.0, f64::max);
        let note = match x.motion_blur.quality {
            BlurQuality::Blend if k < 2 => format!("Footage at {:.0} fps has no extra frames to blend. Record with the Motion blur preset (240 fps), or use Interpolated.", src),
            BlurQuality::Blend => format!("Blends {n} of the {k} frames behind each output frame."),
            BlurQuality::Interpolated => format!("Makes {k} frames per output frame, then averages {n}. Slower."),
        };
        column![
            space::vertical().height(skin.sp(1.0)),
            label(skin, "Shutter angle"),
            row![
                slider(45.0..=360.0, x.motion_blur.shutter, move |v| set(ExportSet::Shutter((v / 15.0).round() * 15.0))).step(15.0_f32).style(skin.slider()).width(Length::Fill),
                text(format!("{:.0}°", x.motion_blur.shutter)).size(skin.type_size(Type::Label)).font(skin.mono()).width(44),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            segmented_wide(skin, &[(BlurQuality::Blend, "Blend frames"), (BlurQuality::Interpolated, "Interpolated")], x.motion_blur.quality, move |q| set(ExportSet::BlurQuality(q))),
            text(note).size(skin.type_size(Type::Caption)).style(Skin::colored(if x.motion_blur.quality == BlurQuality::Blend && k < 2 { skin.warning } else { skin.muted })),
        ]
        .spacing(skin.sp(1.0))
    };
    let blur = column![switch_row("Motion blur", "Blends frames for smooth motion", x.motion_blur.enabled, ExportSet::Blur), crate::transitions::fold(more, app.drawer_progress(crate::app::Drawer::Blur))];
    column![
        column![overline(skin, "Whole edit"), text("The same for every clip on the timeline.").size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(3),
        group(skin, Icon::Keyboard, hue::YELLOW, "Key overlay", keys),
        group(skin, Icon::WandSparkles, hue::PINK, "Effects", blur),
    ]
    .spacing(skin.sp(1.25))
    .into()
}

/// The Save popup: how good, and where it goes. The rest is under Advanced.
pub fn save_layer(app: &Cinder) -> Option<El<'_>> {
    use crate::transitions::fold;
    let crate::transitions::Shown { it: d, t, leaving } = app.editor.save.shown(app.now)?;
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let x = &tl.export;
    let audio_only = x.preset == ExportPreset::AudioOnly;
    let problem = crate::editor::save_problem(app);

    let presets: Vec<El<'_>> = [
        (ExportPreset::High, Icon::Sparkles, "High", "As good as it gets"),
        (ExportPreset::Balanced, Icon::Film, "Balanced", "1080p, a sensible size"),
        (ExportPreset::Small, Icon::Upload, "Small", "720p, quick to send"),
        (ExportPreset::Original, Icon::CopyPlus, "Original", "Copied, cuts less exact"),
        (ExportPreset::AudioOnly, Icon::AudioLines, "Sound only", "No picture"),
        (ExportPreset::Custom, Icon::Settings, "Custom", "Set it up yourself"),
    ]
    .into_iter()
    .map(|(p, glyph, name, about)| save_tile(skin, glyph, name, about, x.preset == p, Some(EdMsg::Preset(p))))
    .collect();
    let mut presets = presets.into_iter();
    let mut row_of = |n: usize| Row::with_children(presets.by_ref().take(n)).spacing(8);
    let presets = column![row_of(3), row_of(3)].spacing(8);

    // Only a single clip of the Library can be saved over. (With just the
    // sound picked it can't, for now, and is greyed out.)
    let single = tl.clips.iter().all(|c| c.source == tl.clips[0].source) && app.library.iter().any(|i| tl.clips.first().is_some_and(|c| c.source == i.path));
    let place = |p: Place, glyph: Icon, name: &'static str, about: &'static str, can: bool| save_tile(skin, glyph, name, about, d.place == p, can.then_some(EdMsg::SavePlace(p)));
    let mut places = Row::new().spacing(8);
    if single {
        places = places.push(place(Place::Over, Icon::RefreshCw, "Overwrite original", "The edit takes its place", crate::editor::over_target(app).is_ok()));
    }
    let places = places.push(place(Place::Cinder, Icon::Plus, "New clip in Cinder", "The original stays", true)).push(place(Place::Elsewhere, Icon::FolderOpen, "Somewhere else", "Any folder and format", true));

    // The one picked unfolds as the last one folds away.
    let p = app.anim_progress(crate::app::Anim::SavePlace);
    let mut about = Column::new();
    for of in [Place::Over, Place::Cinder, Place::Elsewhere] {
        let shows = if d.place == of { if d.was == of { 1.0 } else { p } } else if d.was == of { 1.0 - p } else { 0.0 };
        // (Always there, so what is typed in it stays.)
        about = about.push(crate::transitions::inert(fold(save_place(app, d, of), shows), d.place != of));
    }

    let how = |s: &'static str| text(s).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold)).style(skin.muted_text());
    let more = super::advanced(app, crate::app::Drawer::Save, "Sound, resolution, frame rate, codec", usize::from(x.sound.is_some()), save_advanced(app, d));
    let body = column![column![how("QUALITY"), presets].spacing(8), column![how("WHERE IT GOES"), places].spacing(8), about, more].spacing(skin.sp(2.0));
    let body = scrollable(container(body).padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll());

    let head = row![
        text("Save edit").size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).width(Length::Fill),
        icon_button(skin, Icon::X, Some(ed(EdMsg::SaveClose))),
    ]
    .align_y(Alignment::Center);
    let (w, h) = tl.output_size();
    let what = if audio_only {
        format!("M4A · {}", fmt_time(tl.duration()))
    } else if render::is_stream_copy(tl) {
        format!("{w}×{h} · {} · copied, no waiting", fmt_time(tl.duration()))
    } else {
        format!("{w}×{h} · {} fps · {}", tl.output_fps(), fmt_time(tl.duration()))
    };
    let note = match problem {
        Some(p) => text(p).style(Skin::colored(skin.warning)),
        None => text(what).style(skin.muted_text()),
    };
    let act = match d.place {
        Place::Over => "Overwrite",
        Place::Cinder => "Save",
        Place::Elsewhere => "Choose where…",
    };
    let foot = row![
        container(note.size(skin.type_size(Type::Caption))).width(Length::Fill),
        button(skin, Kind::Ghost, None, "Cancel", Some(ed(EdMsg::SaveClose)), BtnSize::Md),
        button(skin, Kind::Primary, Some(Icon::Check), act, problem.is_none().then_some(ed(EdMsg::Export)), BtnSize::Md),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let pad = skin.sp(2.5);
    let gap = skin.sp(2.0);
    // The buttons stay in sight however much is unfolded.
    let room = (app.window_height - 40.0 - 2.0 * (pad + gap) - 32.0 - skin.control_h()).max(160.0);
    let dialog = container(column![
        container(head).padding(iced::Padding { right: pad, bottom: gap, ..Default::default() }),
        container(body).max_height(room).padding(iced::Padding { right: (pad - Skin::SCROLL_ROOM).max(0.0), ..Default::default() }),
        container(foot).padding(iced::Padding { right: pad, top: gap, ..Default::default() }),
    ])
    .padding(iced::Padding { right: 0.0, ..iced::Padding::new(pad) })
    .width(620);
    Some(super::modal(skin, dialog, (t, leaving), 0.5, ed(EdMsg::SaveClose)))
}

/// One of the things to pick in the Save popup.
fn save_tile<'a>(skin: Skin, glyph: Icon, name: &'a str, about: &'a str, on: bool, msg: Option<EdMsg>) -> El<'a> {
    let can = msg.is_some();
    let ink = if can { skin.text } else { skin.faint() };
    pressable(
        row![
            icon(glyph, 17.0, if on { skin.accent } else { ink }),
            column![
                text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).style(Skin::colored(ink)).wrapping(text::Wrapping::None),
                text(about).size(skin.type_size(Type::Caption)).style(Skin::colored(if can { skin.muted } else { skin.faint() })).wrapping(text::Wrapping::None),
            ]
            .spacing(2),
        ]
        .spacing(11)
        .align_y(Alignment::Center),
    )
    .on_press_maybe(msg.map(ed))
    .selected(on)
    .padding([10.0, 12.0])
    .width(Length::FillPortion(1))
    .speed(skin.motion)
    .style(skin.status_tile_i(skin.accent))
    .into()
}

/// What there is to say about each place.
fn save_place<'a>(app: &'a Cinder, d: &'a crate::editor::SaveDraft, of: Place) -> El<'a> {
    let skin = app.skin;
    let x = &app.editor.timeline.export;
    let caption = |s: &'a str| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let title = |s: &'static str| text(s).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold)).style(skin.muted_text());
    match of {
        Place::Over => {
            let name = app.editor.timeline.clips.first().map(|c| crate::library::file_name(&c.source)).unwrap_or_default();
            container(column![text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)), caption("The original goes to the trash, so you can still get it back. The Editor then goes on from the saved clip.")].spacing(4))
                .padding(skin.sp(1.5))
                .width(Length::Fill)
                .style(skin.well())
                .into()
        }
        Place::Cinder => {
            use super::dropdown::Mark;
            let name = iced::widget::text_input("Name of the clip", &d.name)
                .id(iced::widget::Id::new("save-name"))
                .on_input(|s| ed(EdMsg::SaveName(s)))
                .on_submit(ed(EdMsg::Export))
                .padding([8, 12])
                .size(skin.type_size(Type::Body))
                .style(skin.input());
            let making = d.new_folder.is_some();
            let mut choices = super::library::folder_choices(app, |f| ed(EdMsg::SaveFolder(f)));
            let at = if making { Some(choices.len()) } else { d.folder.as_ref().map_or(Some(0), |f| choices.iter().position(|(_, l, _)| l == f)) };
            choices.push((Some(Mark::Icon(Icon::FolderPlus, skin.muted)), "New folder…".into(), ed(EdMsg::SaveNewFolder(Some(String::new())))));
            let (mark, shown) = match &d.folder {
                _ if making => (Mark::Icon(Icon::FolderPlus, skin.accent), "New folder".to_string()),
                Some(f) => (super::library::folder_mark(app, f), f.clone()),
                None => (Mark::Icon(Icon::Folder, skin.muted), "No folder".into()),
            };
            let new = iced::widget::text_input("Name of the new folder", d.new_folder.as_deref().unwrap_or(""))
                .id(iced::widget::Id::new("save-folder"))
                .on_input(|s| ed(EdMsg::SaveNewFolder(Some(s))))
                .on_submit(ed(EdMsg::Export))
                .padding([8, 12])
                .size(skin.type_size(Type::Body))
                .style(skin.input());
            column![
                row![column![title("NAME"), name].spacing(6).width(Length::Fill), column![title("FOLDER"), super::dropdown::marked(skin, Some(mark), shown, choices, at)].spacing(6)].spacing(12),
                crate::transitions::inert(crate::transitions::fold(container(new).padding(iced::Padding { top: 8.0, ..Default::default() }), app.drawer_progress(crate::app::Drawer::SaveFolder)), !making),
            ]
            .into()
        }
        Place::Elsewhere => {
            let format: El<'a> = if x.preset == ExportPreset::AudioOnly {
                text("M4A, a sound file").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).into()
            } else {
                let now = if x.container == Container::Mkv { (Container::Mkv, false) } else { (Container::Mp4, d.mov) };
                segmented_wide(skin, &[((Container::Mp4, false), "MP4"), ((Container::Mkv, false), "MKV"), ((Container::Mp4, true), "MOV")], now, |(c, mov)| ed(EdMsg::SaveFormat(c, mov)))
            };
            column![title("FORMAT"), format, caption("You choose the folder and the name next.")].spacing(6).into()
        }
    }
}

/// The rest of the settings, for those who want them.
fn save_advanced<'a>(app: &'a Cinder, d: &'a crate::editor::SaveDraft) -> El<'a> {
    let skin = app.skin;
    let tl = &app.editor.timeline;
    let x = &tl.export;
    let set = |s: ExportSet| ed(EdMsg::Set(s));
    let caption = |s: String| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let mut modes: Vec<(Option<AudioMode>, &str)> = vec![(None, "Automatic")];
    modes.extend(AudioMode::ALL.iter().map(|m| (Some(*m), m.label())));
    let about = match x.sound {
        Some(m) => m.description().to_string(),
        None => {
            let (m, why) = tl.suited_audio();
            format!("{}: {why}", m.label())
        }
    };
    let sound = column![label(skin, "Sound tracks"), segmented_wide(skin, &modes, x.sound, move |a| set(ExportSet::Audio(a))), caption(about)].spacing(skin.sp(0.75));
    if x.preset == ExportPreset::AudioOnly {
        return sound.into();
    }
    let res: Vec<(Resolution, &str)> = Resolution::ALL.iter().filter(|r| **r != Resolution::P1440).map(|r| (*r, r.label())).collect();
    let fps = [(None, "Source"), (Some(30), "30"), (Some(60), "60"), (Some(120), "120")];
    let codecs: Vec<(ExportCodec, &str)> = ExportCodec::ALL.iter().map(|c| (*c, c.label())).collect();
    let quals: Vec<(ExportQuality, &str)> = ExportQuality::ALL.iter().map(|q| (*q, q.label())).collect();
    let mut picture = column![
        label(skin, "Resolution"),
        segmented_wide(skin, &res, x.resolution, move |r| set(ExportSet::Resolution(r))),
        label(skin, "Frame rate"),
        segmented_wide(skin, &fps, x.fps, move |f| set(ExportSet::Fps(f))),
        label(skin, "Codec and quality"),
        segmented_wide(skin, &codecs, x.codec, move |c| set(ExportSet::Codec(c))),
        segmented_wide(skin, &quals, x.quality, move |q| set(ExportSet::Quality(q))),
    ]
    .spacing(skin.sp(0.75));
    // (Somewhere else it is picked above; over a clip it stays what it was.)
    if d.place == Place::Cinder {
        picture = picture.push(label(skin, "Format")).push(segmented_wide(skin, &[(Container::Mp4, "MP4"), (Container::Mkv, "MKV")], x.container, move |c| set(ExportSet::Container(c))));
    }
    if x.preset == ExportPreset::Original && !render::is_stream_copy(tl) {
        picture = picture.push(caption("This edit is more than cuts, so it can't be copied as it is. It is encoded at high quality instead.".into()));
    }
    column![sound, picture].spacing(skin.sp(1.5)).into()
}

// ---- timeline --------------------------------------------------------------------

/// Height of the text track; none while there are no texts.
fn text_height(tl: &Timeline) -> Option<f32> {
    (!tl.texts.is_empty()).then(|| tl.text_rows().1 as f32 * (TEXT_H + 2.0) - 2.0)
}

fn lanes_height(tl: &Timeline) -> f32 {
    text_height(tl).map_or(0.0, |h| h + LANE_GAP) + RULER_H + LANE_GAP + VIDEO_H + tl.shown_lanes().len() as f32 * (AUDIO_H + LANE_GAP) + LANE_GAP + MUSIC_H + LANE_GAP + SCROLL_H
}

fn timeline(app: &Cinder, inner_w: f32) -> El<'_> {
    let skin = app.skin;
    let e = &app.editor;
    let tl = &e.timeline;
    let has_sel = e.selected_count() > 0;
    let can_dup = tl.ids().any(|id| e.is_selected(id));
    let n = e.selected_count();
    let (dup_tip, del_tip) = if n > 1 { ("Duplicate the selected clips", "Remove the selected clips") } else { ("Duplicate the selected clip", "Remove the selected clip") };

    // The lanes are exactly as wide as the screen; zooming changes what
    // they show, never their size (see `Lanes`).
    let header_w = header_width(tl);
    let view_w = (inner_w - header_w - skin.sp(1.0)).max(200.0);
    e.view_w.set(view_w);
    let max_zoom = e.max_zoom();

    // Editing tools, grouped: cut, then clip actions, then view controls.
    let on_clip = tl.locate(e.playhead).is_some();
    // With sound, music or text selected, only that is cut.
    let can_cut = e.can_cut();
    let (cut_tip, start_tip, end_tip) = if e.cut_items().is_some() {
        ("Cut only what is selected, at the playhead", "Trim the selected track's start to the playhead", "Trim the selected track's end to the playhead")
    } else {
        ("Cut the clip at the playhead", "Trim start to playhead", "Trim end to playhead")
    };
    let pieces = e.selected_pieces();
    // What the selection can do: a track's sound, else the clips.
    let sound = e.track.and_then(|t| match t {
        Track::Text | Track::Video => None,
        Track::Audio(i) => tl.lanes.get(i).map(|l| (t, l)),
        Track::Music => Some((t, &tl.music_lane)),
    });
    let actions: El<'_> = match sound {
        Some((t, l)) => row![
            tip(skin, button(skin, Kind::Quiet, Some(if l.muted { Icon::Volume2 } else { Icon::VolumeX }), if l.muted { "Unmute" } else { "Mute" }, Some(ed(EdMsg::TrackMute(t))), BtnSize::Sm), "The selected track, in the preview and exports", "M"),
            tip(skin, button(skin, Kind::Quiet, Some(Icon::Headphones), if l.solo { "Unsolo" } else { "Solo" }, Some(ed(EdMsg::TrackSolo(t))), BtnSize::Sm), "The selected track, only while listening here", "Shift M"),
        ],
        None if !pieces.is_empty() && !can_dup => {
            let muted = pieces.iter().all(|p| p.muted);
            row![
                tip(skin, button(skin, Kind::Quiet, Some(if muted { Icon::Volume2 } else { Icon::VolumeX }), if muted { "Unmute" } else { "Mute" }, Some(ed(EdMsg::PieceMute)), BtnSize::Sm), "Only the selected sound", "M"),
                tip(skin, button(skin, Kind::Quiet, Some(Icon::Trash2), "Delete", Some(ed(EdMsg::Delete)), BtnSize::Sm), "Only the selected sound; the picture stays", "Del"),
            ]
        }
        None => row![
            tip(skin, button(skin, Kind::Quiet, Some(Icon::CopyPlus), "Duplicate", can_dup.then_some(ed(EdMsg::Duplicate)), BtnSize::Sm), dup_tip, "Ctrl D"),
            tip(skin, button(skin, Kind::Quiet, Some(Icon::Trash2), if n > 1 { "Delete all" } else { "Delete" }, has_sel.then_some(ed(EdMsg::Delete)), BtnSize::Sm), del_tip, "Del"),
        ],
    }
    .spacing(6)
    .into();
    let toolbar = row![
        tip(skin, button(skin, Kind::Secondary, Some(Icon::Scissors), "Split", can_cut.then_some(ed(EdMsg::Split)), BtnSize::Sm), cut_tip, "S"),
        tip(skin, icon_button(skin, Icon::StepBack, can_cut.then_some(ed(EdMsg::TrimStartToPlayhead))), start_tip, "Q"),
        tip(skin, icon_button(skin, Icon::StepForward, can_cut.then_some(ed(EdMsg::TrimEndToPlayhead))), end_tip, "W"),
        tip(skin, button(skin, Kind::Secondary, Some(Icon::Type), "Text", on_clip.then_some(ed(EdMsg::AddText)), BtnSize::Sm), "Add text at the playhead", "T"),
        toolbar_gap(skin),
        actions,
        space::horizontal(),
        pressable(row![icon(Icon::Magnet, 14.0, if e.snap { skin.accent } else { skin.muted }), text("Snap").size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium))].spacing(6).align_y(Alignment::Center))
            .on_press(ed(EdMsg::ToggleSnap))
            .selected(e.snap)
            .padding([5.0, 10.0])
            .speed(skin.motion)
            .style(skin.chip_i()),
        tip(skin, icon_button(skin, Icon::ZoomOut, (e.zoom > 1.0).then_some(ed(EdMsg::Zoom(e.zoom / 1.5)))), "Zoom out", "−"),
        slider(0.0..=1.0, (e.zoom.ln() / max_zoom.ln().max(0.01)).clamp(0.0, 1.0), move |v| ed(EdMsg::Zoom(max_zoom.powf(v)))).step(0.005_f32).style(skin.slider()).width(110),
        tip(skin, icon_button(skin, Icon::ZoomIn, (e.zoom < max_zoom).then_some(ed(EdMsg::Zoom(e.zoom * 1.5)))), "Zoom in", "+"),
        tip(skin, button(skin, Kind::Ghost, None, "Fit", (e.zoom > 1.0).then_some(ed(EdMsg::Zoom(1.0))), BtnSize::Sm), "Show the whole timeline", "0"),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    // Lane headers: click to select the track, double-click to rename it,
    // right-click for its menu.
    let head = |track: Track, glyph: Icon, name: &str, h: f32, lane: Option<&cinder_core::timeline::Lane>| -> El<'_> {
        if let (Track::Audio(i), Some((r, draft))) = (track, &e.renaming)
            && *r == i {
                let input = iced::widget::text_input(name, draft)
                    .id(iced::widget::Id::new("lane-rename"))
                    .on_input(|v| ed(EdMsg::LaneRenameInput(v)))
                    .on_submit(ed(EdMsg::LaneRenameDone))
                    .padding([4, 8])
                    .size(skin.type_size(Type::Caption))
                    .style(skin.input());
                return container(input).height(h).align_y(Alignment::Center).width(Length::Fill).into();
            }
        // Names run ~6.8px a letter.
        let fits = ((header_w - HEADER_PAD - lane.map_or(0.0, marks_width)) / 6.8) as usize;
        let heard = e.heard(track);
        let selected = e.track == Some(track);
        let mut r = Row::new()
            .spacing(6)
            .align_y(Alignment::Center)
            .push(icon(glyph, 14.0, if selected { skin.accent } else { skin.muted }))
            .push(
                text(ellipsize(name, fits))
                    .size(skin.type_size(Type::Caption))
                    .font(skin.weight(Weight::Medium))
                    .style(Skin::colored(if heard { skin.text } else { skin.muted }))
                    .wrapping(text::Wrapping::None)
                    .width(Length::Fill),
            );
        if let Some(l) = lane {
            r = r.push(track_marks(skin, l));
        }
        let well = mix(skin.surface, if skin.dark { Color::BLACK } else { skin.bg }, if skin.dark { 0.22 } else { 0.6 });
        let body = pressable(container(r).height(Length::Fill).align_y(Alignment::Center).clip(true))
            .on_press(ed(EdMsg::ClickTrack(track)))
            .selected(selected)
            .padding([0.0, 8.0])
            .height(h)
            .width(Length::Fill)
            .speed(skin.motion)
            .style(move |i| iced::widget::button::Style {
                background: Some(mix(mix(well, skin.text, 0.05 * i.hover + 0.03 * i.press), skin.accent, 0.16 * i.selected).into()),
                text_color: skin.text,
                border: iced::Border { color: mix(skin.hairline(), skin.accent, i.selected), width: 1.0, radius: skin.r_sm().into() },
                shadow: iced::Shadow::default(),
                snap: true,
            });
        crate::widgets::context_area(body)
            .on_right(move |p| Message::Batch(vec![ed(EdMsg::SelectTrack(track)), Message::OpenMenu(MenuTarget::EditorTrack(track), p)]))
            .into()
    };
    let mut headers = Column::new().spacing(LANE_GAP).width(header_w);
    headers = headers.push(container(text(fmt_tc(e.playhead)).size(skin.type_size(Type::Caption)).font(skin.mono()).style(Skin::colored(skin.accent))).height(RULER_H).align_y(Alignment::Center).padding([0, 4]));
    if let Some(h) = text_height(tl) {
        headers = headers.push(head(Track::Text, Icon::Type, "Text", h, None));
    }
    headers = headers.push(head(Track::Video, Icon::Film, "Video", VIDEO_H, None));
    for i in tl.shown_lanes() {
        let l = &tl.lanes[i];
        headers = headers.push(head(Track::Audio(i), Icon::AudioLines, l.title(), AUDIO_H, Some(l)));
    }
    headers = headers.push(container(head(Track::Music, Icon::Music, "Music", MUSIC_H, Some(&tl.music_lane))).padding(iced::Padding { top: LANE_GAP, ..Default::default() }));

    let pps = e.pps();
    let h = lanes_height(tl);
    let lanes = stack![
        Canvas::new(Lanes { skin, e, layer: Layer::Base, pps, scroll: e.scroll }).width(view_w).height(h),
        Canvas::new(Lanes { skin, e, layer: Layer::Overlay, pps, scroll: e.scroll }).width(view_w).height(h),
    ];

    card(skin, column![toolbar, row![headers, lanes].spacing(skin.sp(1.0))].spacing(skin.sp(1.5)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Base,
    Overlay,
}

/// The timeline's lanes: one screen wide, showing `scroll` seconds onwards
/// at `pps`. Only what is on screen is drawn, so zooming in on a long
/// timeline costs the same as showing it whole.
struct Lanes<'a> {
    skin: Skin,
    e: &'a EditorState,
    layer: Layer,
    /// Pixels per second.
    pps: f32,
    /// Timeline time at the left edge.
    scroll: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row_ {
    Ruler,
    Text,
    Video,
    Audio(usize),
    Music,
    Scrollbar,
}

/// Where a piece of music or a text is on the timeline.
struct Loose {
    id: u64,
    at: f64,
    end: f64,
    y: f32,
    h: f32,
    text: bool,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Scrub,
    /// Pressed on a clip; becomes a move after a few pixels. `grab` is how
    /// far into the clip it was taken.
    Press { id: u64, x0: f32, grab: f32 },
    Move { id: u64, x: f32, grab: f32 },
    TrimIn { id: u64, x0: f32, orig: f64, speed: f64 },
    TrimOut { id: u64, x0: f32, orig: f64, speed: f64, start: f64, in_s: f64 },
    /// Pressed on music or a text, then moved along.
    SlidePress { id: u64, x0: f32, grab: f64 },
    Slide { id: u64, grab: f64 },
    /// Pressed on a transition, then slid along its cut or resized; `before`
    /// and `after` are how far it reached when grabbed.
    JoinPress { id: u64, x0: f32 },
    Join { id: u64, part: Part, x0: f32, before: f64, after: f64 },
    /// Dragging the scrollbar's thumb, grabbed this far into it (seconds).
    Thumb { grab: f64 },
}

/// What of a transition is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Head,
    Tail,
    All,
}

impl Drag {
    /// Whether it changes the timeline as it goes (between a `Checkpoint`
    /// and a `DragEnd`).
    fn edits(self) -> bool {
        matches!(self, Drag::TrimIn { .. } | Drag::TrimOut { .. } | Drag::Slide { .. } | Drag::Join { .. })
    }
}

#[derive(Default)]
struct LaneState {
    drag: Option<Drag>,
    hover: Option<Point>,
    /// The last thing pressed, to tell a double click.
    click: Option<(u64, std::time::Instant)>,
    ctrl: bool,
    shift: bool,
}

impl Lanes<'_> {
    fn tl(&self) -> &Timeline {
        &self.e.timeline
    }
    fn x(&self, t: f64) -> f32 {
        ((t - self.scroll) * self.pps as f64) as f32
    }
    fn t(&self, x: f32) -> f64 {
        (self.scroll + (x / self.pps) as f64).max(0.0)
    }

    fn rows(&self) -> Vec<(Row_, f32, f32)> {
        let mut y = 0.0;
        let mut out = vec![(Row_::Ruler, y, RULER_H)];
        y += RULER_H + LANE_GAP;
        if let Some(h) = text_height(self.tl()) {
            out.push((Row_::Text, y, h));
            y += h + LANE_GAP;
        }
        out.push((Row_::Video, y, VIDEO_H));
        y += VIDEO_H + LANE_GAP;
        for k in self.tl().shown_lanes() {
            out.push((Row_::Audio(k), y, AUDIO_H));
            y += AUDIO_H + LANE_GAP;
        }
        y += LANE_GAP;
        out.push((Row_::Music, y, MUSIC_H));
        y += MUSIC_H + LANE_GAP;
        out.push((Row_::Scrollbar, y, SCROLL_H));
        out
    }

    fn track_of(row: Row_) -> Option<Track> {
        match row {
            Row_::Text => Some(Track::Text),
            Row_::Video => Some(Track::Video),
            Row_::Audio(i) => Some(Track::Audio(i)),
            Row_::Music => Some(Track::Music),
            Row_::Ruler | Row_::Scrollbar => None,
        }
    }

    /// The sound on lane `k`, as drawn: (piece, x0, x1).
    fn sounds(&self, k: usize) -> Vec<(PieceView, f32, f32)> {
        let lay = self.e.layout();
        let tl = self.tl();
        let mut at = 0.0;
        let mut out = Vec::new();
        for (i, c) in tl.clips.iter().enumerate() {
            // On its clip, wherever a trim under way has that for now.
            let by = lay[i].0 - at;
            at += c.duration();
            out.extend(tl.piece_views(i, k).into_iter().map(|p| {
                let (a, b) = (self.x(p.start + by), self.x(p.end + by));
                (p, a, b)
            }));
        }
        out
    }

    /// The piece of sound near `x` on lane `k`, and which part of it.
    fn sound_at(&self, k: usize, x: f32) -> Option<(PieceView, f32, f32, Part)> {
        let near = |a: f32, b: f32| {
            let wide = b - a > EDGE_PX * 3.0;
            if wide && (x - a).abs() <= EDGE_PX { Some(Part::Head) } else if wide && (x - b).abs() <= EDGE_PX { Some(Part::Tail) } else { (x >= a && x <= b).then_some(Part::All) }
        };
        let all = self.sounds(k);
        // Where two meet, the one under the pointer.
        let inside = all.iter().position(|(_, a, b)| x >= *a && x < *b);
        let i = inside.or_else(|| all.iter().position(|(_, a, b)| near(*a, *b).is_some()))?;
        let (p, a, b) = all[i].clone();
        near(a, b).map(|part| (p, a, b, part))
    }

    /// The clip that has lane `k` but no sound on it here: (clip id, lane).
    fn gap_at(&self, k: usize, x: f32) -> Option<(u64, usize)> {
        let (id, .., i) = self.spans().into_iter().find(|(_, a, b, _)| x >= *a && x <= *b)?;
        ((k as u32) < self.tl().clips[i].audio_tracks).then_some((id, k))
    }

    /// Transitions as drawn: (span, x0, x1).
    fn joins(&self) -> Vec<(TransitionSpan, f32, f32)> {
        let lay = self.e.layout();
        self.tl()
            .transitions()
            .into_iter()
            .map(|s| {
                // On its cut, wherever a trim under way has that for now.
                let by = lay[s.index].0 - s.cut;
                let (a, b) = (self.x(s.start + by), self.x(s.end + by));
                let short = (JOIN_MIN - (b - a)).max(0.0) / 2.0;
                (s, a - short, b + short)
            })
            .collect()
    }

    /// The top of the transitions' strip.
    fn join_y(&self) -> f32 {
        self.video_y() + VIDEO_H - JOIN_H - 3.0
    }

    /// The transition under the pointer and which part of it.
    fn join_at(&self, p: Point) -> Option<(TransitionSpan, Part)> {
        let y = self.join_y();
        if p.y < y || p.y > y + JOIN_H {
            return None;
        }
        self.joins().into_iter().find(|(_, a, b)| p.x >= *a && p.x <= *b).map(|(s, a, b)| {
            let edge = if b - a > EDGE_PX * 4.0 { EDGE_PX } else { 0.0 };
            (s, if p.x - a < edge { Part::Head } else if b - p.x < edge { Part::Tail } else { Part::All })
        })
    }

    /// The cut near the pointer that could take a transition: the clip after
    /// it, where the + goes, and whether the pointer is on it.
    fn plus_at(&self, p: Point) -> Option<(u64, Point, bool)> {
        if self.row_at(p.y)?.0 != Row_::Video {
            return None;
        }
        let taken = self.tl().transitions();
        let y = self.join_y() + JOIN_H / 2.0;
        self.spans()
            .into_iter()
            .skip(1)
            .filter(|(.., i)| !taken.iter().any(|s| s.index == *i))
            .map(|(id, x, ..)| (id, Point::new(x, y), (p.x - x).hypot(p.y - y) <= PLUS_R + 2.0))
            .filter(|(_, c, _)| (c.x - p.x).abs() <= PLUS_NEAR)
            .min_by(|a, b| (a.1.x - p.x).abs().total_cmp(&(b.1.x - p.x).abs()))
    }

    /// The clip, transition, music or text under the pointer.
    fn under(&self, p: Point) -> Option<u64> {
        if let Some((s, _)) = self.join_at(p) {
            return Some(s.id);
        }
        match self.row_at(p.y)?.0 {
            Row_::Video => self.spans().into_iter().find(|(_, a, b, _)| p.x >= *a && p.x <= *b).map(|(id, ..)| id),
            Row_::Audio(k) => self.sound_at(k, p.x).map(|s| s.0.id),
            Row_::Music | Row_::Text => self.loose().into_iter().rev().find(|l| p.x >= self.x(l.at) && p.x <= self.x(l.end) && p.y >= l.y && p.y <= l.y + l.h).map(|l| l.id),
            Row_::Ruler | Row_::Scrollbar => None,
        }
    }

    /// Music and texts: what sits anywhere along its track.
    fn loose(&self) -> Vec<Loose> {
        let tl = self.tl();
        let (my, mh) = self.music_row();
        let mut out: Vec<Loose> = tl.music.iter().map(|m| Loose { id: m.id, at: m.at, end: m.end(), y: my, h: mh, text: false }).collect();
        if let Some((_, ty, _)) = self.rows().into_iter().find(|r| r.0 == Row_::Text) {
            let (rows, _) = tl.text_rows();
            out.extend(tl.texts.iter().zip(rows).map(|(t, row)| Loose { id: t.id, at: t.at, end: t.end(), y: ty + row as f32 * (TEXT_H + 2.0), h: TEXT_H, text: true }));
        }
        out
    }

    fn video_y(&self) -> f32 {
        self.rows().into_iter().find(|r| r.0 == Row_::Video).map_or(RULER_H + LANE_GAP, |r| r.1)
    }

    fn music_row(&self) -> (f32, f32) {
        self.rows().into_iter().find(|r| r.0 == Row_::Music).map(|r| (r.1, r.2)).unwrap_or((0.0, MUSIC_H))
    }

    fn row_at(&self, y: f32) -> Option<(Row_, f32, f32)> {
        self.rows().into_iter().find(|(_, ry, rh)| y >= *ry && y < ry + rh)
    }

    /// Clip spans on the video lane: (id, x0, x1, index).
    fn spans(&self) -> Vec<(u64, f32, f32, usize)> {
        let lay = self.e.layout();
        self.tl().clips.iter().enumerate().map(|(i, c)| (c.id, self.x(lay[i].0), self.x(lay[i].1), i)).collect()
    }

    /// The scrollbar's thumb: (x, width) on a track `w` wide. None when the
    /// whole timeline fits.
    fn thumb(&self, w: f32) -> Option<(f32, f32)> {
        if self.e.zoom <= 1.0 {
            return None;
        }
        let span = self.e.span();
        let tw = (w * (self.e.visible() / span) as f32).max(28.0).min(w);
        let travel = (span - self.e.visible()).max(1e-9);
        Some(((w - tw) * (self.scroll / travel) as f32, tw))
    }

    /// `moving` is what is being dragged, which doesn't snap to itself.
    fn snap(&self, t: f64, skip_playhead: bool, moving: Option<u64>) -> f64 {
        if !self.e.snap {
            return t;
        }
        let mut targets = self.tl().cuts();
        if !skip_playhead {
            targets.push(self.e.playhead);
            targets.extend(self.loose().iter().filter(|l| Some(l.id) != moving).flat_map(|l| [l.at, l.end]));
            for (i, c) in self.tl().clips.iter().enumerate() {
                targets.extend(c.pieces.keys().flat_map(|k| self.tl().piece_views(i, *k)).filter(|p| Some(p.id) != moving).flat_map(|p| [p.start, p.end]));
            }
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
            mouse::Event::WheelScrolled { delta } if cursor.is_over(bounds) => {
                let (dx, dy) = match delta {
                    mouse::ScrollDelta::Lines { x, y } => (*x * 40.0, *y * 40.0),
                    mouse::ScrollDelta::Pixels { x, y } => (*x, *y),
                };
                if state.ctrl {
                    // Zoom around the pointer, smoothly for touchpads.
                    let p = cursor.position_in(bounds)?;
                    let z = self.e.zoom * (1.0 + dy / 300.0).clamp(0.5, 2.0);
                    return Some(Action::publish(ed(EdMsg::ZoomAt(z, (p.x / bounds.width) as f64))).and_capture());
                }
                // Sideways: a sideways swipe, Shift + wheel, or any wheel
                // once zoomed in (the page scrolls when it all fits).
                let by = if dx.abs() > dy.abs() { -dx } else if state.shift || self.e.zoom > 1.0 { -dy } else { return None };
                if self.e.zoom <= 1.0 {
                    return None;
                }
                Some(Action::publish(ed(EdMsg::ScrollTo(self.scroll + (by / self.pps) as f64))).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Right) => {
                let p = cursor.position_in(bounds)?;
                let at = cursor.position()?;
                let (row, _, _) = self.row_at(p.y)?;
                // Select it too (keeping a selection it's part of), so the
                // inspector shows what the menu acts on.
                let (select, target) = match self.under(p) {
                    Some(id) => (EdMsg::Focus(id), match row {
                        Row_::Video if tl.transition(id).is_some() => MenuTarget::EditorTransition(id),
                        Row_::Music => MenuTarget::EditorMusic(id),
                        Row_::Text => MenuTarget::EditorText(id),
                        Row_::Audio(_) => MenuTarget::EditorPiece(id),
                        _ => MenuTarget::EditorClip(id),
                    }),
                    None => {
                        let t = Self::track_of(row)?;
                        let gap = if let Row_::Audio(k) = row { self.gap_at(k, p.x) } else { None };
                        (EdMsg::SelectTrack(t), gap.map_or(MenuTarget::EditorTrack(t), |(clip, lane)| MenuTarget::EditorGap(clip, lane)))
                    }
                };
                let mut msgs = vec![ed(select), Message::OpenMenu(target, at)];
                if state.drag.take().is_some_and(Drag::edits) {
                    msgs.insert(0, ed(EdMsg::DragEnd));
                }
                Some(Action::publish(Message::Batch(msgs)).and_capture())
            }
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let p = cursor.position_in(bounds)?;
                let (row, _, _) = self.row_at(p.y)?;
                let t = self.t(p.x);
                match row {
                    Row_::Scrollbar => {
                        let (tx, tw) = self.thumb(bounds.width)?;
                        let span = self.e.span();
                        let per_px = (span - self.e.visible()) / (bounds.width - tw).max(1.0) as f64;
                        if p.x >= tx && p.x <= tx + tw {
                            state.drag = Some(Drag::Thumb { grab: (p.x - tx) as f64 * per_px });
                            return Some(Action::request_redraw().and_capture());
                        }
                        // On the track: centre the view there.
                        let to = (p.x - tw / 2.0) as f64 * per_px;
                        state.drag = Some(Drag::Thumb { grab: (tw / 2.0) as f64 * per_px });
                        Some(Action::publish(ed(EdMsg::ScrollTo(to))).and_capture())
                    }
                    Row_::Ruler => {
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Seek(t))).and_capture())
                    }
                    Row_::Audio(k) => {
                        let Some((s, a, _, part)) = self.sound_at(k, p.x) else {
                            state.drag = Some(Drag::Scrub);
                            return Some(Action::publish(ed(EdMsg::Batch(vec![EdMsg::Select(None), EdMsg::Seek(t)]))).and_capture());
                        };
                        if part == Part::All && (state.ctrl || state.shift) {
                            state.drag = None;
                            return Some(Action::publish(ed(if state.shift { EdMsg::SelectRange(s.id) } else { EdMsg::SelectToggle(s.id) })).and_capture());
                        }
                        let speed = tl.clips.iter().find(|c| c.id == s.clip).map_or(1.0, |c| c.speed);
                        let select = EdMsg::Select(Some(s.id));
                        state.drag = Some(match part {
                            Part::Head => Drag::TrimIn { id: s.id, x0: p.x, orig: s.from, speed },
                            Part::Tail => Drag::TrimOut { id: s.id, x0: p.x, orig: s.to, speed, start: s.start, in_s: s.from },
                            // Sound stays with its picture: along the timeline,
                            // the whole clip moves.
                            Part::All => {
                                let left = self.spans().into_iter().find(|c| c.0 == s.clip).map_or(a, |c| c.1);
                                state.drag = Some(Drag::Press { id: s.clip, x0: p.x, grab: p.x - left });
                                return Some(Action::publish(ed(select)).and_capture());
                            }
                        });
                        Some(Action::publish(ed(EdMsg::Batch(vec![select, EdMsg::Checkpoint]))).and_capture())
                    }
                    Row_::Video => {
                        if let Some((s, part)) = self.join_at(p) {
                            if state.ctrl || state.shift {
                                state.drag = None;
                                return Some(Action::publish(ed(EdMsg::SelectToggle(s.id))).and_capture());
                            }
                            let select = EdMsg::Select(Some(s.id));
                            if part == Part::All {
                                state.drag = Some(Drag::JoinPress { id: s.id, x0: p.x });
                                return Some(Action::publish(ed(select)).and_capture());
                            }
                            state.drag = Some(Drag::Join { id: s.id, part, x0: p.x, before: s.cut - s.start, after: s.end - s.cut });
                            return Some(Action::publish(ed(EdMsg::Batch(vec![select, EdMsg::Checkpoint]))).and_capture());
                        }
                        if let Some((clip, _, true)) = self.plus_at(p) {
                            state.drag = None;
                            return Some(Action::publish(ed(EdMsg::AddTransition(clip))).and_capture());
                        }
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
                                state.drag = Some(Drag::Press { id, x0: p.x, grab: p.x - a });
                                return Some(Action::publish(ed(EdMsg::Select(Some(id)))).and_capture());
                            } else {
                                continue;
                            }
                            return Some(Action::publish(ed(EdMsg::Batch(vec![EdMsg::Select(Some(id)), EdMsg::Checkpoint]))).and_capture());
                        }
                        // On nothing: deselect, and move the playhead there.
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Batch(vec![EdMsg::Select(None), EdMsg::Seek(t)]))).and_capture())
                    }
                    Row_::Music | Row_::Text => {
                        for l in self.loose().into_iter().rev() {
                            let (a, b) = (self.x(l.at), self.x(l.end));
                            if p.x < a - EDGE_PX || p.x > b + EDGE_PX || p.y < l.y || p.y > l.y + l.h {
                                continue;
                            }
                            if (state.ctrl || state.shift) && p.x >= a && p.x <= b {
                                state.drag = None;
                                return Some(Action::publish(ed(EdMsg::SelectToggle(l.id))).and_capture());
                            }
                            let again = state.click.take().is_some_and(|(id, at)| id == l.id && at.elapsed().as_millis() < 400);
                            if l.text && again {
                                return Some(Action::publish(ed(EdMsg::EditText(l.id))).and_capture());
                            }
                            state.click = Some((l.id, std::time::Instant::now()));
                            // What is kept of a file, or a text's own times.
                            let (in_s, out_s) = tl.music.iter().find(|m| m.id == l.id).map_or((l.at, l.end), |m| (m.in_s, m.out_s));
                            let wide = b - a > EDGE_PX * 3.0;
                            let (head, tail) = (wide && (p.x - a).abs() <= EDGE_PX, wide && (p.x - b).abs() <= EDGE_PX);
                            state.drag = Some(if head {
                                Drag::TrimIn { id: l.id, x0: p.x, orig: in_s, speed: 1.0 }
                            } else if tail {
                                Drag::TrimOut { id: l.id, x0: p.x, orig: out_s, speed: 1.0, start: l.at, in_s }
                            } else {
                                Drag::SlidePress { id: l.id, x0: p.x, grab: t - l.at }
                            });
                            let select = EdMsg::Select(Some(l.id));
                            return Some(Action::publish(ed(if head || tail { EdMsg::Batch(vec![select, EdMsg::Checkpoint]) } else { select })).and_capture());
                        }
                        // On nothing: deselect, and move the playhead there.
                        state.drag = Some(Drag::Scrub);
                        Some(Action::publish(ed(EdMsg::Batch(vec![EdMsg::Select(None), EdMsg::Seek(t)]))).and_capture())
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
                    Drag::Thumb { grab } => {
                        let (_, tw) = self.thumb(bounds.width)?;
                        let per_px = (self.e.span() - self.e.visible()) / (bounds.width - tw).max(1.0) as f64;
                        EdMsg::ScrollTo(x as f64 * per_px - grab)
                    }
                    Drag::Scrub => EdMsg::Seek(self.snap(t, true, None)),
                    Drag::SlidePress { id, x0, grab } => {
                        if (x - x0).abs() < 4.0 {
                            return None;
                        }
                        state.drag = Some(Drag::Slide { id, grab });
                        EdMsg::Checkpoint
                    }
                    Drag::JoinPress { id, x0 } => {
                        if (x - x0).abs() < 4.0 {
                            return None;
                        }
                        let s = tl.transitions().into_iter().find(|s| s.id == id)?;
                        state.drag = Some(Drag::Join { id, part: Part::All, x0, before: s.cut - s.start, after: s.end - s.cut });
                        EdMsg::Checkpoint
                    }
                    Drag::Join { id, part, x0, before, after } => {
                        let by = ((x - x0) / self.pps) as f64;
                        let cut = tl.transitions().into_iter().find(|s| s.id == id)?.cut;
                        let (room_b, room_a) = tl.transition_room(id);
                        let longest = *TRANSITION_LEN.end();
                        // The end not held stays where it is.
                        let (b, a) = match part {
                            Part::Head => ((cut - self.snap(cut - before + by, false, Some(id))).clamp((TRANSITION_LEN.start() - after).max(0.0), (longest - after).max(0.0)), after),
                            Part::Tail => (before, (self.snap(cut + after + by, false, Some(id)) - cut).clamp((TRANSITION_LEN.start() - before).max(0.0), (longest - before).max(0.0))),
                            Part::All => {
                                // Centred on the cut when nearly there.
                                let middle = (before - after) / 2.0;
                                let by = if self.e.snap && ((by - middle) as f32 * self.pps).abs() <= SNAP_PX { middle } else { by };
                                let by = by.min(before.min(room_a - after)).max(-after.min(room_b - before));
                                (before - by, after + by)
                            }
                        };
                        EdMsg::TransitionSpan(id, b, a)
                    }
                    Drag::Press { id, x0, grab } => {
                        if (x - x0).abs() < 5.0 || tl.clips.len() < 2 {
                            return None;
                        }
                        state.drag = Some(Drag::Move { id, x, grab });
                        return Some(Action::request_redraw().and_capture());
                    }
                    Drag::Move { id, grab, .. } => {
                        state.drag = Some(Drag::Move { id, x, grab });
                        return Some(Action::request_redraw().and_capture());
                    }
                    Drag::TrimIn { id, orig, speed, .. } => {
                        // A music clip's head stays put in time, so snap it.
                        let mut v = orig + dt * speed;
                        if let Some(m) = tl.music.iter().find(|m| m.id == id) {
                            let at = self.snap(m.at + (v - m.in_s), false, Some(id));
                            v = m.in_s + (at - m.at);
                        } else if tl.text(id).is_some() {
                            v = self.snap(v, false, Some(id));
                        }
                        EdMsg::TrimIn(id, v)
                    }
                    Drag::TrimOut { id, orig, speed, start, in_s, .. } => {
                        let end = self.snap(start + (orig + dt * speed - in_s) / speed, false, Some(id));
                        EdMsg::TrimOut(id, in_s + (end - start) * speed)
                    }
                    Drag::Slide { id, grab } => {
                        let len = self.loose().iter().find(|l| l.id == id).map_or(0.0, |l| l.end - l.at);
                        let mut at = self.snap(t - grab, false, Some(id));
                        // Snap the tail too.
                        if (at - (t - grab)).abs() < 1e-9 {
                            at = self.snap(t - grab + len, false, Some(id)) - len;
                        }
                        EdMsg::SlideTo(id, at)
                    }
                };
                Some(Action::publish(ed(msg)).and_capture())
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                let drag = state.drag.take()?;
                if let Drag::Move { id, x, .. } = drag {
                    let from = tl.index_of(id)?;
                    let cut = self.drop_index(x);
                    let to = if cut > from { cut - 1 } else { cut };
                    return Some(Action::publish(ed(EdMsg::MoveClip(id, to))).and_capture());
                }
                if drag.edits() {
                    return Some(Action::publish(ed(EdMsg::DragEnd)).and_capture());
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
                let key = (self.e.revision, self.scroll.to_bits(), self.pps.to_bits(), bounds.width.to_bits(), self.skin.accent.r.to_bits() ^ (self.skin.dark as u32));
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
            Some(Drag::Move { .. } | Drag::Slide { .. } | Drag::Thumb { .. } | Drag::Join { part: Part::All, .. }) => return mouse::Interaction::Grabbing,
            Some(Drag::TrimIn { .. } | Drag::TrimOut { .. } | Drag::Join { .. }) => return mouse::Interaction::ResizingHorizontally,
            Some(_) => return mouse::Interaction::Pointer,
            None => {}
        }
        let Some(p) = cursor.position_in(bounds) else { return mouse::Interaction::default() };
        match self.row_at(p.y).map(|r| r.0) {
            Some(Row_::Ruler) => mouse::Interaction::Pointer,
            Some(Row_::Scrollbar) if self.thumb(bounds.width).is_some() => mouse::Interaction::Grab,
            Some(Row_::Audio(k)) => match self.sound_at(k, p.x) {
                Some((.., Part::All)) => mouse::Interaction::Pointer,
                Some(_) => mouse::Interaction::ResizingHorizontally,
                None => mouse::Interaction::default(),
            },
            Some(Row_::Video) => {
                match (self.join_at(p), self.plus_at(p)) {
                    (Some((_, Part::All)), _) => return mouse::Interaction::Grab,
                    (Some(_), _) => return mouse::Interaction::ResizingHorizontally,
                    (_, Some((_, _, true))) => return mouse::Interaction::Pointer,
                    _ => {}
                }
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
            Some(Row_::Music | Row_::Text) => {
                for l in self.loose().into_iter().rev().filter(|l| p.y >= l.y && p.y <= l.y + l.h) {
                    let (a, b) = (self.x(l.at), self.x(l.end));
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
            if !matches!(row, Row_::Ruler | Row_::Scrollbar) {
                let on = self.e.track.is_some() && Self::track_of(row) == self.e.track;
                frame.fill(&Path::rounded_rectangle(Point::new(0.0, y), Size::new(w, h), 6.0.into()), if on { skin.soft(skin.accent, 0.12) } else { lane_bg });
            }
        }
        let (t_from, t_to) = (self.t(0.0), self.t(w));

        // Ruler, from the first tick on screen; frame ticks when zoomed in
        // far enough to see single frames.
        let step = ruler_step(self.pps);
        let label_size = (skin.font_size - 3.0).max(9.5);
        let mut t = (t_from / step).floor() * step;
        while t <= t_to {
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
        let fps = tl.output_fps().max(1) as f64;
        if self.pps as f64 / fps >= 8.0 {
            let mut f = (t_from * fps).floor();
            while f / fps <= t_to {
                let x = self.x(f / fps).round();
                frame.fill_rectangle(Point::new(x, RULER_H - 2.0), Size::new(1.0, 2.0), skin.soft(skin.accent, 0.5));
                f += 1.0;
            }
        }

        let rows = self.rows();
        let video_y = self.video_y();
        let lay = self.e.layout();
        for (ci, c) in tl.clips.iter().enumerate() {
            let d = c.duration();
            let (x0, x1) = (self.x(lay[ci].0), self.x(lay[ci].1));
            if x1 < 0.0 || x0 > w {
                continue; // off screen
            }
            let cw = (x1 - x0 - 2.0).max(1.0);
            let assets = self.e.assets.get(&c.source);
            // The part of the block on screen (with a little margin so the
            // rounded ends stay off screen).
            let (vx0, vx1) = (x0.max(-8.0), (x0 + 1.0 + cw).min(w + 8.0));
            let vw = (vx1 - vx0).max(1.0);

            // Video block with tiled stills.
            frame.fill(&Path::rounded_rectangle(Point::new(vx0 + 1.0, video_y), Size::new(vw, VIDEO_H), 6.0.into()), skin.raised);
            if let Some(a) = assets.filter(|a| !a.stills.is_empty()) {
                let th = VIDEO_H - 6.0;
                let tw = th * a.aspect.max(0.3);
                let inner = (cw - 6.0).max(0.0);
                let n = (inner / tw).ceil().max(1.0) as usize;
                let real_w = inner / n as f32;
                if real_w >= 2.0 {
                    let left = x0 + 4.0;
                    let first = (((-left) / real_w).floor().max(0.0)) as usize;
                    let last = ((((w - left) / real_w).ceil()).max(0.0) as usize).min(n);
                    for j in first..last {
                        let mid = (j as f64 + 0.5) / n as f64 * d;
                        if let Some(h) = a.still_at(c.source_at(mid)) {
                            let r = Rectangle::new(Point::new(left + j as f32 * real_w, video_y + 3.0), Size::new(real_w - 0.5, th));
                            frame.draw_image(r, canvas::Image::new(h.clone()).filter_method(iced::widget::image::FilterMethod::Linear));
                        }
                    }
                }
            }

            // Audio blocks.
            for &(row, y, h) in &rows {
                let Row_::Audio(k) = row else { continue };
                let lane = &tl.lanes[k];
                let quiet = !self.e.heard(Track::Audio(k));
                let has = (k as u32) < c.audio_tracks;
                if !has {
                    frame.fill(&Path::rounded_rectangle(Point::new(vx0 + 1.0, y), Size::new(vw, h), 5.0.into()), skin.soft(skin.muted, 0.05));
                    continue;
                }
                // The sound as the offset places it against the picture.
                let shift = lane.offset_ms as f64 / 1000.0 * c.speed;
                let shape = c.envelope(k);
                let at = tl.start_of(ci);
                for p in tl.piece_views(ci, k) {
                    let (a, b) = (x0 + ((p.start - at) as f32) * self.pps, x0 + ((p.end - at) as f32) * self.pps);
                    let (va, vb) = (a.max(-8.0), (b - 1.0).min(w + 8.0));
                    if vb <= va {
                        continue;
                    }
                    let quiet = quiet || p.muted;
                    let base = if quiet { skin.soft(skin.muted, 0.10) } else { skin.soft(lane_color(skin, k), 0.20) };
                    frame.fill(&Path::rounded_rectangle(Point::new(va + 1.0, y), Size::new((vb - va - 1.0).max(1.0), h), 5.0.into()), base);
                    if let Some(wave) = assets.and_then(|a| a.waves.get(k)) {
                        let color = if quiet { skin.soft(skin.muted, 0.45) } else { lane_color(skin, k) };
                        // As loud as it will be, fades and all.
                        let level = |t: f64| shape.as_ref().filter(|_| !p.muted).map_or(1.0, |e| e.iter().map(|e| e.at(t)).sum());
                        let from = (a - x0) / self.pps;
                        draw_wave(frame, wave, a + 1.0, (b - a - 2.0).max(1.0), w, y, h, |px| {
                            let t = c.source_at((from + px / self.pps) as f64) - shift;
                            (t, level(t))
                        }, color);
                    }
                }
            }
        }

        // Music.
        let (my, mh) = self.music_row();
        for m in &tl.music {
            let (x0, x1) = (self.x(m.at), self.x(m.end()));
            if x1 < 0.0 || x0 > w {
                continue;
            }
            let cw = (x1 - x0 - 2.0).max(1.0);
            let (vx0, vx1) = (x0.max(-8.0), (x0 + 1.0 + cw).min(w + 8.0));
            let muted = !self.e.heard(Track::Music);
            frame.fill(&Path::rounded_rectangle(Point::new(vx0 + 1.0, my), Size::new((vx1 - vx0).max(1.0), mh), 6.0.into()), skin.soft(if muted { skin.muted } else { skin.accent_alt }, 0.18));
            if let Some(wave) = self.e.assets.get(&m.source).and_then(|a| a.waves.first()) {
                let color = if muted { skin.soft(skin.muted, 0.45) } else { skin.accent_alt };
                draw_wave(frame, wave, x0 + 1.0, cw, w, my + 14.0, mh - 14.0, |px| (m.in_s + (px / self.pps) as f64, 1.0), color);
            }
        }
    }

    fn draw_overlay(&self, frame: &mut Frame, w: f32, state: &LaneState) {
        let skin = self.skin;
        let tl = self.tl();
        let rows = self.rows();
        let video_y = self.video_y();
        let (my, mh) = self.music_row();
        let full_h = my + mh;
        let hair = skin.hairline();

        let hovered = if state.drag.is_none() { state.hover.and_then(|p| self.under(p)) } else { None };
        let joins = self.joins();
        for (id, a0, b, i) in self.spans() {
            if b < -8.0 || a0 > w + 8.0 {
                continue; // off screen
            }
            let c = &tl.clips[i];
            // Outlines are drawn for the part on screen; names stick to the
            // left edge while their clip scrolls past.
            let a = a0.max(-8.0);
            let cw = (b.min(w + 8.0) - a - 2.0).max(1.0);
            let label_x = a0.max(0.0);
            let label_w = (b - label_x - 2.0).max(1.0);
            let selected = self.e.is_selected(id);
            let primary = self.e.selected == Some(id);
            let moving = matches!(state.drag, Some(Drag::Move { id: m, .. }) if m == id);
            let rect = Path::rounded_rectangle(Point::new(a + 1.0, video_y), Size::new(cw, VIDEO_H), 6.0.into());
            if moving {
                frame.fill(&rect, Color { a: 0.55, ..skin.bg });
            }
            frame.stroke(&rect, Stroke::default().with_color(if selected { skin.accent } else if hovered == Some(id) { skin.soft(skin.accent, 0.55) } else { Color { a: 0.35, ..Color::BLACK } }).with_width(if selected { 2.0 } else { 1.0 }));

            // Name and speed, on a scrim so they read over any footage.
            if label_w > 46.0 {
                let cw = label_w;
                let a = label_x;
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
                    // Clear of the transition after it.
                    let cw = joins.iter().find(|j| j.0.index == i + 1).map_or(cw, |j| cw.min(j.1 - a));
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
            if (selected && primary) || hovered == Some(id) {
                for x in [a0 + 1.0, b - 5.0] {
                    frame.fill(&Path::rounded_rectangle(Point::new(x, video_y + VIDEO_H / 2.0 - 12.0), Size::new(5.0, 24.0), 2.5.into()), skin.soft(skin.accent, if selected { 1.0 } else { 0.7 }));
                }
            }
        }

        // Outlines of the sound under the clips: its own when it is selected
        // or pointed at, its clip's otherwise.
        for (row, y, h) in &rows {
            let Row_::Audio(k) = row else { continue };
            for (p, a0, b) in self.sounds(*k) {
                if b < -8.0 || a0 > w + 8.0 {
                    continue;
                }
                let a = a0.max(-8.0);
                let cw = (b.min(w + 8.0) - a - 2.0).max(1.0);
                let (own, of_clip) = (self.e.is_selected(p.id), self.e.is_selected(p.clip));
                let hot = hovered == Some(p.id);
                let color = if own { skin.accent } else if of_clip { skin.soft(skin.accent, 0.6) } else if hot { skin.soft(skin.accent, 0.55) } else if hovered == Some(p.clip) { skin.soft(skin.accent, 0.35) } else { hair };
                frame.stroke(&Path::rounded_rectangle(Point::new(a + 1.0, *y), Size::new(cw, *h), 5.0.into()), Stroke::default().with_color(color).with_width(if own { 2.0 } else { 1.0 }));
                // Its fades, as the slope they are.
                for (from, len) in [(a0, p.fade_in), (b, -p.fade_out)] {
                    if len != 0.0 {
                        let to = from + len as f32 * self.pps;
                        frame.stroke(&Path::line(Point::new(from, y + h - 3.0), Point::new(to, y + 3.0)), Stroke::default().with_color(skin.soft(skin.text, 0.7)).with_width(1.25));
                    }
                }
                if (own || hot) && b - a0 > EDGE_PX * 3.0 {
                    for x in [a0 + 1.0, b - 5.0] {
                        frame.fill(&Path::rounded_rectangle(Point::new(x, y + h / 2.0 - 8.0), Size::new(4.0, 16.0), 2.0.into()), skin.soft(skin.accent, if own { 1.0 } else { 0.7 }));
                    }
                }
                let note = if p.muted { "Muted".to_string() } else if p.gain_db.abs() >= 0.05 { format!("{:+.1} dB", p.gain_db) } else { continue };
                let nw = note.chars().count() as f32 * 6.0 + 10.0;
                if b - a0.max(0.0) > nw + 20.0 {
                    let x = a0.max(0.0) + 8.0;
                    frame.fill(&Path::rounded_rectangle(Point::new(x, y + 4.0), Size::new(nw, 15.0), 4.0.into()), Color { a: 0.62, ..Color::BLACK });
                    frame.fill_text(canvas::Text { content: note, position: Point::new(x + 5.0, y + 11.5), color: Color::WHITE, size: 10.0.into(), font: skin.weight(Weight::Medium), align_y: iced::alignment::Vertical::Center, ..canvas::Text::default() });
                }
            }
        }

        // Transitions, on their cuts.
        let jy = self.join_y();
        for (s, a, b) in &joins {
            if *b < -8.0 || *a > w + 8.0 {
                continue;
            }
            let selected = self.e.is_selected(s.id);
            let hot = hovered == Some(s.id) || matches!(state.drag, Some(Drag::Join { id, .. } | Drag::JoinPress { id, .. }) if id == s.id);
            let shape = Path::rounded_rectangle(Point::new(*a, jy), Size::new(b - a, JOIN_H), 5.0.into());
            let fill = if selected { skin.accent } else { mix(skin.surface, skin.accent, if hot { 0.45 } else { 0.25 }) };
            let ink = if selected { skin.on_accent } else { skin.text };
            frame.fill(&shape, Color { a: 0.94, ..fill });
            frame.stroke(&shape, Stroke::default().with_color(if selected { skin.on_accent } else { skin.accent }).with_width(1.0));
            // Its mark: two clips meeting.
            let named = b - a > 96.0;
            let (mx, my) = (if named { a + 16.0 } else { (a + b) / 2.0 }, jy + JOIN_H / 2.0);
            let mark = Path::new(|p| {
                for d in [-1.0, 1.0] {
                    p.move_to(Point::new(mx + d * 5.5, my - 4.5));
                    p.line_to(Point::new(mx, my));
                    p.line_to(Point::new(mx + d * 5.5, my + 4.5));
                    p.close();
                }
            });
            frame.fill(&mark, ink);
            if named {
                frame.fill_text(canvas::Text {
                    content: ellipsize(s.kind.name(), ((b - a - 38.0) / 6.0) as usize),
                    position: Point::new(mx + 11.0, my),
                    color: ink,
                    size: 10.5.into(),
                    font: skin.weight(Weight::Medium),
                    align_y: iced::alignment::Vertical::Center,
                    ..canvas::Text::default()
                });
            }
            if (selected || hot) && b - a > EDGE_PX * 4.0 {
                for x in [a + 2.5, b - 4.5] {
                    frame.fill(&Path::rounded_rectangle(Point::new(x, jy + 5.0), Size::new(2.0, JOIN_H - 10.0), 1.0.into()), Color { a: 0.8, ..ink });
                }
            }
        }
        // A + on the cut near the pointer.
        if let (None, Some((_, c, on))) = (state.drag, state.hover.and_then(|p| self.plus_at(p))) {
            frame.fill(&Path::circle(c, PLUS_R + 1.5), Color { a: 0.5, ..Color::BLACK });
            frame.fill(&Path::circle(c, PLUS_R), if on { skin.accent } else { skin.surface });
            let ink = if on { skin.on_accent } else { skin.text };
            frame.fill_rectangle(Point::new(c.x - 4.5, c.y - 0.75), Size::new(9.0, 1.5), ink);
            frame.fill_rectangle(Point::new(c.x - 0.75, c.y - 4.5), Size::new(1.5, 9.0), ink);
        }

        // Music labels and selection.
        for m in &tl.music {
            let (a0, b) = (self.x(m.at), self.x(m.end()));
            if b < -8.0 || a0 > w + 8.0 {
                continue;
            }
            let a = a0.max(-8.0);
            let cw = (b.min(w + 8.0) - a - 2.0).max(1.0);
            let selected = self.e.is_selected(m.id);
            frame.stroke(
                &Path::rounded_rectangle(Point::new(a + 1.0, my), Size::new(cw, mh), 6.0.into()),
                Stroke::default().with_color(if selected { skin.accent_alt } else if hovered == Some(m.id) { skin.soft(skin.accent_alt, 0.55) } else { hair }).with_width(if selected { 2.0 } else { 1.0 }),
            );
            if cw > 40.0 {
                frame.fill_text(canvas::Text {
                    content: m.name(),
                    position: Point::new(a.max(0.0) + 8.0, my + 3.0),
                    color: skin.text,
                    size: 10.5.into(),
                    font: skin.weight(Weight::Medium),
                    max_width: cw - 12.0,
                    ..canvas::Text::default()
                });
            }
        }
        // Texts.
        for (l, t) in self.loose().iter().filter(|l| l.text).filter_map(|l| Some((l, tl.text(l.id)?))) {
            let (a0, b) = (self.x(l.at), self.x(l.end));
            if b < -8.0 || a0 > w + 8.0 {
                continue;
            }
            let a = a0.max(-8.0);
            let cw = (b.min(w + 8.0) - a - 2.0).max(1.0);
            let selected = self.e.is_selected(l.id);
            let tint = super::hue::PINK;
            let shape = Path::rounded_rectangle(Point::new(a + 1.0, l.y), Size::new(cw, l.h), 5.0.into());
            frame.fill(&shape, mix(skin.surface, tint, if selected { 0.42 } else if hovered == Some(l.id) { 0.36 } else { 0.28 }));
            frame.stroke(&shape, Stroke::default().with_color(if selected { skin.accent } else { skin.soft(tint, 0.6) }).with_width(if selected { 2.0 } else { 1.0 }));
            if cw > 24.0 {
                frame.fill_text(canvas::Text {
                    content: ellipsize(&t.label(), ((cw - 14.0) / 6.2).max(1.0) as usize),
                    position: Point::new(a.max(0.0) + 8.0, l.y + l.h / 2.0),
                    color: skin.text,
                    size: 11.0.into(),
                    font: skin.weight(Weight::Medium),
                    align_y: iced::alignment::Vertical::Center,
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

        // A dragged clip follows the pointer; a line shows where it will land.
        if let Some(Drag::Move { id, x, grab }) = state.drag
            && let Some((_, a, b, i)) = self.spans().into_iter().find(|s| s.0 == id) {
                let bottom = rows.iter().filter(|r| matches!(r.0, Row_::Audio(_))).map(|r| r.1 + r.2).fold(video_y + VIDEO_H, f32::max);
                let to = self.drop_index(x);
                let stays = to == i || to == i + 1;
                let cx = self.x(tl.cuts()[to]);
                let mark = if stays { skin.soft(skin.muted, 0.6) } else { skin.accent };
                frame.fill(&Path::rounded_rectangle(Point::new(cx - 1.5, video_y - 2.0), Size::new(3.0, bottom - video_y + 4.0), 1.5.into()), mark);

                // Long clips shrink to a piece that is easy to aim with.
                let gw = (b - a - 2.0).clamp(24.0, 220.0);
                let gx = x - (grab / (b - a).max(1.0)) * gw;
                let gy = video_y - 6.0;
                let c = &tl.clips[i];
                let block = Path::rounded_rectangle(Point::new(gx, gy), Size::new(gw, VIDEO_H), 6.0.into());
                frame.fill(&Path::rounded_rectangle(Point::new(gx + 2.0, gy + 5.0), Size::new(gw, VIDEO_H), 8.0.into()), Color { a: 0.35, ..Color::BLACK });
                frame.fill(&block, skin.raised);
                if let Some(at) = self.e.assets.get(&c.source)
                    && let Some(still) = at.still_at(c.in_s) {
                        let sw = ((VIDEO_H - 6.0) * at.aspect.max(0.3)).min(gw - 6.0);
                        frame.draw_image(Rectangle::new(Point::new(gx + 3.0, gy + 3.0), Size::new(sw, VIDEO_H - 6.0)), canvas::Image::new(still.clone()));
                    }
                frame.stroke(&block, Stroke::default().with_color(skin.accent).with_width(2.0));
            }

        // Hover line, with its time on the ruler.
        if let (Some(p), None) = (state.hover, state.drag) {
            frame.fill_rectangle(Point::new(p.x.round(), 0.0), Size::new(1.0, full_h), skin.soft(skin.text, 0.18));
            if p.y < RULER_H + 4.0 {
                time_badge(frame, skin, p.x, 2.0, &fmt_tc(self.t(p.x)), skin.soft(skin.text, 0.85), skin.bg, w);
            }
        }

        // The part being trimmed away: a dim, striped ghost of the footage
        // that will go, with how much, until the drag ends.
        if let Some((g0, g1)) = self.e.ghost() {
            let (gx0, gx1) = (self.x(g0), self.x(g1));
            let top = video_y;
            let bottom = rows.iter().filter(|r| matches!(r.0, Row_::Audio(_))).map(|r| r.1 + r.2).fold(video_y + VIDEO_H, f32::max);
            let gw = (gx1 - gx0).max(1.0);
            frame.fill(&Path::rounded_rectangle(Point::new(gx0, top), Size::new(gw, bottom - top), 6.0.into()), skin.soft(skin.muted, 0.10));
            frame.stroke(
                &Path::rounded_rectangle(Point::new(gx0 + 0.5, top + 0.5), Size::new(gw - 1.0, bottom - top - 1.0), 6.0.into()),
                canvas::Stroke { line_dash: canvas::LineDash { segments: &[4.0, 3.0], offset: 0 }, ..canvas::Stroke::default().with_color(skin.soft(skin.muted, 0.55)).with_width(1.0) },
            );
            // Diagonal stripes, clipped to the ghost.
            let mut sx = gx0 - (bottom - top);
            while sx < gx1 {
                let (a, b) = (Point::new(sx.max(gx0), top + (sx.max(gx0) - sx)), Point::new((sx + bottom - top).min(gx1), top + ((sx + bottom - top).min(gx1) - sx)));
                frame.stroke(&Path::line(a, b), canvas::Stroke::default().with_color(skin.soft(skin.muted, 0.18)).with_width(1.0));
                sx += 9.0;
            }
            if gw > 40.0 {
                frame.fill_text(canvas::Text {
                    content: format!("−{:.1}s", g1 - g0),
                    position: Point::new(gx0 + gw / 2.0, top + VIDEO_H / 2.0),
                    color: skin.text,
                    size: 12.0.into(),
                    font: skin.weight(Weight::Semibold),
                    align_x: iced::widget::text::Alignment::Center,
                    align_y: iced::alignment::Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        }

        // While trimming, show exactly where the edge is.
        if let Some(Drag::TrimIn { id, .. } | Drag::TrimOut { id, .. }) = state.drag {
            let head = matches!(state.drag, Some(Drag::TrimIn { .. }));
            let edge = if let Some((a, b)) = tl.clips.iter().position(|c| c.id == id).map(|i| self.e.layout()[i]) {
                Some((if head { a } else { b }, if head { tl.clips.iter().find(|c| c.id == id).map(|c| c.in_s) } else { tl.clips.iter().find(|c| c.id == id).map(|c| c.out_s) }))
            } else {
                tl.music
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| (if head { m.at } else { m.end() }, Some(if head { m.in_s } else { m.out_s })))
                    .or_else(|| tl.text(id).map(|t| (if head { t.at } else { t.end() }, None)))
                    .or_else(|| tl.piece(id).map(|p| if head { (p.start, Some(p.from)) } else { (p.end, Some(p.to)) }))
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

        // How long a transition being resized or moved is, on its middle.
        if let Some(Drag::Join { id, .. }) = state.drag
            && let Some((s, a, b)) = joins.iter().find(|j| j.0.id == id) {
                time_badge(frame, skin, (a + b) / 2.0, 2.0, &format!("{:.2} s  ·  {:.2} + {:.2}", s.len(), s.cut - s.start, s.end - s.cut), skin.accent, skin.on_accent, w);
            }

        // The timeline's scrollbar, when zoomed in.
        let (_, sy, sh) = *rows.last().expect("scrollbar row");
        if let Some((tx, tw)) = self.thumb(w) {
            frame.fill(&Path::rounded_rectangle(Point::new(0.0, sy + 2.0), Size::new(w, sh - 4.0), ((sh - 4.0) / 2.0).into()), skin.wash(if skin.dark { 0.05 } else { 0.07 }));
            let active = matches!(state.drag, Some(Drag::Thumb { .. })) || state.hover.is_some_and(|p| p.y >= sy && p.x >= tx && p.x <= tx + tw);
            frame.fill(&Path::rounded_rectangle(Point::new(tx, sy + 1.0), Size::new(tw, sh - 2.0), ((sh - 2.0) / 2.0).into()), skin.soft(skin.muted, if active { 0.75 } else { 0.45 }));
            // Where the playhead is along the whole timeline.
            let span = self.e.span().max(1e-9);
            let px = (self.e.playhead / span) as f32 * w;
            frame.fill_rectangle(Point::new(px.round() - 0.5, sy), Size::new(2.0, sh), skin.accent);
        }

        // Playhead, or an arrow at the edge it is beyond.
        let px = self.x(self.e.playhead).round();
        if (-1.0..=w + 1.0).contains(&px) {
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
        } else {
            let right = px > w;
            let x = if right { w - 2.0 } else { 2.0 };
            let dir = if right { 1.0 } else { -1.0 };
            let arrow = Path::new(|b| {
                b.move_to(Point::new(x, 9.0));
                b.line_to(Point::new(x - dir * 8.0, 3.0));
                b.line_to(Point::new(x - dir * 8.0, 15.0));
                b.close();
            });
            frame.fill(&arrow, skin.accent);
        }
    }
}

/// A small timecode label on the ruler, kept inside the timeline.
#[allow(clippy::too_many_arguments)]
fn time_badge(frame: &mut Frame, skin: Skin, x: f32, y: f32, label: &str, bg: Color, fg: Color, width: f32) {
    let w = label.chars().count() as f32 * 6.7 + 12.0;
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
    super::tooltip_key(skin, control, what, key)
}

/// A little space between groups of toolbar buttons.
fn toolbar_gap<'a>(skin: Skin) -> El<'a> {
    container(container(space::vertical().height(18)).width(1).style(skin.fill(skin.hairline(), 0.0))).padding([0, 4]).into()
}

/// Mirrored peak bars across a block starting at `x0`, `w` wide, drawn
/// only where it is on a canvas `view_w` wide. `source_at` maps a pixel
/// offset in the block to a source time (before the start: silence) and how
/// loud it is there.
#[allow(clippy::too_many_arguments)]
fn draw_wave(frame: &mut Frame, wave: &[f32], x0: f32, w: f32, view_w: f32, y: f32, h: f32, source_at: impl Fn(f32) -> (f64, f32), color: Color) {
    if wave.is_empty() {
        return;
    }
    const STEP: f32 = 2.5;
    let mid = y + h / 2.0;
    let half = h / 2.0 - 3.0;
    // Bars sit on a grid anchored to the block, so they don't shimmer
    // while scrolling.
    let from = ((-x0).max(1.0) / STEP).floor() * STEP;
    let to = (w - 1.0).min(view_w - x0 + STEP);
    let path = Path::new(|b| {
        let mut px = from.max(1.0);
        while px < to {
            let (t, level) = source_at(px);
            if t >= 0.0 {
                let i = ((t * WAVE_RATE as f64) as usize).min(wave.len() - 1);
                let j = (i + 1).min(wave.len() - 1);
                let v = wave[i].max(wave[j]);
                // Loudness reads better on a gentle curve than linearly.
                let a = ((v * level).sqrt().min(1.0) * half).max(0.5);
                b.rectangle(Point::new(x0 + px, mid - a), Size::new(1.4, a * 2.0));
            }
            px += STEP;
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
    [0.02, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0].into_iter().find(|&s| s as f32 * pps >= 90.0).unwrap_or(1800.0)
}

fn fmt_ruler(t: f64, step: f64) -> String {
    let m = (t / 60.0).floor() as u64;
    let s = t - m as f64 * 60.0;
    if step < 0.1 {
        format!("{m}:{s:05.2}")
    } else if step < 1.0 {
        format!("{m}:{s:04.1}")
    } else {
        format!("{m}:{:02}", s.round() as u64)
    }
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
