//! The clip popup: its title, tags and game, the picture with a seeker
//! (drawn as the clip's loudness), the audio tracks to mute, the clip's
//! actions and its file. Trimming takes the actions' place; sharing and
//! converting are popups of their own that take the clip's.

use super::{button, icon, icon_button, El, Kind, Size};
use crate::app::{Cinder, Message};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use crate::viewer::{Field, Share, Sheet, Trim, ViewMsg, Viewer, EDIT_INPUT, TAG_INPUT};
use crate::widgets::pressable;
use cinder_engine::media::mux::ConvertTarget;
use iced::font::Weight;
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Path};
use iced::widget::{column, container, image, opaque, row, scrollable, space, stack, text, text_input, Row};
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
    use crate::transitions::{inert, Shown};
    let Shown { it: v, t, leaving } = app.viewer.shown(app.now)?;
    if v.fullscreen {
        return Some(fullscreen(app, v));
    }
    let skin = app.skin;
    let sheet = v.sheet.shown(app.now);
    // One popup turns into the other, over the same dimmed window.
    let over = sheet.as_ref().map_or(0.0, |s| s.t);
    let open = v.sheet.is_some();
    let close = if open { ViewMsg::SheetClose } else { ViewMsg::Close };
    let backdrop = iced::widget::mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(skin.fill(Color { a: skin.alpha(0.6) * t, ..Color::BLACK }, 0.0)))
        .on_press(msg(close))
        .interaction(iced::mouse::Interaction::Idle);
    let nothing = || -> El<'_> { space::horizontal().width(0).into() };
    let clip: El<'_> = if over < 1.0 { opaque(main(app, v)) } else { nothing() };
    let sheet: El<'_> = match sheet {
        Some(s) => opaque(match *s.it {
            Sheet::Share => share_sheet(app, v),
            Sheet::Convert { target, elsewhere } => convert_sheet(app, v, target, elsewhere),
        }),
        None => nothing(),
    };
    let panel = crate::transitions::morph(clip, sheet, over, open, t, skin);
    Some(inert(stack![backdrop, panel], leaving).into())
}

/// The clip itself: what the popup opens with.
fn main<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let item = app.library.iter().find(|i| i.path == v.path);
    let w = (app.window_width - 120.0).clamp(560.0, 1060.0);
    // The picture: as wide as the popup, never so tall that what goes under
    // it doesn't fit: the seeker, the tracks, and whichever pane is open.
    let tracks = tracks(app, v);
    let under = 190.0;
    // (Its place is kept until the file has been read.)
    let tracks = tracks.or_else(|| (v.info.is_none() && item.is_some_and(|i| i.is_video() && i.audio_tracks > 1)).then(|| space::vertical().height(40).into()));
    // The tags to choose from take their room from the picture.
    let tags = v.tagging.shown(app.now).map_or(0.0, |s| s.t) * 100.0;
    let below = 232.0 + under + tags + if tracks.is_some() { 50.0 } else { 0.0 };
    // A wide one is shorter, rather than leave gaps.
    let wide = shape(app, v).max(16.0 / 9.0);
    let pic_h = ((w - 2.0 * skin.sp(2.25)) / wide).min(app.window_height - below).max(170.0);

    let mut body = column![head(app, v, item, w), picture(app, v, pic_h), seeker(app, v)].spacing(skin.sp(1.25)).push(tracks);
    let pane: El<'_> = match (&v.trim, item) {
        (Some(t), _) => trim_pane(app, *t, w),
        (None, Some(i)) => column![actions(app, i), super::divider(skin), about(app, v, i)].spacing(skin.sp(1.25)).into(),
        (None, None) => space::vertical().height(0).into(),
    };
    let t_pane = app.anim_progress(crate::app::Anim::ViewerPane);
    body = body.push(crate::transitions::reveal(pane, t_pane, 8.0, skin.popover_bg()));
    container(scrollable(body.padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()))
        // As much on the right as on the left, with the scrollbar in it.
        .padding(iced::Padding { right: (skin.sp(2.25) - Skin::SCROLL_ROOM).max(0.0), ..iced::Padding::new(skin.sp(2.25)) })
        .width(w)
        .max_height(app.window_height - 40.0)
        .into()
}

