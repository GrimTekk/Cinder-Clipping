//! The clip popup: the picture with a seeker (drawn as the clip's loudness),
//! the audio tracks to mute or solo, the clip's actions, and the quick trim
//! and chat-copy panes that take the actions' place.

use super::{button, icon, icon_button, El, Kind, Size};
use crate::app::{Cinder, Message};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use crate::viewer::{Share, Trim, ViewMsg, Viewer};
use crate::widgets::pressable;
use cinder_engine::media::share::Quality;
use iced::font::Weight;
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Path};
use iced::widget::{column, container, image, opaque, row, scrollable, space, stack, text, Row};
use iced::{Alignment, Color, ContentFit, Length, Point, Rectangle, Renderer, Size as Sz, Theme};
use std::sync::Arc;

fn msg(m: ViewMsg) -> Message {
    Message::View(m)
}

/// "0:03.4" for a time in seconds.
fn clock(t: f64) -> String {
    let t = t.max(0.0);
    format!("{}:{:04.1}", (t / 60.0) as u64, t % 60.0)
}

pub fn layer(app: &Cinder) -> Option<El<'_>> {
    let v = app.viewer.as_ref()?;
    if v.fullscreen {
        return Some(fullscreen(app, v));
    }
    let skin = app.skin;
    let item = app.library.iter().find(|i| i.path == v.path);
    let w = (app.window_width - 120.0).clamp(560.0, 1060.0);
    // The picture: as wide as the popup, never so tall it pushes the
    // actions off a small window.
    // What goes under it: the seeker, the tracks, and whichever pane is open.
    let pane_h = match (&v.trim, &v.share) {
        (Some(_), _) => 150.0,
        (None, Some(_)) => 285.0,
        _ => 105.0,
    };
    let below = 230.0 + pane_h + if tracks(app, v).is_some() { 56.0 } else { 0.0 };
    let pic_h = (w * 9.0 / 16.0).min(app.window_height - below).max(180.0);

    let title = item.map(|i| i.display_title()).unwrap_or_else(|| crate::library::file_name(&v.path));
    let mut facts = Vec::new();
    if let Some(info) = &v.info {
        if info.duration > 0.0 {
            facts.push(format!("{:.0}s", info.duration));
        }
        if info.width > 0 {
            facts.push(format!("{}×{}", info.width, info.height));
        }
    }
    if let Some(i) = item {
        facts.push(crate::library::human_bytes(i.bytes));
        facts.push(i.short_date());
    }
    let header = row![
        column![
            text(title).size(skin.type_size(Type::Heading) + 2.0).font(skin.type_font(Type::Heading)).wrapping(iced::widget::text::Wrapping::None),
            text(facts.join(" · ")).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(3)
        .width(Length::Fill)
        .clip(true),
        super::tooltip_key(skin, icon_button(skin, Icon::ChevronLeft, Some(msg(ViewMsg::Step(-1)))), "Previous", "←"),
        super::tooltip_key(skin, icon_button(skin, Icon::ChevronRight, Some(msg(ViewMsg::Step(1)))), "Next", "→"),
        super::tooltip_key(skin, icon_button(skin, Icon::X, Some(msg(ViewMsg::Close))), "Close", "Esc"),
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    let mut body = column![header, picture(app, v, pic_h), seeker(app, v)].spacing(skin.sp(1.25));
    if let Some(t) = tracks(app, v) {
        body = body.push(t);
    }
    let pane: El<'_> = match (&v.trim, &v.share) {
        (Some(t), _) => trim_pane(app, v, *t),
        (None, Some(s)) => column![share_pane(app, v, s), link_pane(app, v)].spacing(skin.sp(1.0)).into(),
        _ => actions(app, v),
    };
    let t_pane = app.anim_progress(crate::app::Anim::ViewerPane);
    let body = body.push(super::reveal(pane, t_pane, 8.0, skin.popover_bg(), 0.0));

    let dialog = container(scrollable(body.padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()))
        // As much on the right as on the left, with the scrollbar in it.
        .padding(iced::Padding { right: (skin.sp(2.25) - Skin::SCROLL_ROOM).max(0.0), ..iced::Padding::new(skin.sp(2.25)) })
        .width(w)
        .max_height(app.window_height - 40.0)
        .style(skin.popover());
    let t = app.anim_progress(crate::app::Anim::Viewer);
    let backdrop = iced::widget::mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(skin.fill(Color { a: skin.alpha(0.6) * t, ..Color::BLACK }, 0.0)))
        .on_press(msg(ViewMsg::Close));
    let dialog = super::reveal(dialog, t, 16.0, skin.popover_bg(), skin.r_lg());
    Some(stack![backdrop, container(opaque(dialog)).center(Length::Fill)].into())
}

