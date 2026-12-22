//! Context menus: a right-click (or a ⋮ button) opens a compact list of
//! quick actions at the cursor. Left-click keeps its usual meaning
//! everywhere (a Library item still opens its detail panel), so menus only
//! add shortcuts.
//!
//! The menu is drawn on a layer above the page. Clicking anywhere outside,
//! pressing Escape, switching tabs or resizing the window closes it.

use super::{icon, El};
use crate::app::{BulkKind, Cinder, Message};
use crate::editor::EdMsg;
use crate::icons::Icon;
use crate::style::Type;
use crate::transitions::{self, Shown};
use crate::widgets::pressable;
use iced::font::Weight;
use iced::widget::{container, mouse_area, pin, row, space, stack, text, Column};
use iced::{Alignment, Color, Length, Point};
use std::path::PathBuf;

/// What a menu is about.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuTarget {
    LibraryItem(PathBuf),
    EditorClip(u64),
    EditorMusic(u64),
    EditorText(u64),
    EditorTransition(u64),
    EditorTrack(crate::editor::Track),
    /// One track's sound under a clip, or a piece of it.
    EditorPiece(u64),
    /// Where a clip's sound was cut away: the clip and the lane.
    EditorGap(u64, usize),
    /// A Library video offered in the Editor's "Add from Library".
    EditorSource(PathBuf),
    /// A Library folder.
    Folder(String),
    /// A game that was detected, wherever its name is shown.
    Game(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenu {
    pub target: MenuTarget,
    /// Where it was opened, in window coordinates.
    pub at: Point,
}

// Built fresh for each open menu and dropped with it; a few entries, so the
// size of the `Message` an item carries doesn't matter.
#[allow(clippy::large_enum_variant)]
enum Entry {
    Item { glyph: Icon, label: String, hint: &'static str, msg: Option<Message>, danger: bool },
    Header(String),
    Separator,
}

fn item(glyph: Icon, label: impl Into<String>, msg: Message) -> Entry {
    Entry::Item { glyph, label: label.into(), hint: "", msg: Some(msg), danger: false }
}

fn keyed(glyph: Icon, label: impl Into<String>, hint: &'static str, msg: Option<Message>) -> Entry {
    Entry::Item { glyph, label: label.into(), hint, msg, danger: false }
}

fn danger(glyph: Icon, label: impl Into<String>, hint: &'static str, msg: Message) -> Entry {
    Entry::Item { glyph, label: label.into(), hint, msg: Some(msg), danger: true }
}

/// "It isn't a game": for whatever was taken for one.
fn exclude(game: &str) -> Entry {
    item(Icon::Ban, "Exclude from games", Message::ExcludeGame(game.to_owned(), game.to_owned()))
}

fn ed(m: EdMsg) -> Message {
    Message::Ed(m)
}

fn entries(app: &Cinder, target: &MenuTarget) -> Vec<Entry> {
    match target {
        MenuTarget::LibraryItem(path) if app.marked.len() > 1 && app.marked.contains(path) => {
            let n = app.marked.len();
            let marked: Vec<_> = app.library.iter().filter(|i| app.marked.contains(&i.path)).collect();
            let all_starred = marked.iter().all(|i| i.starred);
            let paths: Vec<PathBuf> = app.marked.iter().cloned().collect();
            let bytes = marked.iter().map(|i| i.bytes).sum();
            let mut v = vec![
                Entry::Header(format!("{n} selected · {}", crate::library::human_bytes(bytes))),
                item(Icon::Tag, "Change tags…", Message::BulkOpen(BulkKind::Tags, paths.clone())),
                item(Icon::Gamepad2, "Set the game…", Message::BulkOpen(BulkKind::Game, paths)),
                item(Icon::Star, if all_starred { "Remove from Favourites" } else { "Add to Favourites" }, Message::BulkStar(!all_starred)),
            ];
            if marked.iter().any(|i| i.is_video()) {
                v.push(item(Icon::Film, "Add to the Editor", Message::BulkToEditor));
            }
            v.push(item(Icon::CopyPlus, format!("Copy {n} files"), Message::BulkCopy));
            v.push(Entry::Separator);
            for f in app.folders.iter().filter(|f| !marked.iter().all(|i| i.folder.as_ref() == Some(f))).take(5) {
                v.push(item(Icon::Folder, format!("Move to {f}"), Message::BulkFolder(Some(f.clone()))));
            }
            if marked.iter().any(|i| i.folder.is_some()) {
                v.push(item(Icon::Folder, "Take out of folders", Message::BulkFolder(None)));
            }
            if !matches!(v.last(), Some(Entry::Separator)) {
                v.push(Entry::Separator);
            }
            v.push(keyed(Icon::CircleCheck, "Select all", "Ctrl A", Some(Message::MarkAll)));
            v.push(keyed(Icon::X, "Stop selecting", "Esc", Some(Message::ClearMarks)));
            v.push(Entry::Separator);
            v.push(danger(Icon::Trash2, format!("Move {n} to trash"), "Del", Message::BulkTrash));
            v
        }
        MenuTarget::LibraryItem(path) => {
            let Some(it) = app.library.iter().find(|i| &i.path == path) else { return vec![Entry::Header("That file is gone".into())] };
            let mut v = vec![Entry::Header(it.display_title())];
            if it.is_video() {
                v.push(item(Icon::Play, "Play", Message::View(crate::viewer::ViewMsg::OpenWith(path.clone(), crate::viewer::Pane::Play))));
                v.push(item(Icon::ExternalLink, "Open in another player", Message::OpenPath(path.clone())));
            } else {
                v.push(item(Icon::Image, "View", Message::SelectItem(Some(path.clone()))));
            }
            if it.is_video() {
                v.push(item(Icon::Scissors, "Edit in Editor", Message::OpenInEditor(path.clone())));
            }
            v.push(item(Icon::Pencil, "Rename…", Message::StartRename(path.clone())));
            v.push(item(Icon::Star, if it.starred { "Remove from Favourites" } else { "Add to Favourites" }, Message::ToggleStar(path.clone())));
            v.push(item(Icon::Tag, "Change tags…", Message::BulkOpen(BulkKind::Tags, vec![path.clone()])));
            if app.tab.is_library() {
                v.push(keyed(Icon::CircleCheck, if app.marked.contains(path) { "Deselect" } else { "Select" }, "Ctrl click", Some(Message::Mark(path.clone()))));
            }
            v.push(Entry::Separator);
            v.push(item(Icon::FolderOpen, "Show in folder", Message::Reveal(path.clone())));
            v.push(item(Icon::CopyPlus, "Copy file path", Message::CopyPath(path.clone())));
            if it.is_video() {
                use crate::links::{LinkMsg, LinkUi};
                if matches!(app.links.get(path), Some(LinkUi::Live(_))) {
                    v.push(item(Icon::Link, "Copy public link", Message::Link(LinkMsg::Copy(path.clone()))));
                    v.push(item(Icon::X, "Stop public link", Message::Link(LinkMsg::Stop(path.clone()))));
                } else {
                    v.push(item(Icon::Link, "Create public link", Message::View(crate::viewer::ViewMsg::OpenWith(path.clone(), crate::viewer::Pane::Link))));
                }
            }
            if !it.game.is_empty() && !app.config.games.excludes(&it.game) {
                v.push(exclude(&it.game));
            }
            v.push(Entry::Separator);
            v.push(danger(Icon::Trash2, "Move to trash", "", Message::TrashItem(path.clone())));
            v
        }
        MenuTarget::EditorClip(id) => {
            let tl = &app.editor.timeline;
            let Some(i) = tl.index_of(*id) else { return vec![Entry::Header("That clip is gone".into())] };
            let c = &tl.clips[i];
            let (a, b) = tl.clip_span(*id).unwrap_or_default();
            let under = app.editor.playhead > a + 0.05 && app.editor.playhead < b - 0.05;
            let sel = |m: EdMsg| ed(EdMsg::Batch(vec![EdMsg::Focus(*id), m]));
            let many = app.editor.selected_count() > 1 && app.editor.is_selected(*id);
            if many {
                let n = app.editor.selected_count();
                let speed = |s: f64| item(Icon::FastForward, format!("Speed {} for all", if (s - 0.5).abs() < 1e-9 { "½×".to_string() } else { format!("{s}×") }), ed(EdMsg::Once(Box::new(EdMsg::Speed(s)))));
                return vec![
                    Entry::Header(format!("{n} selected")),
                    keyed(Icon::CopyPlus, format!("Duplicate {n}"), "Ctrl D", Some(ed(EdMsg::Duplicate))),
                    Entry::Separator,
                    speed(0.5),
                    speed(1.0),
                    speed(2.0),
                    Entry::Separator,
                    item(Icon::Film, "Select only this one", ed(EdMsg::Select(Some(*id)))),
                    item(Icon::Film, "Select none", ed(EdMsg::Select(None))),
                    Entry::Separator,
                    danger(Icon::Trash2, format!("Delete {n}"), "Del", ed(EdMsg::Delete)),
                ];
            }
            let speed = |s: f64| keyed(Icon::FastForward, format!("Speed {}", if (s - 0.5).abs() < 1e-9 { "½×".to_string() } else { format!("{s}×") }), "", ((c.speed - s).abs() > 1e-9).then(|| sel(EdMsg::Once(Box::new(EdMsg::Speed(s))))));
            vec![
                Entry::Header(c.name()),
                keyed(Icon::Scissors, "Split at playhead", "S", under.then(|| ed(EdMsg::Split))),
                keyed(Icon::StepBack, "Trim start to playhead", "Q", under.then(|| ed(EdMsg::TrimStartToPlayhead))),
                keyed(Icon::StepForward, "Trim end to playhead", "W", under.then(|| ed(EdMsg::TrimEndToPlayhead))),
                keyed(Icon::CopyPlus, "Duplicate", "Ctrl D", Some(sel(EdMsg::Duplicate))),
                keyed(Icon::Combine, "Add transition before it", "", (i > 0 && !tl.transitions().iter().any(|s| s.index == i)).then(|| ed(EdMsg::AddTransition(*id)))),
                Entry::Separator,
                speed(0.5),
                speed(1.0),
                speed(2.0),
                Entry::Separator,
                danger(Icon::Trash2, "Delete", "Del", sel(EdMsg::Delete)),
            ]
        }
        MenuTarget::EditorSource(path) => {
            let Some(it) = app.library.iter().find(|i| &i.path == path) else { return vec![Entry::Header("That file is gone".into())] };
            vec![
                Entry::Header(it.display_title()),
                item(Icon::Plus, "Add to the timeline", ed(EdMsg::Add(path.clone()))),
                item(Icon::Play, "Play", Message::View(crate::viewer::ViewMsg::OpenWith(path.clone(), crate::viewer::Pane::Play))),
                item(Icon::LibraryBig, "Show in Library", Message::OpenInLibrary(path.clone())),
                item(Icon::Star, if it.starred { "Remove from Favourites" } else { "Add to Favourites" }, Message::ToggleStar(path.clone())),
                Entry::Separator,
                item(Icon::FolderOpen, "Show in folder", Message::Reveal(path.clone())),
            ]
        }
        MenuTarget::Folder(name) => {
            let n = app.library.iter().filter(|i| i.folder.as_deref() == Some(name.as_str())).count();
            let mut v = vec![
                Entry::Header(format!("{name} · {n}")),
                item(Icon::FolderOpen, "Open", Message::SetLibraryFolder(Some(name.clone()))),
                item(Icon::Pencil, "Rename…", Message::FolderRenameStart(name.clone())),
                item(Icon::Palette, "Colour and emoji…", Message::EditFolder(name.clone())),
            ];
            if super::library::is_game_folder(app, name) && !app.config.games.excludes(name) {
                v.push(exclude(name));
            }
            v.push(Entry::Separator);
            v.push(danger(Icon::Trash2, "Delete folder", "Captures stay", Message::DeleteFolder(name.clone())));
            v
        }
        MenuTarget::Game(name) => {
            let mut v = vec![Entry::Header(name.clone())];
            if app.config.games.excludes(name) {
                v.push(item(Icon::Undo2, "Stop excluding", Message::Unlist(crate::app::PickerTarget::Excluded, name.clone())));
            } else {
                v.push(exclude(name));
            }
            v.push(item(Icon::Gamepad2, "Game settings", Message::OpenGamesSettings));
            v
        }
        MenuTarget::EditorTrack(track) => {
            use crate::editor::Track;
            let tl = &app.editor.timeline;
            let (name, lane) = match *track {
                Track::Text => {
                    return vec![
                        Entry::Header("Text".into()),
                        keyed(Icon::Type, "Add text at playhead", "T", Some(ed(EdMsg::AddText))),
                        item(Icon::Type, "Select all text", ed(EdMsg::Batch(std::iter::once(EdMsg::Select(None)).chain(tl.texts.iter().map(|t| EdMsg::SelectToggle(t.id))).collect()))),
                    ]
                }
                Track::Video => return vec![Entry::Header("Video".into()), keyed(Icon::Film, "Select everything", "Ctrl A", (!tl.is_empty()).then(|| ed(EdMsg::SelectAll)))],
                Track::Audio(i) => match tl.lanes.get(i) {
                    Some(l) => (l.title().to_string(), l),
                    None => return vec![Entry::Header("That track is gone".into())],
                },
                Track::Music => ("Music".into(), &tl.music_lane),
            };
            let mut v = vec![
                Entry::Header(name),
                keyed(if lane.muted { Icon::Volume2 } else { Icon::VolumeX }, if lane.muted { "Unmute" } else { "Mute" }, "M", Some(ed(EdMsg::TrackMute(*track)))),
                keyed(Icon::Headphones, if lane.solo { "Stop soloing" } else { "Solo" }, "Shift M", Some(ed(EdMsg::TrackSolo(*track)))),
                Entry::Separator,
            ];
            match *track {
                Track::Audio(i) => {
                    v.insert(1, keyed(Icon::Scissors, "Split at playhead", "S", tl.piece_at(i, app.editor.playhead).map(|_| ed(EdMsg::Batch(vec![EdMsg::SelectTrack(*track), EdMsg::Split])))));
                    v.push(keyed(Icon::Pencil, "Rename", "2× click", Some(ed(EdMsg::LaneRename(i)))));
                    v.push(keyed(Icon::Undo2, "Reset mix and sync", "", (!lane.is_neutral()).then(|| ed(EdMsg::ResetLane(i)))));
                }
                _ => v.push(item(Icon::Upload, "Import music…", ed(EdMsg::Import))),
            }
            v
        }
        MenuTarget::EditorPiece(id) => {
            let e = &app.editor;
            let tl = &e.timeline;
            let Some(p) = tl.piece(*id) else { return vec![Entry::Header("That sound is gone".into())] };
            let sel = |m: EdMsg| ed(EdMsg::Batch(vec![EdMsg::Focus(*id), m]));
            let n = e.selected_count();
            let many = n > 1 && e.is_selected(*id);
            let under = e.playhead > p.start + 0.05 && e.playhead < p.end - 0.05;
            let edited = tl.clips.iter().any(|c| c.id == p.clip && c.pieces.contains_key(&p.lane));
            let fade = |head: bool, on: bool| {
                let (what, len) = (if head { "fade in" } else { "fade out" }, if on { 0.0 } else { 0.5 });
                item(Icon::AudioLines, format!("{} {what}", if on { "Remove" } else { "Add" }), sel(EdMsg::Once(Box::new(EdMsg::PieceFade(head, len)))))
            };
            let louder = |by: f32, name: &str| item(Icon::Volume2, name, sel(EdMsg::Once(Box::new(EdMsg::PieceGain((p.gain_db + by).clamp(-40.0, 12.0))))));
            vec![
                Entry::Header(if many { format!("{n} selected") } else { tl.lanes.get(p.lane).map_or("Sound", |l| l.title()).to_string() }),
                keyed(Icon::Scissors, "Split this track only", "S", under.then(|| sel(EdMsg::Split))),
                keyed(Icon::StepBack, "Trim start to playhead", "Q", under.then(|| sel(EdMsg::TrimStartToPlayhead))),
                keyed(Icon::StepForward, "Trim end to playhead", "W", under.then(|| sel(EdMsg::TrimEndToPlayhead))),
                Entry::Separator,
                keyed(if p.muted { Icon::Volume2 } else { Icon::VolumeX }, if p.muted { "Unmute here" } else { "Mute here" }, "M", Some(sel(EdMsg::PieceMute))),
                louder(3.0, "Louder (+3 dB)"),
                louder(-3.0, "Quieter (−3 dB)"),
                fade(true, p.fade_in > 0.0),
                fade(false, p.fade_out > 0.0),
                Entry::Separator,
                keyed(Icon::Undo2, "Restore this sound", "", edited.then(|| ed(EdMsg::RestoreSound(p.clip, p.lane)))),
                item(Icon::Film, "Select the whole clip", ed(EdMsg::Select(Some(p.clip)))),
                item(Icon::AudioLines, "Track volume and sync", ed(EdMsg::SelectTrack(crate::editor::Track::Audio(p.lane)))),
                Entry::Separator,
                danger(Icon::Trash2, if many { format!("Delete {n}") } else { "Delete".into() }, "Del", sel(EdMsg::Delete)),
            ]
        }
        MenuTarget::EditorGap(clip, lane) => {
            let tl = &app.editor.timeline;
            vec![
                Entry::Header(format!("{} · no sound here", tl.lanes.get(*lane).map_or("Sound", |l| l.title()))),
                item(Icon::Undo2, "Restore this clip's sound", ed(EdMsg::RestoreSound(*clip, *lane))),
                item(Icon::Film, "Select the whole clip", ed(EdMsg::Select(Some(*clip)))),
            ]
        }
        MenuTarget::EditorTransition(id) => {
            use cinder_core::timeline::TransitionKind;
            let Some((_, t)) = app.editor.timeline.transition(*id) else { return vec![Entry::Header("That transition is gone".into())] };
            let sel = |m: EdMsg| ed(EdMsg::Batch(vec![EdMsg::Focus(*id), m]));
            let n = app.editor.selected_count();
            let many = n > 1 && app.editor.is_selected(*id);
            let mut v = vec![Entry::Header(if many { format!("{n} selected") } else { "Transition".into() })];
            v.extend(TransitionKind::ALL.map(|k| keyed(if t.kind == k { Icon::Check } else { Icon::Combine }, k.name(), "", (t.kind != k || many).then(|| sel(EdMsg::TransitionKind(k))))));
            v.push(Entry::Separator);
            v.push(danger(Icon::Trash2, if many { format!("Delete {n}") } else { "Delete".into() }, "Del", sel(EdMsg::Delete)));
            v
        }
        MenuTarget::EditorText(id) => {
            let Some(t) = app.editor.timeline.text(*id) else { return vec![Entry::Header("That text is gone".into())] };
            let n = app.editor.selected_count();
            let many = n > 1 && app.editor.is_selected(*id);
            vec![
                Entry::Header(if many { format!("{n} selected") } else { super::editor::ellipsize(&t.label(), 28) }),
                keyed(Icon::Pencil, "Edit words", "2× click", Some(ed(EdMsg::EditText(*id)))),
                keyed(Icon::CopyPlus, if many { format!("Duplicate {n}") } else { "Duplicate".into() }, "Ctrl D", Some(ed(EdMsg::Batch(vec![EdMsg::Focus(*id), EdMsg::Duplicate])))),
                Entry::Separator,
                danger(Icon::Trash2, if many { format!("Delete {n}") } else { "Delete".into() }, "Del", ed(EdMsg::Batch(vec![EdMsg::Focus(*id), EdMsg::Delete]))),
            ]
        }
        MenuTarget::EditorMusic(id) => {
            let tl = &app.editor.timeline;
            let Some(m) = tl.music.iter().find(|m| m.id == *id) else { return vec![Entry::Header("That clip is gone".into())] };
            let sel = |msg: EdMsg| ed(EdMsg::Batch(vec![EdMsg::Focus(*id), msg]));
            let n = app.editor.selected_count();
            let many = n > 1 && app.editor.is_selected(*id);
            vec![
                Entry::Header(if many { format!("{n} selected") } else { m.name() }),
                item(Icon::Music, "Select", ed(EdMsg::Select(Some(*id)))),
                item(if tl.music_lane.muted { Icon::Volume2 } else { Icon::VolumeX }, if tl.music_lane.muted { "Unmute music" } else { "Mute music" }, ed(EdMsg::TrackMute(crate::editor::Track::Music))),
                Entry::Separator,
                danger(Icon::Trash2, if many { format!("Delete {n}") } else { "Delete".to_string() }, "Del", sel(EdMsg::Delete)),
            ]
        }
    }
}

const WIDTH: f32 = 248.0;
const ROW_H: f32 = 32.0;

/// The menu layer, if a menu is open.
pub fn layer(app: &Cinder) -> Option<El<'_>> {
    let Shown { it: m, t, leaving } = app.menu.shown(app.now)?;
    let skin = app.skin;
    let list = entries(app, &m.target);
    let height = list
        .iter()
        .map(|e| match e {
            Entry::Separator => 9.0,
            Entry::Header(_) => 28.0,
            Entry::Item { .. } => ROW_H + 2.0,
        })
        .sum::<f32>()
        + 12.0;

    let rows = Column::with_children(list.into_iter().map(|e| -> El<'_> {
        match e {
            Entry::Header(title) => container(text(title).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Semibold)).style(skin.muted_text()).wrapping(text::Wrapping::None))
                .padding([6, 10])
                .width(Length::Fill)
                .clip(true)
                .into(),
            Entry::Separator => container(container(space::horizontal().height(1)).width(Length::Fill).style(skin.fill(skin.hairline(), 0.0))).padding([4, 6]).into(),
            Entry::Item { glyph, label, hint, msg, danger } => {
                let enabled = msg.is_some();
                let base = if danger { skin.recording } else { skin.text };
                let fg = if enabled { base } else { Color { a: 0.4, ..skin.muted } };
                let r = row![
                    icon(glyph, 15.0, if enabled && !danger { skin.muted } else { fg }),
                    text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).style(crate::style::Skin::colored(fg)).width(Length::Fill),
                    text(hint).size(skin.type_size(Type::Caption)).font(skin.mono()).style(skin.faint_text()),
                ]
                .spacing(10)
                .align_y(Alignment::Center);
                pressable(container(r).height(Length::Fill).align_y(Alignment::Center))
                    .on_press_maybe(msg.map(|m| Message::MenuPick(Box::new(m))))
                    .padding([0.0, 10.0])
                    .height(ROW_H)
                    .width(Length::Fill)
                    .speed(skin.motion)
                    .style(skin.row_i())
                    .into()
            }
        }
    }))
    .spacing(2);

    // Open at the cursor, flipped or nudged so it stays inside the window.
    let margin = 8.0;
    let x = if m.at.x + WIDTH + margin > app.window_width { (m.at.x - WIDTH).max(margin) } else { m.at.x };
    let y = if m.at.y + height + margin > app.window_height { (m.at.y - height).max(margin) } else { m.at.y };
    let card = container(rows).padding(6).width(WIDTH);
    let card = transitions::panel(card, t, 6.0, skin);

    // Anything outside the menu closes it, without reaching the page.
    let backdrop = mouse_area(container(space::horizontal()).width(Length::Fill).height(Length::Fill)).on_press(Message::CloseMenu).on_right_press(Message::CloseMenu);
    Some(transitions::inert(stack![backdrop, pin(card).x(x).y(y)], leaving).into())
}