/// A field typed in where its words are shown.
fn typing<'a>(skin: Skin, words: &str, hint: &str, size: f32, width: f32) -> El<'a> {
    row![
        text_input(hint, words).id(EDIT_INPUT).on_input(|s| msg(ViewMsg::EditInput(s))).on_submit(msg(ViewMsg::EditDone)).padding([4, 10]).size(size).width(width).style(skin.input()),
        super::tooltip_key(skin, icon_button(skin, Icon::Check, Some(msg(ViewMsg::EditDone))), "Keep", "Enter"),
        super::tooltip_key(skin, icon_button(skin, Icon::X, Some(msg(ViewMsg::EditCancel))), "Leave it as it was", "Esc"),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .into()
}

/// The title, then the game and the tags, with a way to change each.
fn head<'a>(app: &'a Cinder, v: &'a Viewer, item: Option<&'a crate::library::LibraryItem>, w: f32) -> El<'a> {
    let skin = app.skin;
    let size = skin.type_size(Type::Heading) + 2.0;
    let title = item.map(|i| i.display_title()).unwrap_or_else(|| crate::library::file_name(&v.path));
    let edit = v.edit.as_ref().map(|(f, s)| (*f, s.as_str()));
    let name: El<'a> = match edit {
        Some((Field::Title, s)) => typing(skin, s, "Title", size - 1.0, (w * 0.5).min(460.0)),
        _ => {
            let room = ((w - 260.0) / (size * 0.56)) as usize;
            let words = text(super::editor::ellipsize(&title, room)).size(size).font(skin.type_font(Type::Heading)).wrapping(iced::widget::text::Wrapping::None);
            let mut r = Row::new().spacing(4).align_y(Alignment::Center);
            if item.is_some() {
                r = r
                    .push(iced::widget::mouse_area(words).on_double_click(msg(ViewMsg::Edit(Field::Title))))
                    .push(space::horizontal().width(4))
                    .push(super::tooltip_key(skin, icon_button(skin, Icon::Pencil, Some(msg(ViewMsg::Edit(Field::Title)))), "Change the title", ""))
                    .push(super::tooltip_key(skin, icon_button(skin, Icon::Tag, Some(msg(ViewMsg::Tagging(!v.tagging.is_some())))), if v.tagging.is_some() { "Done with tags" } else { "Add tags" }, ""));
            } else {
                r = r.push(words);
            }
            r.into()
        }
    };
    let nav = row![
        super::tooltip_key(skin, icon_button(skin, Icon::ChevronLeft, Some(msg(ViewMsg::Step(-1)))), "Previous", "←"),
        super::tooltip_key(skin, icon_button(skin, Icon::ChevronRight, Some(msg(ViewMsg::Step(1)))), "Next", "→"),
        super::tooltip_key(skin, icon_button(skin, Icon::X, Some(msg(ViewMsg::Close))), "Close", "Esc"),
    ]
    .spacing(4);
    let top = row![container(name).width(Length::Fill).height(32).align_y(Alignment::Center).clip(true), nav].spacing(8).align_y(Alignment::Center);
    let Some(item) = item else { return top.into() };

    let game: El<'a> = match edit {
        Some((Field::Game, s)) => typing(skin, s, "Which game is this?", skin.type_size(Type::Label), 220.0),
        _ => {
            let tint = if item.game.is_empty() { skin.muted } else { super::hue::of(&item.game) };
            let label = if item.game.is_empty() { "Add game".to_string() } else { item.game.clone() };
            let plaque = pressable(row![icon(Icon::Gamepad2, 15.0, tint), text(label).size(skin.type_size(Type::Caption) + 0.5).font(skin.weight(Weight::Semibold)).style(Skin::colored(tint))].spacing(7).align_y(Alignment::Center))
                .on_press(msg(ViewMsg::Edit(Field::Game)))
                .padding([4.0, 10.0])
                .speed(skin.motion)
                .style(move |i| iced::widget::button::Style {
                    background: Some(skin.soft(tint, 0.13 + 0.08 * i.hover).into()),
                    border: iced::Border { color: Color { a: 0.30 + 0.25 * i.hover, ..tint }, width: 1.0, radius: skin.r_sm().into() },
                    text_color: tint,
                    ..Default::default()
                });
            super::tooltip_key(skin, plaque.into(), if item.game.is_empty() { "Which game is this?" } else { "Change the game" }, "")
        }
    };
    let mut under = Row::new().spacing(6).align_y(Alignment::Center).push(game);
    for t in &item.tags {
        under = under.push(super::tooltip_key(skin, tag_chip(skin, t, false, msg(ViewMsg::TagFind(t.clone()))), "Show everything with this tag", ""));
    }
    let mut col = column![top, under.wrap()].spacing(6);
    if let Some(s) = v.tagging.shown(app.now) {
        col = col.push(crate::transitions::inert(crate::transitions::fold(tag_drawer(app, v, item), s.t), s.leaving));
    }
    col.into()
}