/// The video (or the screenshot), with a big play button while paused.
fn picture<'a>(app: &'a Cinder, v: &'a Viewer, h: f32) -> El<'a> {
    let skin = app.skin;
    let is_shot = crate::viewer::kind_of(app) == Some(cinder_core::cleanup::MediaKind::Screenshot);
    let media: El<'a> = if is_shot {
        image(iced::widget::image::Handle::from_path(&v.path)).content_fit(ContentFit::Contain).width(Length::Fill).height(Length::Fill).into()
    } else {
        match &v.frame {
            Some(f) => crate::video::surface(crate::video::Surface::ClipViewer, f.clone()),
            None => container(icon(Icon::Film, 28.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).into(),
        }
    };
    let framed = container(media).width(Length::Fill).height(h).clip(true).style(skin.media(skin.radius));
    if is_shot || !v.is_video() {
        return framed.into();
    }
    // Clicking the picture plays or pauses; while paused a round button
    // says so.
    let mut layers = stack![framed];
    if v.playing.is_none() {
        let play = container(icon(Icon::Play, 26.0, skin.on_accent)).center_x(64).center_y(64).style(skin.fill(Color { a: 0.92, ..skin.accent }, 32.0));
        layers = layers.push(container(play).center(Length::Fill));
    }
    pressable(layers).on_press(msg(ViewMsg::TogglePlay)).padding(0.0).width(Length::Fill).speed(skin.motion).style(skin.media_i()).into()
}