/// A ⋮ button that opens `target`'s menu under the pointer.
pub fn more_button<'a>(app: &'a Cinder, target: MenuTarget, on_media: bool) -> El<'a> {
    let skin = app.skin;
    let glyph_color = if on_media { Color { a: 0.92, ..Color::WHITE } } else { skin.muted };
    let inner = pressable(icon(Icon::EllipsisVertical, 15.0, glyph_color)).on_press(Message::Noop).padding(5);
    let inner = if on_media {
        inner.style(move |i| iced::widget::button::Style {
            background: Some(Color { a: 0.45 + 0.2 * i.hover, ..Color::BLACK }.into()),
            border: iced::Border { radius: 999.0.into(), ..iced::Border::default() },
            text_color: Color::WHITE,
            shadow: iced::Shadow::default(),
            snap: true,
        })
    } else {
        inner.style(skin.quiet_i())
    };
    crate::widgets::context_area(inner).on_left(move |p| Message::OpenMenu(target.clone(), p)).into()
}

/// Right-clicking `content` opens `target`'s menu at the pointer.
pub fn with_menu<'a>(content: impl Into<El<'a>>, target: MenuTarget) -> El<'a> {
    crate::widgets::context_area(content).on_right(move |p| Message::OpenMenu(target.clone(), p)).into()
}