fn tag_chip<'a>(skin: Skin, tag: &str, on: bool, m: Message) -> El<'a> {
    pressable(row![icon(if on { Icon::Check } else { Icon::Tag }, 12.0, if on { skin.accent } else { skin.muted }), text(tag.to_string()).size(skin.type_size(Type::Caption) + 0.5).font(skin.weight(Weight::Medium))].spacing(6).align_y(Alignment::Center))
        .on_press(m)
        .selected(on)
        .padding([4.0, 10.0])
        .speed(skin.motion)
        .style(skin.chip_i())
        .into()
}

/// A new tag, or one used before: a click puts it on or takes it off.
fn tag_drawer<'a>(app: &'a Cinder, v: &'a Viewer, item: &'a crate::library::LibraryItem) -> El<'a> {
    let skin = app.skin;
    let has = |t: &str| item.tags.iter().any(|x| x.eq_ignore_ascii_case(t));
    let q = v.tag_draft.trim().to_lowercase();
    let known = crate::library::known_tags(&app.library);
    let chips: Vec<El<'a>> = known.iter().filter(|t| q.is_empty() || t.to_lowercase().contains(&q)).take(24).map(|t| tag_chip(skin, t, has(t), msg(ViewMsg::TagToggle(t.clone())))).collect();
    let none = chips.is_empty();
    let input = row![
        text_input("New tag, such as clutch or funny", &v.tag_draft)
            .id(TAG_INPUT)
            .on_input(|s| msg(ViewMsg::TagInput(s)))
            .on_submit(msg(ViewMsg::TagAdd))
            .padding([6, 10])
            .size(skin.type_size(Type::Label))
            .width(280)
            .style(skin.input()),
        button(skin, Kind::Secondary, Some(Icon::Plus), "Add", (!q.is_empty()).then_some(msg(ViewMsg::TagAdd)), Size::Sm),
        space::horizontal(),
        button(skin, Kind::Ghost, None, "Done", Some(msg(ViewMsg::Tagging(false))), Size::Sm),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut col = column![input].spacing(10);
    if !none {
        col = col.push(Row::with_children(chips).spacing(6).wrap());
    }
    container(col).padding(skin.sp(1.25)).width(Length::Fill).style(skin.well()).into()
}

/// How wide the capture is for its height: its still knows before the file
/// has been read, so nothing jumps when it has.
fn shape(app: &Cinder, v: &Viewer) -> f32 {
    let still = app.thumbs.get(&v.path).and_then(crate::pictures::aspect_of);
    still.or_else(|| v.info.as_ref().filter(|i| i.width > 0 && i.height > 0).map(|i| i.width as f32 / i.height as f32)).unwrap_or(16.0 / 9.0)
}

fn picture<'a>(app: &'a Cinder, v: &'a Viewer, h: f32) -> El<'a> {
    let skin = app.skin;
    let is_shot = crate::viewer::kind_of(app) == Some(cinder_core::cleanup::MediaKind::Screenshot);
    let radius = skin.radius;
    let small = app.stills.get(&v.path).map(|s| &s.handle).or_else(|| app.thumbs.get(&v.path));
    let aspect = shape(app, v);
    let fill = |h: iced::widget::image::Handle| image(h).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).border_radius(radius);
    // Its still, until the picture itself is there.
    let first: El<'a> = match small {
        Some(h) => fill(h.clone()).into(),
        None => container(icon(Icon::Film, 28.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).style(skin.media(radius)).into(),
    };
    let mut layers = stack![first];
    if is_shot {
        layers = layers.push(fill(iced::widget::image::Handle::from_path(&v.path)));
    } else if let Some(f) = &v.frame {
        layers = layers.push(crate::video::surface(crate::video::Surface::ClipViewer, f.clone(), crate::video::Look { radius, alpha: v.frame_in(app.now, skin.motion), ..Default::default() }));
    }
    let framed = |content: El<'a>| container(crate::pictures::framed(content, aspect)).width(Length::Fill).height(h).into();
    if is_shot || !v.is_video() {
        return framed(layers.into());
    }
    // Clicking the picture plays or pauses; while paused a round button
    // says so.
    if !v.looks_playing() {
        let play = container(icon(Icon::Play, 26.0, skin.on_accent)).center_x(64).center_y(64).style(skin.fill(Color { a: 0.92, ..skin.accent }, 32.0));
        layers = layers.push(container(play).center(Length::Fill));
    }
    framed(pressable(layers).on_press(msg(ViewMsg::TogglePlay)).padding(0.0).width(Length::Fill).height(Length::Fill).speed(skin.motion).style(skin.media_i()).into())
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
    let play = icon_button(skin, if v.looks_playing() { Icon::Pause } else { Icon::Play }, Some(msg(ViewMsg::TogglePlay)));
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
        Some(f) => crate::video::surface(crate::video::Surface::ClipViewer, f.clone(), Default::default()),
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