/// The seeker (with the trim range on it while trimming) and the time.
fn seeker<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let d = v.duration();
    if !v.is_video() {
        return space::vertical().height(0).into();
    }
    let h = match (v.wave.is_some(), v.trim.is_some()) {
        (true, true) => 44,
        (true, false) => 38,
        (false, true) => 30,
        (false, false) => 18,
    };
    let bar = Canvas::new(Scrub { skin, dur: d, at: v.playhead, range: v.trim.map(|t| (t.a, t.b)), wave: v.wave.clone(), rest: skin.wash(0.22) }).width(Length::Fill).height(h);
    let play = icon_button(skin, if v.playing.is_some() { Icon::Pause } else { Icon::Play }, Some(msg(ViewMsg::TogglePlay)));
    row![
        play,
        bar,
        text(format!("{} / {}", clock(v.playhead), clock(d))).size(skin.type_size(Type::Caption)).font(skin.mono()).style(skin.muted_text()),
        super::tooltip_key(skin, icon_button(skin, Icon::Maximize, Some(msg(ViewMsg::Fullscreen(true)))), "Fullscreen", "F"),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

/// The clip filling the screen: the picture on black, the title at the
/// top, and play, a full-width seeker, the time and "exit" along the bottom.
fn fullscreen<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let d = v.duration();
    let media: El<'a> = match &v.frame {
        Some(f) => crate::video::surface(crate::video::Surface::ClipViewer, f.clone()),
        None => container(icon(Icon::Film, 36.0, Color { a: 0.4, ..Color::WHITE })).center(Length::Fill).into(),
    };
    // Clicking the picture plays or pauses.
    let picture = pressable(container(media).width(Length::Fill).height(Length::Fill)).on_press(msg(ViewMsg::TogglePlay)).padding(0.0).width(Length::Fill).height(Length::Fill).style(|_| iced::widget::button::Style {
        background: None,
        text_color: Color::WHITE,
        border: iced::Border::default(),
        shadow: iced::Shadow::default(),
        snap: true,
    });
    let title = app.library.iter().find(|i| i.path == v.path).map(|i| i.display_title()).unwrap_or_else(|| crate::library::file_name(&v.path));
    let scrim = |a: f32| move |_: &Theme| iced::widget::container::Style { background: Some(Color { a, ..Color::BLACK }.into()), ..Default::default() };
    let top = container(
        row![
            text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)).style(Skin::colored(Color::WHITE)).width(Length::Fill),
            super::tooltip_key(skin, icon_button(skin, Icon::X, Some(msg(ViewMsg::Close))), "Close", ""),
        ]
        .align_y(Alignment::Center),
    )
    .padding([14, 22])
    .width(Length::Fill)
    .style(scrim(0.45));
    let bar = Canvas::new(Scrub { skin, dur: d, at: v.playhead, range: None, wave: v.wave.clone(), rest: Color { a: 0.32, ..Color::WHITE } }).width(Length::Fill).height(if v.wave.is_some() { 44 } else { 22 });
    let play = container(icon(if v.playing.is_some() { Icon::Pause } else { Icon::Play }, 20.0, skin.on_accent)).center_x(44).center_y(44).style(skin.fill(skin.accent, 22.0));
    let bottom = container(
        row![
            pressable(play).on_press(msg(ViewMsg::TogglePlay)).padding(0.0).speed(skin.motion).style(skin.media_i()),
            text(clock(v.playhead)).size(skin.type_size(Type::Label)).font(skin.mono()).style(Skin::colored(Color::WHITE)),
            bar,
            text(clock(d)).size(skin.type_size(Type::Label)).font(skin.mono()).style(Skin::colored(Color { a: 0.75, ..Color::WHITE })),
            super::tooltip_key(skin, icon_button(skin, Icon::Minimize, Some(msg(ViewMsg::Fullscreen(false)))), "Exit fullscreen", "Esc"),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
    .padding([14, 22])
    .width(Length::Fill)
    .style(scrim(0.55));
    let controls = column![top, space::vertical(), bottom].width(Length::Fill).height(Length::Fill);
    let screen = stack![picture, controls];
    opaque(container(screen).width(Length::Fill).height(Length::Fill).style(scrim(1.0)))
}

/// The clip's separate audio tracks: click one to mute it, the headphones
/// to hear it alone. Only for files with more than one track.
fn tracks<'a>(app: &'a Cinder, v: &'a Viewer) -> Option<El<'a>> {
    let skin = app.skin;
    let lanes = v.track_lanes();
    if lanes.is_empty() || !v.is_video() {
        return None;
    }
    let mut r = Row::new().spacing(6).align_y(Alignment::Center);
    r = r.push(text("Tracks").size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(56));
    for k in lanes {
        let Some(lane) = v.lane(k) else { continue };
        let heard = v.lane_heard(k);
        let sound = v.lane_has_sound(k);
        let tint = if heard { skin.text } else { skin.muted };
        let label = text(lane.title().to_string()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).style(Skin::colored(if sound { tint } else { skin.soft(tint, 0.55) }));
        let mute = pressable(
            container(row![icon(if heard { Icon::AudioLines } else { Icon::VolumeX }, 15.0, if heard { skin.accent } else { skin.muted }), label].spacing(7).align_y(Alignment::Center))
                .height(Length::Fill)
                .align_y(Alignment::Center),
        )
        .on_press(msg(ViewMsg::TrackMute(k)))
        .selected(heard)
        .padding([0.0, 10.0])
        .height(32)
        .speed(skin.motion)
        .style(skin.chip_i());
        let what = match (lane.muted, sound) {
            (true, _) => "Muted. Click to hear it",
            (false, false) => "No sound in this clip",
            (false, true) => "Click to mute",
        };
        let solo = pressable(container(icon(Icon::Headphones, 14.0, if lane.solo { skin.accent } else { skin.muted })).center_x(28).center_y(32))
            .on_press(msg(ViewMsg::TrackSolo(k)))
            .selected(lane.solo)
            .padding(0.0)
            .speed(skin.motion)
            .style(skin.chip_i());
        r = r.push(row![super::tooltip_key(skin, mute.into(), what, ""), super::tooltip_key(skin, solo.into(), if lane.solo { "Hear every track" } else { "Hear only this" }, "")].spacing(2));
    }
    if v.custom_mix() {
        r = r.push(space::horizontal()).push(button(skin, Kind::Ghost, Some(Icon::Undo2), "Hear all", Some(msg(ViewMsg::TracksReset)), Size::Sm));
    }
    Some(scrollable(r.padding(iced::Padding { bottom: 8.0, ..Default::default() })).direction(scrollable::Direction::Horizontal(Skin::scrollbar())).style(skin.scroll()).into())
}

/// What can be done with the clip, and (on request) its details.
fn actions<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let Some(item) = app.library.iter().find(|i| i.path == v.path) else { return space::vertical().height(0).into() };
    let p = &item.path;
    let video = item.is_video();
    let chip = |glyph: Icon, label: &'a str, m: Option<Message>| button(skin, Kind::Secondary, Some(glyph), label, m, Size::Md);
    let star = pressable(
        container(
            row![icon(Icon::Star, 18.0, if item.starred { super::hue::YELLOW } else { skin.muted }), text("Favourite").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .on_press(Message::ToggleStar(p.clone()))
    .selected(item.starred)
    .padding([0.0, 14.0])
    .height(skin.control_h())
    .speed(skin.motion)
    .style(skin.chip_i());
    let mut row1 = Row::new().spacing(8).align_y(Alignment::Center);
    if video {
        row1 = row1
            .push(chip(Icon::Scissors, "Trim", Some(msg(ViewMsg::TrimOpen))))
            .push(chip(Icon::Upload, "Share", Some(msg(ViewMsg::ShareOpen))))
            .push(chip(Icon::Film, "Edit", Some(Message::OpenInEditor(p.clone()))));
    }
    row1 = row1
        .push(star)
        .push(space::horizontal())
        .push(super::tooltip_key(skin, icon_button(skin, Icon::FolderOpen, Some(Message::Reveal(p.clone()))), "Show in folder", ""))
        .push(super::tooltip_key(skin, icon_button(skin, Icon::Trash2, Some(Message::TrashItem(p.clone()))), "Delete", "Del"));
    let toggle = pressable(
        row![
            icon(if v.details { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0, skin.muted),
            text("Details").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
            text("Name, game, tags, folder and file").size(skin.type_size(Type::Caption)).style(skin.faint_text()),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(msg(ViewMsg::Details(!v.details)))
    .padding([6.0, 6.0])
    .width(Length::Fill)
    .speed(skin.motion)
    .style(skin.row_i());
    let mut col = column![row1, super::divider(skin), toggle].spacing(skin.sp(1.0));
    if v.details {
        col = col.push(super::library::detail_groups(app, item));
    }
    col.into()
}

fn trim_pane<'a>(app: &'a Cinder, v: &'a Viewer, t: Trim) -> El<'a> {
    let skin = app.skin;
    let readout = |label: &'a str, value: String, accent: bool| -> El<'a> {
        column![
            text(label).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
            text(value).size(skin.type_size(Type::Body)).font(skin.mono()).style(Skin::colored(if accent { skin.accent } else { skin.text })),
        ]
        .spacing(2)
        .into()
    };
    let numbers = row![
        readout("Start", clock(t.a), false),
        space::horizontal(),
        readout("Length", clock(t.b - t.a), true),
        space::horizontal(),
        readout("End", clock(t.b), false),
    ]
    .align_y(Alignment::Center);
    let busy = t.busy;
    let looping = pressable(
        container(
            row![icon(if t.looping { Icon::Pause } else { Icon::Play }, 14.0, skin.text), text(if t.looping { "Stop preview" } else { "Preview" }).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .on_press(msg(ViewMsg::TrimLoop))
    .selected(t.looping)
    .padding([0.0, 14.0])
    .height(skin.control_h())
    .speed(skin.motion)
    .style(skin.chip_i());
    let buttons = row![
        looping,
        text("Drag the ends of the bar. Plays the kept part over and over.").size(skin.type_size(Type::Caption)).style(skin.faint_text()),
        space::horizontal(),
        button(skin, Kind::Ghost, None, "Cancel", (!busy).then_some(msg(ViewMsg::TrimClose)), Size::Md),
        button(skin, Kind::Secondary, None, "Replace original", (!busy).then_some(msg(ViewMsg::TrimSave(true))), Size::Md),
        button(skin, Kind::Primary, Some(Icon::Check), if busy { "Saving…" } else { "Save as new clip" }, (!busy).then_some(msg(ViewMsg::TrimSave(false))), Size::Md),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let _ = v;
    container(column![row![icon(Icon::Scissors, 16.0, super::hue::YELLOW), text("Trim").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold))].spacing(8), numbers, buttons].spacing(skin.sp(1.25)))
        .padding(skin.sp(1.5))
        .width(Length::Fill)
        .style(skin.well())
        .into()
}

fn share_pane<'a>(app: &'a Cinder, v: &'a Viewer, s: &'a Share) -> El<'a> {
    let skin = app.skin;
    let head = |sub: String| -> El<'a> {
        row![
            super::icon_tile(skin, Icon::Upload, super::hue::BLUE, 30.0),
            column![text("Share for Discord").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)), text(sub).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2).width(Length::Fill),
            icon_button(skin, Icon::X, Some(msg(ViewMsg::ShareClose))),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    };
    let body: El<'a> = match s {
        Share::Ask { fit, limit_mb } => {
            let bytes = std::fs::metadata(&v.path).map(|m| m.len()).unwrap_or(0);
            let (color, note) = match fit.quality {
                Quality::Great | Quality::Good => (skin.success, String::new()),
                Quality::Low => (skin.warning, " Trimming it shorter keeps more detail.".to_string()),
                Quality::Poor => (skin.recording, " It's long for this size: trim it first for a clip worth watching.".to_string()),
            };
            let why = if bytes > *limit_mb as u64 * 1024 * 1024 {
                format!("This clip is {}, over your {limit_mb} MB limit, so Cinder makes a smaller copy.", crate::library::human_bytes(bytes))
            } else {
                "Cinder makes a copy with only the tracks you're hearing.".to_string()
            };
            let sound: El<'a> = if v.custom_mix() {
                let names = v.heard_names();
                let line = if names.is_empty() { "Sound: none (every track is muted)".to_string() } else { format!("Sound: {}", names.join(", ")) };
                row![icon(Icon::AudioLines, 14.0, skin.muted), text(line).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(8).align_y(Alignment::Center).into()
            } else {
                space::vertical().height(0).into()
            };
            let replace: El<'a> = if v.custom_mix() {
                space::horizontal().width(0).into()
            } else {
                button(skin, Kind::Secondary, None, "Replace original", Some(msg(ViewMsg::ShareMake(true))), Size::Md)
            };
            column![
                head(why),
                row![
                    super::status_dot(skin, color, 8.0),
                    text(format!("{}p · {} fps · {}", fit.height, fit.fps, fit.quality.label())).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Medium)),
                    text(note).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                sound,
                row![
                    space::horizontal(),
                    button(skin, Kind::Ghost, None, "Cancel", Some(msg(ViewMsg::ShareClose)), Size::Md),
                    replace,
                    button(skin, Kind::Primary, Some(Icon::Check), "Save as new clip", Some(msg(ViewMsg::ShareMake(false))), Size::Md),
                ]
                .spacing(8),
            ]
            .spacing(skin.sp(1.25))
            .into()
        }
        Share::Working { progress, .. } => column![
            head(format!("Making the copy… {:.0}%", progress * 100.0)),
            super::progress_bar(skin, *progress, 6.0),
            row![space::horizontal(), button(skin, Kind::Ghost, None, "Cancel", Some(msg(ViewMsg::ShareCancel)), Size::Md)],
        ]
        .spacing(skin.sp(1.25))
        .into(),
        Share::Ready { path, bytes } => {
            let card = container(
                row![
                    icon(Icon::Film, 22.0, skin.accent),
                    column![
                        text(crate::library::file_name(path)).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
                        text(format!("Discord ready · {}", crate::library::human_bytes(*bytes))).size(skin.type_size(Type::Caption)).style(Skin::colored(skin.success)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            )
            .padding(skin.sp(1.5))
            .width(Length::Fill)
            .style(move |_: &Theme| iced::widget::container::Style {
                background: Some(skin.soft(skin.accent, 0.08).into()),
                border: iced::Border { color: Color { a: 0.6, ..skin.accent }, width: 1.5, radius: skin.radius.into() },
                ..Default::default()
            });
            column![
                head("Paste it into any Discord chat with Ctrl V, or drag it from its folder.".into()),
                card,
                row![
                    space::horizontal(),
                    button(skin, Kind::Secondary, Some(Icon::FolderOpen), "Show in folder", Some(Message::Reveal(path.clone())), Size::Md),
                    button(skin, Kind::Primary, Some(Icon::CopyPlus), "Copy for Discord", Some(msg(ViewMsg::ShareCopy)), Size::Md),
                ]
                .spacing(8),
            ]
            .spacing(skin.sp(1.25))
            .into()
        }
    };
    container(body).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()).into()
}

/// The clip on a public link: full quality, for as long as Cinder is open.
fn link_pane<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    use crate::links::{LinkMsg, LinkUi};
    use cinder_engine::link::Stage;
    let skin = app.skin;
    let link = |m: LinkMsg| Some(Message::Link(m));
    let clip = &v.path;
    let make = |label: &'static str| button(skin, Kind::Secondary, Some(Icon::Link), label, link(LinkMsg::Make(clip.clone(), v.picked_tracks())), Size::Md);
    let (sub, buttons): (String, Row<'a, Message>) = match app.links.get(clip) {
        Some(LinkUi::Live(url)) => (
            format!("Live while Cinder is open: {}", url.trim_start_matches("https://")),
            row![
                button(skin, Kind::Ghost, None, "Stop link", link(LinkMsg::Stop(clip.clone())), Size::Md),
                button(skin, Kind::Primary, Some(Icon::CopyPlus), "Copy link", link(LinkMsg::Copy(clip.clone())), Size::Md),
            ],
        ),
        Some(LinkUi::Working { stage, .. }) => (
            match stage {
                Stage::Video(p) if *p > 0.0 => format!("Making a version that plays in any browser… {:.0}%", p * 100.0),
                Stage::Video(_) => "Checking the video…".into(),
                Stage::Tunnel => "Opening the Cloudflare tunnel. This takes a few seconds…".into(),
            },
            row![button(skin, Kind::Ghost, None, "Cancel", link(LinkMsg::Cancel(clip.clone())), Size::Md)],
        ),
        _ if !app.cloudflared => (
            match crate::links::install_command() {
                Some(c) => format!("Needs the cloudflared package, which isn't installed. Install it with: {c}"),
                None => "Needs the cloudflared package, which isn't installed.".into(),
            },
            row![install_button(skin)],
        ),
        Some(LinkUi::Failed(e)) => (e.clone(), row![make("Try again")]),
        None => ("Full quality, no size limit. Anyone with the link can watch while Cinder is open.".into(), row![make("Create link")]),
    };
    let tint = if matches!(app.links.get(clip), Some(LinkUi::Live(_))) { skin.success } else { super::hue::ORANGE };
    let body = row![
        super::icon_tile(skin, Icon::Link, tint, 30.0),
        column![text("Public link").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)), text(sub).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2).width(Length::Fill),
        buttons.spacing(8),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let bar: El<'a> = match app.links.get(clip) {
        Some(LinkUi::Working { stage: Stage::Video(p), .. }) if *p > 0.0 => super::progress_bar(skin, *p, 6.0),
        _ => return container(body).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()).into(),
    };
    container(column![body, bar].spacing(skin.sp(1.25))).padding(skin.sp(1.5)).width(Length::Fill).style(skin.well()).into()
}