/// The clip's separate audio tracks: click one to mute it. Only for files with more than one track.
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
        r = r.push(super::tooltip_key(skin, mute.into(), what, ""));
    }
    Some(scrollable(r.padding(iced::Padding { bottom: 8.0, ..Default::default() })).direction(scrollable::Direction::Horizontal(Skin::scrollbar())).style(skin.scroll()).into())
}

/// What can be done with the clip.
fn actions<'a>(app: &'a Cinder, item: &'a crate::library::LibraryItem) -> El<'a> {
    let skin = app.skin;
    let p = &item.path;
    let chip = |glyph: Icon, label: &'a str, m: Message| button(skin, Kind::Secondary, Some(glyph), label, Some(m), Size::Md);
    let star = pressable(
        container(
            row![crate::widgets::star(item.starred, 18.0, skin.muted, super::hue::YELLOW, skin.motion), text("Favourite").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))]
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
    let mut r = Row::new().spacing(8).align_y(Alignment::Center);
    if item.is_video() {
        r = r
            .push(chip(Icon::Scissors, "Trim", msg(ViewMsg::TrimOpen)))
            .push(chip(Icon::Film, "Edit", Message::OpenInEditor(p.clone())))
            .push(chip(Icon::Upload, "Share", msg(ViewMsg::ShareOpen)))
            .push(chip(Icon::FileOutput, "Convert", msg(ViewMsg::ConvertOpen)));
    }
    r.push(star)
        .push(space::horizontal())
        .push(super::tooltip_key(skin, icon_button(skin, Icon::FolderOpen, Some(Message::Reveal(p.clone()))), "Show in folder", ""))
        .push(super::tooltip_key(skin, icon_button(skin, Icon::Trash2, Some(Message::TrashItem(p.clone()))), "Delete", "Del"))
        .into()
}

/// The facts about the file, then its name and folder to change.
fn about<'a>(app: &'a Cinder, v: &'a Viewer, item: &'a crate::library::LibraryItem) -> El<'a> {
    let skin = app.skin;
    let mut facts: Vec<(&'a str, String)> = Vec::new();
    if let Some(d) = item.duration.or(v.info.as_ref().map(|i| i.duration)).filter(|d| *d > 0.0) {
        facts.push(("Length", crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))));
    }
    if item.width > 0 {
        let fps = v.info.as_ref().map(|i| i.fps.round()).filter(|f| *f > 1.0 && item.is_video()).map(|f| format!(" · {f:.0} fps")).unwrap_or_default();
        facts.push(("Picture", format!("{}×{}{fps}", item.width, item.height)));
    }
    facts.push(("Size", crate::library::human_bytes(item.bytes)));
    facts.push(("Format", item.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default()));
    if item.is_video() && item.audio_tracks > 0 {
        facts.push(("Sound", format!("{} track{}", item.audio_tracks, if item.audio_tracks == 1 { "" } else { "s" })));
    }
    facts.push(("Saved", item.when()));
    let label = |l: &'a str| text(l).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let info = Row::with_children(facts.into_iter().map(|(k, val)| column![label(k), text(val).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(iced::widget::text::Wrapping::None)].spacing(1).into())).spacing(skin.sp(3.0));

    let stem = item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let draft = app.rename_draft.trim();
    let changed = draft != stem && !draft.is_empty();
    let path = item.path.clone();
    let choices = super::library::folder_choices(app, move |f| Message::MoveToFolder(path.clone(), f));
    let at = item.folder.as_ref().map_or(Some(0), |f| choices.iter().position(|(_, l, _)| l == f));
    let (mark, name) = match &item.folder {
        Some(f) => (super::library::folder_mark(app, f), f.clone()),
        None => (super::dropdown::Mark::Icon(Icon::Folder, skin.muted), "No folder".into()),
    };
    let mut file = Row::new().spacing(8).align_y(Alignment::Center).push(label("File name")).push(
        text_input("File name", &app.rename_draft).on_input(Message::RenameDraft).on_submit(Message::CommitRename).padding([7, 11]).size(skin.type_size(Type::Label)).width(Length::Fill).style(skin.input()),
    );
    file = file.push(button(skin, Kind::Secondary, None, "Rename", changed.then_some(Message::CommitRename), Size::Md));
    let file = file.push(space::horizontal().width(4)).push(label("Folder")).push(super::dropdown::marked(skin, Some(mark), name, choices, at));
    let mut col = column![info, file].spacing(skin.sp(1.25));
    match v.edit.as_ref() {
        Some((Field::Note, s)) => col = col.push(typing(skin, s, "Anything to remember", skin.type_size(Type::Label), 420.0)),
        _ if !item.notes.is_empty() => {
            let note = pressable(row![label("Note"), text(item.notes.clone()).size(skin.type_size(Type::Label))].spacing(10)).on_press(msg(ViewMsg::Edit(Field::Note))).padding([4.0, 6.0]).width(Length::Fill).speed(skin.motion).style(skin.row_i());
            col = col.push(note);
        }
        _ => {}
    }
    col.into()
}