/// Copies the command that installs cloudflared, or opens Cloudflare's
/// instructions where it isn't packaged.
pub fn install_button<'a>(skin: Skin) -> El<'a> {
    match crate::links::install_command() {
        Some(_) => button(skin, Kind::Secondary, Some(Icon::CopyPlus), "Copy command", Some(Message::Link(crate::links::LinkMsg::CopyInstallCommand)), Size::Md),
        None => button(skin, Kind::Secondary, Some(Icon::ExternalLink), "How to install", Some(Message::OpenUrl(crate::links::INSTALL_PAGE.into())), Size::Md),
    }
}

// ---- the seeker ---------------------------------------------------------------------------

struct Scrub {
    skin: Skin,
    dur: f64,
    at: f64,
    /// The trim range, with handles, while trimming.
    range: Option<(f64, f64)>,
    /// Loudness, 0..1 per slice of the clip, drawn as bars.
    wave: Option<Arc<Vec<f32>>>,
    /// Colour of the bars not played yet (or outside the trim range).
    rest: Color,
}

#[derive(Default)]
struct ScrubState {
    grab: Option<Grab>,
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Head,
    Start,
    End,
}

const HANDLE_W: f32 = 10.0;

impl Scrub {
    fn x(&self, t: f64, w: f32) -> f32 {
        if self.dur <= 0.0 { 0.0 } else { (t / self.dur) as f32 * w }
    }