fn trim_pane<'a>(app: &'a Cinder, t: Trim, w: f32) -> El<'a> {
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
        // (No room for it in a small window.)
        container(text(if w > 900.0 { "Drag the ends of the bar. Plays the kept part over and over." } else { "" }).size(skin.type_size(Type::Caption)).style(skin.faint_text())).width(Length::Fill),
        button(skin, Kind::Ghost, None, "Cancel", (!busy).then_some(msg(ViewMsg::TrimClose)), Size::Md),
        button(skin, Kind::Secondary, None, "Replace original", (!busy).then_some(msg(ViewMsg::TrimSave(true))), Size::Md),
        button(skin, Kind::Primary, Some(Icon::Check), if busy { "Saving…" } else { "Save as new clip" }, (!busy).then_some(msg(ViewMsg::TrimSave(false))), Size::Md),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    container(column![row![icon(Icon::Scissors, 16.0, super::hue::YELLOW), text("Trim").size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold))].spacing(8), numbers, buttons].spacing(skin.sp(1.25)))
        .padding(skin.sp(1.5))
        .width(Length::Fill)
        .style(skin.well())
        .into()
}

/// The top of a popup that took the clip's place.
fn sheet_head<'a>(app: &'a Cinder, v: &'a Viewer, title: &'a str) -> El<'a> {
    let skin = app.skin;
    let clip = app.library.iter().find(|i| i.path == v.path).map(|i| i.display_title()).unwrap_or_else(|| crate::library::file_name(&v.path));
    row![
        column![
            text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading)),
            text(super::editor::ellipsize(&clip, 52)).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(2)
        .width(Length::Fill),
        icon_button(skin, Icon::X, Some(msg(ViewMsg::SheetClose))),
    ]
    .align_y(Alignment::Center)
    .into()
}

const SHEET_W: f32 = 500.0;

/// The two ways a clip gets to people: a link, and the file for a chat.
fn share_sheet<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let col = column![sheet_head(app, v, "Share"), crate::transitions::settle(skin, "link", link_part(app, v)), super::divider(skin), chat_part(app, v)].spacing(skin.sp(1.75));
    let body = scrollable(col.padding(iced::Padding { right: Skin::SCROLL_ROOM, ..Default::default() })).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll());
    container(body)
        .padding(iced::Padding { right: (skin.sp(2.5) - Skin::SCROLL_ROOM).max(0.0), ..iced::Padding::new(skin.sp(2.5)) })
        .width(SHEET_W)
        .max_height(app.window_height - 40.0)
        .into()
}