    fn t(&self, x: f32, w: f32) -> f64 {
        ((x / w.max(1.0)).clamp(0.0, 1.0) as f64) * self.dur
    }
}

impl canvas::Program<Message> for Scrub {
    type State = ScrubState;

    fn update(&self, state: &mut ScrubState, event: &iced::Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Message>> {
        let w = bounds.width;
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                state.grab = Some(match self.range {
                    Some((a, _)) if (p.x - self.x(a, w)).abs() <= HANDLE_W => Grab::Start,
                    Some((a, b)) if (p.x - self.x(b, w)).abs() <= HANDLE_W && (p.x - self.x(a, w)).abs() > HANDLE_W => Grab::End,
                    _ => Grab::Head,
                });
                let t = self.t(p.x, w);
                Some(canvas::Action::publish(self.moved(state.grab?, t)).and_capture())
            }
            iced::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let g = state.grab?;
                let p = cursor.position_from(bounds.position())?;
                Some(canvas::Action::publish(self.moved(g, self.t(p.x, w))).and_capture())
            }
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.grab.take().map(|_| canvas::Action::request_redraw().and_capture())
            }
            _ => None,
        }
    }

    fn draw(&self, _: &ScrubState, renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let skin = self.skin;
        let mut f = Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width, bounds.height);
        if let Some(wave) = self.wave.as_deref().filter(|w| !w.is_empty()) {
            // Loudness bars: played (or kept) in the accent, the rest dim.
            let lit = |x: f32| match self.range {
                Some((a, b)) => x >= self.x(a, w) && x <= self.x(b, w),
                None => x <= self.x(self.at, w),
            };
            let inset = if self.range.is_some() { HANDLE_W / 2.0 } else { 0.0 };
            draw_wave(&mut f, wave, inset, w - 2.0 * inset, h, |x| if lit(x + inset) { skin.accent } else { self.rest });
            let px = self.x(self.at, w);
            match self.range {
                Some((a, b)) => {
                    for x in [self.x(a, w), self.x(b, w)] {
                        let hx = (x - HANDLE_W / 2.0).clamp(0.0, w - HANDLE_W);
                        f.fill(&Path::rounded_rectangle(Point::new(hx, 1.0), Sz::new(HANDLE_W, h - 2.0), 4.0.into()), skin.accent);
                        f.fill(&Path::rounded_rectangle(Point::new(hx + HANDLE_W / 2.0 - 1.0, h * 0.3), Sz::new(2.0, h * 0.4), 1.0.into()), skin.on_accent);
                    }
                    f.fill_rectangle(Point::new(px - 1.0, 0.0), Sz::new(2.0, h), skin.text);
                }
                None => {
                    f.fill_rectangle(Point::new(px - 1.0, 0.0), Sz::new(2.0, h), skin.text);
                    f.fill(&Path::circle(Point::new(px.clamp(5.0, w - 5.0), 5.0), 5.0), skin.text);
                }
            }
            return vec![f.into_geometry()];
        }
        let track_h = 6.0;
        let y = (h - track_h) / 2.0;
        f.fill(&Path::rounded_rectangle(Point::new(0.0, y), Sz::new(w, track_h), (track_h / 2.0).into()), skin.wash(0.12));
        match self.range {
            Some((a, b)) => {
                let (xa, xb) = (self.x(a, w), self.x(b, w));
                f.fill(&Path::rounded_rectangle(Point::new(xa, y), Sz::new((xb - xa).max(1.0), track_h), (track_h / 2.0).into()), Color { a: 0.75, ..skin.accent });
                for x in [xa, xb] {
                    let hx = (x - HANDLE_W / 2.0).clamp(0.0, w - HANDLE_W);
                    f.fill(&Path::rounded_rectangle(Point::new(hx, 1.0), Sz::new(HANDLE_W, h - 2.0), 4.0.into()), skin.accent);
                    f.fill(&Path::rounded_rectangle(Point::new(hx + HANDLE_W / 2.0 - 1.0, h * 0.3), Sz::new(2.0, h * 0.4), 1.0.into()), skin.on_accent);
                }
                let px = self.x(self.at, w);
                f.fill_rectangle(Point::new(px - 1.0, 0.0), Sz::new(2.0, h), skin.text);
            }
            None => {
                let px = self.x(self.at, w);
                f.fill(&Path::rounded_rectangle(Point::new(0.0, y), Sz::new(px.max(track_h), track_h), (track_h / 2.0).into()), skin.accent);
                f.fill(&Path::circle(Point::new(px.clamp(6.0, w - 6.0), h / 2.0), 7.0), skin.accent);
                f.fill(&Path::circle(Point::new(px.clamp(6.0, w - 6.0), h / 2.0), 3.0), skin.on_accent);
            }
        }
        vec![f.into_geometry()]
    }

    fn mouse_interaction(&self, state: &ScrubState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.grab.is_some() {
            return mouse::Interaction::Grabbing;
        }
        if let (Some((a, b)), Some(p)) = (self.range, cursor.position_in(bounds))
            && ((p.x - self.x(a, bounds.width)).abs() <= HANDLE_W || (p.x - self.x(b, bounds.width)).abs() <= HANDLE_W)
        {
            return mouse::Interaction::ResizingHorizontally;
        }
        if cursor.is_over(bounds) { mouse::Interaction::Pointer } else { mouse::Interaction::default() }
    }
}

/// Loudness as rounded bars, mirrored about the middle, `x0` to `x0 + w`.
/// Each bar shows the loudest slice under it, so short peaks stay visible.
fn draw_wave(f: &mut Frame, wave: &[f32], x0: f32, w: f32, h: f32, color: impl Fn(f32) -> Color) {
    const BAR: f32 = 2.0;
    const GAP: f32 = 1.5;
    let n = ((w + GAP) / (BAR + GAP)).floor().max(1.0) as usize;
    let len = wave.len();
    let mid = h / 2.0;
    for i in 0..n {
        let a = i * len / n;
        let b = ((i + 1) * len / n).max(a + 1).min(len);
        let v = wave[a.min(len - 1)..b].iter().cloned().fold(0.0f32, f32::max);
        let bh = (v * (h - 4.0)).max(2.0);
        let x = x0 + i as f32 * (BAR + GAP);
        f.fill(&Path::rounded_rectangle(Point::new(x, mid - bh / 2.0), Sz::new(BAR, bh), (BAR / 2.0).into()), color(x));
    }
}

impl Scrub {
    fn moved(&self, g: Grab, t: f64) -> Message {
        match (g, self.range) {
            (Grab::Start, Some((_, b))) => msg(ViewMsg::TrimRange(t.min(b - 0.5), b)),
            (Grab::End, Some((a, _))) => msg(ViewMsg::TrimRange(a, t.max(a + 0.5))),
            _ => msg(ViewMsg::Seek(t)),
        }
    }
}