/// The clip for a chat: a picture to drag into it, and a button that copies.
fn chat_part<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    let skin = app.skin;
    let limit = app.config.storage.share_limit_mb;
    let ready = matches!(v.share, Some(Share::Ready { .. }));
    let t = app.anim_progress(crate::app::Anim::ShareStep);
    let drag = ready && v.draggable;
    // As large as the window has room for.
    let h = (app.window_height - 460.0).clamp(110.0, 210.0);
    let w = (h * 16.0 / 9.0).round();
    let still: El<'a> = match app.thumbs.get(&v.path) {
        Some(p) => image(p.clone()).content_fit(ContentFit::Cover).border_radius(skin.r_sm()).width(Length::Fill).height(Length::Fill).into(),
        None => container(icon(Icon::Film, 28.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).into(),
    };
    let scrim = move |a: f32| skin.fill(Color { a, ..Color::BLACK }, skin.r_sm());
    let mut layers = stack![still];
    if let Some(Share::Working { progress, .. }) = &v.share {
        let words = if *progress > 0.0 { format!("Making a copy that fits… {:.0}%", progress * 100.0) } else { "Getting it ready…".to_string() };
        layers = layers.push(
            container(column![text(words).size(skin.type_size(Type::Caption)).style(Skin::colored(Color::WHITE)), super::portion_bar(skin, *progress, skin.accent, Color { a: 0.25, ..Color::WHITE }, 4.0)].spacing(8).width(w * 0.7).align_x(Alignment::Center))
                .center(Length::Fill)
                .style(scrim(0.6 * t)),
        );
    } else if ready && t < 1.0 {
        layers = layers.push(container(space::horizontal()).width(Length::Fill).height(Length::Fill).style(scrim(0.6 * (1.0 - t))));
    }
    if v.duration() > 0.0 {
        let time = container(text(crate::app::fmt_duration(std::time::Duration::from_secs_f64(v.duration()))).size(skin.type_size(Type::Overline) + 0.5).font(skin.mono())).padding([3, 7]).style(skin.scrim_badge());
        layers = layers.push(container(time).padding(6).align_right(Length::Fill).align_bottom(Length::Fill));
    }
    let (words, tint): (String, Color) = match &v.share {
        Some(Share::Failed(e)) => (e.clone(), skin.recording),
        Some(Share::Ready { bytes, poor: true, .. }) => (format!("{} · it's long for {limit} MB, so it won't look sharp. Trim it first for a better one.", crate::library::human_bytes(*bytes)), skin.warning),
        Some(Share::Ready { bytes, path, .. }) if *path == v.path => (format!("{} · the clip itself", crate::library::human_bytes(*bytes)), skin.muted),
        Some(Share::Ready { bytes, .. }) => (format!("{} · a copy that fits {limit} MB", crate::library::human_bytes(*bytes)), skin.muted),
        Some(Share::Working { .. }) => ("It's copied when it's ready.".to_string(), skin.muted),
        None => {
            let fit = v.info.as_ref().map(|i| cinder_engine::media::share::plan(i.duration, i.height, i.fps, app.config.storage.share_limit_bytes()));
            let look = fit.map(|f| format!("{}p at {} fps, ", f.height, f.fps)).unwrap_or_default();
            (format!("As a copy: {look}under {limit} MB. Deleted after a day."), skin.muted)
        }
    };
    let title = if !ready { "Post this clip in Discord" } else if v.draggable { "Drag this clip into any Discord chat" } else { "Paste this clip into any Discord chat" };
    let inside = container(
        column![
            container(layers).width(w).height(h),
            crate::transitions::reveal(column![text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)), text(words).size(skin.type_size(Type::Caption)).style(Skin::colored(tint)).align_x(Alignment::Center)].spacing(3).align_x(Alignment::Center), t, 4.0, skin.popover_bg()),
        ]
        .spacing(skin.sp(1.25))
        .align_x(Alignment::Center),
    )
    .padding(skin.sp(1.75))
    .center_x(Length::Fill);
    let edge = Canvas::new(Dashes { color: if drag { skin.accent } else { Color { a: 0.35, ..skin.muted } }, radius: skin.radius }).width(Length::Fill).height(Length::Fill);
    let card = pressable(stack![inside, edge]).padding(0.0).width(Length::Fill).speed(skin.motion).style(move |i| iced::widget::button::Style {
        background: Some(skin.soft(skin.accent, if drag { 0.05 + 0.06 * i.hover } else { 0.0 }).into()),
        border: iced::Border { radius: skin.radius.into(), ..Default::default() },
        text_color: skin.text,
        ..Default::default()
    });
    let card: El<'a> = if drag { iced::widget::mouse_area(card.on_down(msg(ViewMsg::DragOut)).on_press(Message::Noop)).interaction(iced::mouse::Interaction::Grab).into() } else { card.into() };
    let sound: Option<El<'a>> = v.custom_mix().then(|| {
        let names = v.heard_names();
        let line = if names.is_empty() { "No sound: every track is muted".to_string() } else { format!("With the sound you hear: {}", names.join(", ")) };
        row![icon(Icon::AudioLines, 14.0, skin.muted), text(line).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(8).align_y(Alignment::Center).into()
    });
    let (file, act) = match &v.share {
        Some(Share::Ready { path, bytes, .. }) => (
            Some(Message::Reveal(path.clone())),
            button(skin, Kind::Primary, Some(Icon::CopyPlus), &format!("Copy for Discord · {}", crate::library::human_bytes(*bytes)), Some(msg(ViewMsg::ShareCopy)), Size::Md),
        ),
        Some(Share::Working { .. }) => (None, button(skin, Kind::Secondary, Some(Icon::X), "Stop", Some(msg(ViewMsg::ShareStop)), Size::Md)),
        o => (None, button(skin, Kind::Primary, Some(Icon::Plus), if o.is_some() { "Try again" } else { "Make a copy for Discord" }, v.info.is_some().then_some(msg(ViewMsg::ShareMake)), Size::Md)),
    };
    // (Only once there is one of its own to show.)
    let mut foot = Row::new().align_y(Alignment::Center);
    if file.is_some() {
        foot = foot.push(button(skin, Kind::Ghost, Some(Icon::FolderOpen), "Show file", file, Size::Md));
    }
    column![card]
        .push(sound)
        .push(crate::transitions::reveal(foot.push(space::horizontal()).push(act), t, 0.0, skin.popover_bg()))
        .spacing(skin.sp(1.25))
        .into()
}

/// A dashed outline around something to pick up.
struct Dashes {
    color: Color,
    radius: f32,
}

impl canvas::Program<Message> for Dashes {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let path = Path::rounded_rectangle(Point::new(1.0, 1.0), Sz::new(bounds.width - 2.0, bounds.height - 2.0), self.radius.into());
        f.stroke(&path, canvas::Stroke { style: self.color.into(), width: 1.5, line_dash: canvas::LineDash { segments: &[7.0, 6.0], offset: 0 }, ..Default::default() });
        vec![f.into_geometry()]
    }
}

/// The clip on a public link: full quality, for as long as Cinder is open.
fn link_part<'a>(app: &'a Cinder, v: &'a Viewer) -> El<'a> {
    use crate::links::{LinkMsg, LinkUi};
    use cinder_engine::link::Stage;
    let skin = app.skin;
    let link = |m: LinkMsg| Some(Message::Link(m));
    let clip = &v.path;
    let label = |s: &'a str| text(s).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold));
    let caption = |s: String| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let make = |label: &'static str| button(skin, Kind::Primary, Some(Icon::Link), label, link(LinkMsg::Make(clip.clone(), v.picked_tracks())), Size::Md);
    let line = |words: String, b: El<'a>| -> El<'a> { row![column![label("Public link"), caption(words)].spacing(3).width(Length::Fill), b].spacing(14).align_y(Alignment::Center).into() };
    match app.links.get(clip) {
        Some(LinkUi::Live(url)) => {
            let shown = url.trim_start_matches("https://");
            let address = container(
                row![
                    text(super::editor::ellipsize(shown, 38)).size(skin.type_size(Type::Caption) + 0.5).font(skin.mono()).wrapping(iced::widget::text::Wrapping::None).width(Length::Fill),
                    button(skin, Kind::Primary, Some(Icon::CopyPlus), "Copy link", link(LinkMsg::Copy(clip.clone())), Size::Sm),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(iced::Padding { left: 12.0, right: 6.0, top: 6.0, bottom: 6.0 })
            .width(Length::Fill)
            .style(skin.well());
            let renew = button(skin, Kind::Ghost, None, if v.renew_asked { "Stop the old one?" } else { "New link" }, Some(msg(ViewMsg::RenewLink)), Size::Sm);
            column![
                row![super::status_dot(skin, skin.success, 8.0), label("Public link"), space::horizontal(), renew, button(skin, Kind::Ghost, None, "Stop link", link(LinkMsg::Stop(clip.clone())), Size::Sm)].spacing(8).align_y(Alignment::Center),
                address,
                caption("Anyone with it can watch, in full quality, while Cinder is open.".into()),
            ]
            .spacing(8)
            .into()
        }
        Some(LinkUi::Working { stage, .. }) => {
            let cancel = button(skin, Kind::Ghost, None, "Cancel", link(LinkMsg::Cancel(clip.clone())), Size::Md);
            match stage {
                Stage::Video(p) if *p > 0.0 => column![line(format!("Making a version that plays in any browser… {:.0}%", p * 100.0), cancel), super::progress_bar(skin, *p, 5.0)].spacing(10).into(),
                Stage::Video(_) => line("Checking the video…".into(), cancel),
                Stage::Tunnel => line("Opening the Cloudflare tunnel. This takes a few seconds…".into(), cancel),
            }
        }
        _ if !app.cloudflared => line(
            match crate::links::install_command() {
                Some(c) => format!("Needs the cloudflared package, which isn't installed. Install it with: {c}"),
                None => "Needs the cloudflared package, which isn't installed.".into(),
            },
            install_button(skin),
        ),
        Some(LinkUi::Failed(e)) => line(e.clone(), make("Try again")),
        None => line("Full quality, no size limit. Anyone with the link can watch while Cinder is open.".into(), make("Create link")),
    }
}

/// The clip in another format, as a new clip or a file somewhere else.
fn convert_sheet<'a>(app: &'a Cinder, v: &'a Viewer, target: ConvertTarget, elsewhere: bool) -> El<'a> {
    let skin = app.skin;
    // (As high while it works as before.)
    let foot_h = skin.control_h() + 14.0;
    let job = app.converting.get(&v.path);
    let caption = |s: &'a str| text(s).size(skin.type_size(Type::Caption)).style(skin.muted_text());
    let over = |s: &'static str| text(s.to_uppercase()).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold)).style(skin.muted_text());
    let format = |t: ConvertTarget, glyph: Icon, name: &'a str, what: &'a str| -> El<'a> {
        let on = t == target;
        pressable(
            row![
                icon(glyph, 18.0, if on { skin.accent } else { skin.muted }),
                column![text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)), caption(what)].spacing(2).width(Length::Fill),
                if on { icon(Icon::Check, 16.0, skin.accent) } else { space::horizontal().width(16).into() },
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .on_press_maybe(job.is_none().then(|| msg(ViewMsg::ConvertSet(t, elsewhere))))
        .selected(on)
        .padding([10.0, 14.0])
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.status_tile_i(skin.accent))
        .into()
    };
    let formats = column![
        format(ConvertTarget::Mp4, Icon::Film, "MP4", "Plays almost anywhere. Every sound track is kept."),
        format(ConvertTarget::Mp4Share, Icon::Upload, "MP4 for sharing", "One sound track, for sites and apps that only play the first."),
        format(ConvertTarget::Mov, Icon::Video, "MOV", "For editors that like QuickTime files."),
    ]
    .spacing(8);
    let place = super::segmented_wide(skin, &[(false, "New clip in Cinder"), (true, "Save somewhere else")], elsewhere, move |e| if job.is_some() { Message::Noop } else { msg(ViewMsg::ConvertSet(target, e)) });
    let foot: El<'a> = match job {
        Some(j) => {
            let words = if j.progress >= 0.99 { "Finishing…".to_string() } else { format!("Converting… {:.0}%", j.progress * 100.0) };
            column![
                super::progress_bar(skin, j.progress, 6.0),
                row![text(words).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(Length::Fill), button(skin, Kind::Ghost, None, "Stop", Some(Message::ConvertCancel(v.path.clone())), Size::Md)].align_y(Alignment::Center),
            ]
            .spacing(8)
            .into()
        }
        None => row![
            container(caption("The picture isn't re-encoded, so nothing is lost.")).width(Length::Fill),
            button(skin, Kind::Ghost, None, "Cancel", Some(msg(ViewMsg::SheetClose)), Size::Md),
            button(skin, Kind::Primary, Some(Icon::FileOutput), if elsewhere { "Choose where…" } else { "Convert" }, Some(msg(ViewMsg::ConvertStart)), Size::Md),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
    };
    let mut col = column![
        sheet_head(app, v, "Convert"),
        column![over("Format"), formats].spacing(8),
        column![over("Where it goes"), place].spacing(8),
    ]
    .spacing(skin.sp(2.0));
    if v.custom_mix() {
        col = col.push(row![icon(Icon::CircleAlert, 14.0, skin.warning), caption("Tracks you muted here are still in the converted file. Share leaves them out.")].spacing(8).align_y(Alignment::Center));
    }
    container(col.push(container(foot).height(foot_h).align_y(Alignment::Center))).padding(skin.sp(2.5)).width(SHEET_W).into()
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
