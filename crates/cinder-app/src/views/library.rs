//! Library: browse captures as a thumbnail grid or a list, filter by kind,
//! folder or search, and open one in its popup.

use super::menu::{more_button, with_menu, MenuTarget};
use super::{button, divider, empty_state, icon, icon_button, overline, segmented, subtitle, El, Kind, Size};
use crate::app::{Cinder, LibraryFilter, LibraryLayout, LibrarySort, Message};
use crate::style::Skin;
use crate::icons::Icon;
use crate::library::{human_bytes, LibraryItem, Totals};
use crate::style::Type;
use crate::widgets::{pill_track, pressable};
use cinder_core::cleanup::MediaKind;
use iced::font::Weight;
use iced::widget::{column, container, image, responsive, row, scrollable, space, stack, text, text_input, Column, Row};
use iced::{Alignment, Border, Color, ContentFit, Length, Shadow};


pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let totals = Totals::of(&app.library);
    let search = text_input("Search titles, games, tags", &app.library_search)
        .id(super::SEARCH_INPUT)
        .on_input(Message::LibrarySearch)
        .padding([9, 12])
        .size(skin.type_size(Type::Label))
        .width(240)
        .style(skin.input());
    let layout = segmented(skin, &[(LibraryLayout::Grid, "Grid"), (LibraryLayout::List, "List")], app.library_layout, Message::SetLibraryLayout);
    // What is being looked at: a folder, Favourites, or one of the tabs.
    let items = app.visible_items();
    let bytes: u64 = items.iter().map(|i| i.bytes).sum();
    let count = if items.len() == 1 { "1 capture".to_string() } else { format!("{} captures", items.len()) };
    let (title, about): (String, String) = match (&app.library_folder, app.library_filter) {
        (Some(f), _) => (f.clone(), format!("Folder · {count} · {}", human_bytes(bytes))),
        (None, LibraryFilter::Starred) => ("Favourites".into(), format!("{count} · never cleaned up")),
        _ if bytes == totals.total_bytes() => (app.tab.label().to_string(), format!("{count} · {}", human_bytes(bytes))),
        _ => (app.tab.label().to_string(), format!("{count} · {} · {} in the whole library", human_bytes(bytes), human_bytes(totals.total_bytes()))),
    };
    let picking = app.selecting();
    let name = column![text(title).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).line_height(1.1), subtitle(skin, about)].spacing(4).width(Length::Fill);
    let tools = row![
            super::tooltip_key(
                skin,
                button(skin, if picking { Kind::Primary } else { Kind::Secondary }, Some(if picking { Icon::Check } else { Icon::CircleCheck }), if picking { "Done" } else { "Select" }, (picking || !items.is_empty()).then_some(Message::Picking(!picking)), Size::Md),
                if picking { "Stop selecting" } else { "Pick several to change at once" },
                if picking { "Esc" } else { "Ctrl click" },
            ),
            search,
            super::dropdown::pick(skin, &LibrarySort::ALL, Some(app.library_sort), Message::SetLibrarySort),
            layout,
            super::tooltip_key(skin, icon_button(skin, Icon::RefreshCw, Some(Message::RefreshLibrary)), "Look for new files", ""),
            super::tooltip_key(skin, icon_button(skin, Icon::FolderOpen, Some(Message::OpenPath(app.config.storage.clips_dir.clone()))), "Open the clips folder", ""),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
    // Under the title where they don't fit beside it.
    let header: El<'_> = if super::page_width(app) < 900.0 { column![name, tools].spacing(skin.sp(1.25)).into() } else { row![name, tools].spacing(skin.sp(2.0)).align_y(Alignment::Center).into() };

    let content: El<'_> = if app.library.is_empty() {
        empty_state(
            skin,
            Icon::Film,
            "Nothing captured yet",
            "Save a clip, start a recording or take a screenshot and it lands here with a thumbnail.",
            Some(button(skin, Kind::Secondary, Some(Icon::House), "Go to Home", Some(Message::SelectTab(crate::app::Tab::Home)), Size::Md)),
        )
    } else if items.is_empty() {
        match (&app.library_folder, app.library_filter) {
            (Some(_), _) => empty_state(skin, Icon::Folder, "This folder is empty", "Drag captures onto it in the sidebar, or pick it under Folder in a capture's popup.", None),
            (None, LibraryFilter::Starred) => empty_state(skin, Icon::Star, "No favourites yet", "Drag a capture here or add it from its menu. Favourites are never cleaned up.", None),
            _ if !app.library_search.trim().is_empty() => empty_state(skin, Icon::Search, "No matches", "Try another word, or another tab.", None),
            (None, LibraryFilter::Sessions) => empty_state(skin, Icon::Video, "No sessions yet", "Recordings you start and stop yourself land here.", None),
            (None, LibraryFilter::Screenshots) => empty_state(skin, Icon::Image, "No screenshots yet", "Take one with the Screenshot shortcut.", None),
            _ => empty_state(skin, Icon::Film, "No clips yet", "Save the last moments of play with the Save clip shortcut.", None),
        }
    } else {
        match app.library_layout {
            LibraryLayout::Grid => grid(app, items),
            LibraryLayout::List => list(app, items),
        }
    };

    let mut body = Row::new().spacing(skin.sp(2.5)).height(Length::Fill);
    let mut main = Column::new().spacing(skin.sp(1.5)).width(Length::Fill).height(Length::Fill);
    if app.library_folder.is_none() && !crate::app::tab_on(&app.config, app.tab) {
        let what = if app.tab == crate::app::Tab::Sessions { "Recording is turned off, so nothing new lands here." } else { "Screenshots are turned off, so nothing new lands here." };
        let line = row![
            icon(Icon::Keyboard, 16.0, skin.muted),
            text(what).size(skin.type_size(Type::Label)).style(skin.muted_text()).width(Length::Fill),
            button(skin, Kind::Secondary, None, "Hotkey settings", Some(Message::OpenHotkeySettings), Size::Sm),
        ];
        let note = container(line.spacing(10).align_y(Alignment::Center)).padding([8.0, 14.0]).style(skin.well());
        main = main.push(guttered(skin, note));
    }
    let shown = crate::transitions::reveal(container(content).width(Length::Fill).height(Length::Fill), app.anim_progress(crate::app::Anim::LibraryView), 10.0, skin.bg);
    // Over the captures, so nothing moves from under the pointer.
    let mut over = stack![shown];
    let t = app.drawer_progress(crate::app::Drawer::Picked);
    if t > 0.0 {
        let bar = crate::transitions::inert(crate::transitions::panel(bulk_bar(app), t, 28.0, skin), !app.selecting());
        over = over.push(container(iced::widget::opaque(bar)).padding(iced::Padding { right: skin.gutter(), bottom: 14.0, ..Default::default() }).center_x(Length::Fill).align_bottom(Length::Fill));
    }
    body = body.push(main.push(over));
    column![guttered(skin, header), body].spacing(skin.sp(2.5)).into()
}

/// What doesn't scroll with the page, kept in line with what does.
fn guttered<'a>(skin: Skin, content: impl Into<El<'a>>) -> El<'a> {
    container(content).padding(iced::Padding { right: skin.gutter(), ..Default::default() }).into()
}

// ---- bulk actions ----------------------------------------------------------------------

/// How tall the bar is, with the room around it.
const BAR_ROOM: f32 = 84.0;

/// Shown while captures are picked: what can be done to all of them.
fn bulk_bar(app: &Cinder) -> El<'_> {
    use crate::app::BulkKind;
    let skin = app.skin;
    // (What it was about, while it leaves.)
    let paths = if app.selecting() { &app.marked } else { &app.marks_shown };
    let n = paths.len();
    let marked: Vec<&LibraryItem> = app.library.iter().filter(|i| paths.contains(&i.path)).collect();
    let bytes: u64 = marked.iter().map(|i| i.bytes).sum();
    let all_starred = !marked.is_empty() && marked.iter().all(|i| i.starred);
    let videos = marked.iter().any(|i| i.is_video());
    let any = |m: Message| (n > 0).then_some(m);
    let list = || paths.iter().cloned().collect::<Vec<_>>();
    // The words go first where there is no room for them.
    let roomy = super::page_width(app) > 930.0;
    let act = |glyph: Icon, label: &'static str, what: &'static str, m: Option<Message>| {
        super::tooltip_key(skin, button(skin, Kind::Quiet, Some(glyph), if roomy { label } else { "" }, m, Size::Md), what, "")
    };
    let words = if n == 0 { ("Select captures".to_string(), "Click the ones you want".to_string()) } else { (format!("{n} selected"), if bytes > 0 { human_bytes(bytes) } else { String::new() }) };
    let folder: El<'_> = if n > 0 {
        super::dropdown::marked(skin, Some(super::dropdown::Mark::Icon(Icon::Folder, skin.muted)), if roomy { "Folder" } else { "" }, folder_choices(app, Message::BulkFolder), None)
    } else {
        button(skin, Kind::Secondary, Some(Icon::Folder), if roomy { "Folder" } else { "" }, None, Size::Md)
    };
    let every = app.visible_items().iter().all(|i| app.marked.contains(&i.path));
    let r = row![
        column![
            text(words.0).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)).wrapping(iced::widget::text::Wrapping::None),
            text(words.1).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(1)
        .width(if n == 0 { 150 } else { 92 }),
        button(skin, Kind::Ghost, None, "Select all", (!every).then_some(Message::MarkAll), Size::Md),
        act(Icon::Star, if all_starred { "Unfavourite" } else { "Favourite" }, if all_starred { "Remove from Favourites" } else { "Add to Favourites" }, any(Message::BulkStar(!all_starred))),
        act(Icon::Tag, "Tags", "Add or remove tags on all of them", any(Message::BulkOpen(BulkKind::Tags, list()))),
        act(Icon::Gamepad2, "Game", "Say which game they are from", any(Message::BulkOpen(BulkKind::Game, list()))),
        folder,
        act(Icon::Film, "Edit", "Add them to the Editor", videos.then_some(Message::BulkToEditor)),
        super::tooltip_key(skin, button(skin, if n > 0 { Kind::Danger } else { Kind::Quiet }, Some(Icon::Trash2), "", any(Message::BulkTrash), Size::Md), "Move to trash", "Del"),
        super::tooltip_key(skin, icon_button(skin, Icon::X, Some(Message::ClearMarks)), "Stop selecting", "Esc"),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    container(r).padding(iced::Padding { left: 18.0, right: 10.0, top: 10.0, bottom: 10.0 }).into()
}

/// Tags or the game of several captures at once.
pub fn bulk_layer(app: &Cinder) -> Option<El<'_>> {
    use crate::app::BulkKind;
    let crate::transitions::Shown { it: b, t, leaving } = app.bulk.shown(app.now)?;
    let skin = app.skin;
    let n = b.paths.len();
    let several = if n == 1 { "1 capture".to_string() } else { format!("{n} captures") };
    let (glyph, tint, title, hint) = match b.kind {
        BulkKind::Tags => (Icon::Tag, skin.accent, format!("Tags on {several}"), "New tag, such as clutch or funny"),
        BulkKind::Game => (Icon::Gamepad2, super::hue::GREEN, format!("Game of {several}"), "Which game are they from?"),
    };
    let q = b.input.trim().to_lowercase();
    let chip = |label: String, have: usize, m: Message| -> El<'_> {
        // On all, on some, on none.
        let (glyph, color) = if have == n { (Icon::Check, skin.accent) } else if have > 0 { (Icon::Minus, skin.accent) } else { (glyph, skin.muted) };
        let words = if have > 0 && have < n { format!("{label} · {have} of {n}") } else { label };
        pressable(row![icon(glyph, 12.0, color), text(words).size(skin.type_size(Type::Caption) + 0.5).font(skin.weight(Weight::Medium))].spacing(6).align_y(Alignment::Center))
            .on_press(m)
            .selected(have == n)
            .padding([5.0, 11.0])
            .speed(skin.motion)
            .style(skin.chip_i())
            .into()
    };
    let chips: Vec<El<'_>> = match b.kind {
        BulkKind::Tags => {
            let mut tags = b.add.clone();
            tags.extend(crate::library::known_tags(&app.library).into_iter().filter(|t| !b.add.iter().any(|a| a.eq_ignore_ascii_case(t))));
            tags.into_iter().filter(|t| q.is_empty() || t.to_lowercase().contains(&q)).take(24).map(|t| chip(t.clone(), b.having(&t, &app.library), Message::BulkTag(t))).collect()
        }
        BulkKind::Game => {
            let mut games: Vec<&String> = app.library.iter().map(|i| &i.game).filter(|g| !g.is_empty()).collect();
            games.sort_by_key(|g| g.to_lowercase());
            games.dedup();
            games.into_iter().take(24).map(|g| chip(g.clone(), if g.to_lowercase() == q { n } else { 0 }, Message::BulkInput(g.clone()))).collect()
        }
    };
    let field = text_input(hint, &b.input)
        .id(iced::widget::Id::new("bulk-input"))
        .on_input(Message::BulkInput)
        .on_submit(if b.kind == BulkKind::Tags && !q.is_empty() { Message::BulkAdd } else { Message::BulkSave })
        .padding([9, 12])
        .size(skin.type_size(Type::Body))
        .style(skin.input());
    let mut typed = row![field].spacing(8).align_y(Alignment::Center);
    if b.kind == BulkKind::Tags {
        typed = typed.push(button(skin, Kind::Secondary, Some(Icon::Plus), "Add", (!q.is_empty()).then_some(Message::BulkAdd), Size::Md));
    }
    let about = match b.kind {
        BulkKind::Tags => "Click a tag to put it on all of them, or take it off.",
        BulkKind::Game => "Leave it blank to remove the game.",
    };
    let none = chips.is_empty() && b.kind == BulkKind::Game;
    let changes = b.kind == BulkKind::Game || !q.is_empty() || !b.add.is_empty() || !b.drop.is_empty();
    let body = column![
        row![container(icon(glyph, 18.0, tint)).padding(9).style(skin.fill(skin.soft(tint, 0.14), 20.0)), text(title).size(skin.type_size(Type::Heading)).font(skin.type_font(Type::Heading))].spacing(12).align_y(Alignment::Center),
        typed,
    ]
    .push((!none).then(|| crate::transitions::settle(skin, "bulk", column![Row::with_children(chips).spacing(6).wrap()].width(Length::Fill))))
    .extend([
        text(about).size(skin.type_size(Type::Caption)).style(skin.muted_text()).into(),
        row![space::horizontal(), button(skin, Kind::Secondary, None, "Cancel", Some(Message::BulkClose), Size::Md), button(skin, Kind::Primary, Some(Icon::Check), "Save", changes.then_some(Message::BulkSave), Size::Md)].spacing(8).into(),
    ])
    .spacing(skin.sp(1.75));
    Some(super::modal(skin, container(body).padding(skin.sp(2.5)).width(500), (t, leaving), 0.45, Message::BulkClose))
}

// ---- the sidebar's Folders -------------------------------------------------------------

/// Favourites, game folders and the user's own, for the app's sidebar. Each
/// opens its captures, takes captures dropped on it, and (but Favourites)
/// has a right-click menu.
pub fn sidebar_folders(app: &Cinder, compact: bool) -> El<'_> {
    let skin = app.skin;
    let on_page = app.tab == crate::app::Tab::Library;
    let entry = move |glyph: Icon, tint: Color, emoji: String, label: String, n: usize, selected: bool, msg: Message| -> El<'_> {
        // The folder's emoji when it has one, else its icon in its colour.
        let mark: El<'_> = if emoji.is_empty() {
            icon(glyph, 16.0, if selected { tint } else { Color { a: 0.8, ..tint } })
        } else {
            container(text(emoji).size(15)).center_x(18).into()
        };
        let content: El<'_> = if compact {
            container(mark).width(Length::Fill).align_x(Alignment::Center).into()
        } else {
            row![
                mark,
                text(label).size(skin.type_size(Type::Label)).style(Skin::colored(if selected { skin.text } else { skin.muted })).width(Length::Fill).wrapping(iced::widget::text::Wrapping::None),
                text(n.to_string()).size(skin.type_size(Type::Caption)).style(skin.faint_text()),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
        };
        pressable(container(content).height(Length::Fill).align_y(Alignment::Center).clip(true))
            .on_press(msg)
            .selected(selected)
            .padding([0.0, if compact { 0.0 } else { 12.0 }])
            .height(34.0)
            .width(Length::Fill)
            .speed(skin.motion)
            .style(skin.nav_i())
            .into()
    };

    let starred = app.library.iter().filter(|i| i.starred).count();
    let fav_on = on_page && app.library_folder.is_none() && app.library_filter == LibraryFilter::Starred;
    let favourites = drop_target(app, crate::app::DropTarget::Favourites, entry(Icon::Star, super::hue::YELLOW, String::new(), "Favourites".into(), starred, fav_on, Message::SetLibraryFilter(LibraryFilter::Starred)));

    let is_game = |f: &String| is_game_folder(app, f);
    // Game folders first, then the user's own, each by name.
    let mut list: Vec<&String> = app.folders.iter().collect();
    list.sort_by_key(|f| (!is_game(f), f.to_lowercase()));
    let mut items: Vec<El<'_>> = vec![favourites];
    let mut sel = fav_on.then_some(0);
    for f in list {
        if let Some((_, draft)) = app.renaming_folder.as_ref().filter(|(old, _)| old == f) {
            items.push(
                text_input("Folder name", draft)
                    .id(iced::widget::Id::new("folder-rename"))
                    .on_input(Message::FolderRenameInput)
                    .on_submit(Message::FolderRenameDone)
                    .padding([6, 10])
                    .size(skin.type_size(Type::Label))
                    .style(skin.input())
                    .into(),
            );
            continue;
        }
        let n = app.library.iter().filter(|i| i.folder.as_ref() == Some(f)).count();
        let on = on_page && app.library_folder.as_ref() == Some(f);
        if on {
            sel = Some(items.len());
        }
        let emoji = app.folder_looks.get(f).map(|l| l.emoji.clone()).unwrap_or_default();
        let e = entry(if is_game(f) { Icon::Gamepad2 } else { Icon::Folder }, folder_color(app, f), emoji, f.clone(), n, on, Message::SetLibraryFolder(Some(f.clone())));
        items.push(with_menu(drop_target(app, crate::app::DropTarget::Folder(f.clone()), e), MenuTarget::Folder(f.clone())));
    }
    let pill_bg = super::style_mix(skin.surface, skin.text, if skin.dark { 0.06 } else { 0.0 });
    let track = pill_track(Column::with_children(items).spacing(2), sel)
        .background(pill_bg)
        .border(Border { color: skin.hairline(), width: 1.0, radius: skin.radius.into() })
        .speed(skin.motion);

    let mut col = Column::new().spacing(skin.sp(0.75));
    if !compact {
        col = col.push(
            row![
                container(overline(skin, "Folders")).padding([0, 12]).width(Length::Fill),
                super::tooltip_key(skin, icon_button(skin, Icon::FolderPlus, Some(Message::NewFolderDraft(Some(String::new())))), "New folder", ""),
            ]
            .align_y(Alignment::Center),
        );
    }
    col = col.push(track);
    if app.folders.is_empty() && !compact {
        col = col.push(container(text("Saved game clips get a folder each. Make your own with +, and drag captures onto any of them.").size(skin.type_size(Type::Caption)).style(skin.faint_text())).padding([0, 12]));
    }
    scrollable(col).direction(scrollable::Direction::Vertical(Skin::scrollbar())).style(skin.scroll()).height(Length::Fill).into()
}

/// Whether a folder is a game's: something in it was captured in it.
pub(super) fn is_game_folder(app: &Cinder, name: &str) -> bool {
    app.library.iter().any(|i| i.folder.as_deref() == Some(name) && i.game.eq_ignore_ascii_case(name))
}

/// What a folder is known by everywhere: its emoji, or its icon and colour.
pub fn folder_mark(app: &Cinder, name: &str) -> super::dropdown::Mark {
    use super::dropdown::Mark;
    match app.folder_looks.get(name).map(|l| l.emoji.clone()).filter(|e| !e.is_empty()) {
        Some(e) => Mark::Emoji(e),
        None => Mark::Icon(if is_game_folder(app, name) { Icon::Gamepad2 } else { Icon::Folder }, folder_color(app, name)),
    }
}

/// "No folder" and every folder, for a dropdown.
pub fn folder_choices(app: &Cinder, on: impl Fn(Option<String>) -> Message) -> Vec<(Option<super::dropdown::Mark>, String, Message)> {
    let none = (Some(super::dropdown::Mark::Icon(Icon::Folder, app.skin.faint())), "No folder".to_string(), on(None));
    std::iter::once(none).chain(app.folders.iter().map(|f| (Some(folder_mark(app, f)), f.clone(), on(Some(f.clone()))))).collect()
}

/// A folder's colour: the one chosen for it, else one picked by its name.
pub fn folder_color(app: &Cinder, name: &str) -> Color {
    app.folder_looks.get(name).and_then(|l| l.color).map(|c| super::hue::SWATCHES[c % super::hue::SWATCHES.len()]).unwrap_or_else(|| super::hue::of(name))
}

// ---- folders and dragging --------------------------------------------------------------

/// Something a dragged capture can be dropped on: lights up while one is
/// over it.
pub fn drop_target<'a>(app: &'a Cinder, target: crate::app::DropTarget, content: El<'a>) -> El<'a> {
    let skin = app.skin;
    let Some(d) = app.lib_drag.as_ref().filter(|d| d.active) else { return content };
    let over = d.over.as_ref() == Some(&target);
    let ring = container(content).padding(2).style(skin.fill(if over { skin.soft(skin.accent, 0.22) } else { iced::Color::TRANSPARENT }, skin.radius));
    iced::widget::mouse_area(ring).on_enter(Message::LibOver(Some(target))).on_exit(Message::LibOver(None)).into()
}

/// The capture being dragged: a small still that follows the cursor.
pub fn drag_layer(app: &Cinder) -> Option<El<'_>> {
    let d = app.lib_drag.as_ref().filter(|d| d.active)?;
    let item = app.library.iter().find(|i| i.path == d.path)?;
    let skin = app.skin;
    let t = d.shown.interpolate(0.0, 1.0, app.now);
    let (w, h) = (132.0 * (0.9 + 0.1 * t), 74.0 * (0.9 + 0.1 * t));
    let n = if app.marked.len() > 1 && app.marked.contains(&d.path) { app.marked.len() } else { 1 };
    let mut pic = iced::widget::Stack::new().push(container(thumb(app, item, h, skin.r_sm())).width(w).height(h));
    if n > 1 {
        pic = pic.push(container(super::badge(skin, &format!("{n}"), skin.accent)).padding(6).align_right(w));
    }
    let card = container(pic).style(move |_| iced::widget::container::Style {
        border: Border { radius: skin.r_sm().into(), width: 2.0, color: iced::Color { a: t, ..skin.accent } },
        shadow: skin.fx(iced::Shadow { color: iced::Color { a: 0.45 * t, ..iced::Color::BLACK }, offset: iced::Vector::new(0.0, 8.0), blur_radius: 22.0 }),
        ..Default::default()
    });
    Some(
        // Not opaque: the folder under the cursor must still see it.
        container(card)
            .padding(iced::Padding { left: (d.pos.x - w / 2.0).max(0.0), top: (d.pos.y - h / 2.0).max(0.0), ..Default::default() })
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    )
}

// ---- grid and list ---------------------------------------------------------------------

fn grid<'a>(app: &'a Cinder, items: Vec<&'a LibraryItem>) -> El<'a> {
    let skin = app.skin;
    responsive(move |size| {
        let gap = skin.sp(2.0);
        // Big enough to see what happened in a clip at a glance.
        let min = 340.0;
        let width = size.width - skin.gutter();
        let cols = (((width + gap) / (min + gap)).floor() as usize).max(1);
        let col_w = (width - gap * (cols - 1) as f32) / cols as f32;
        let thumb_h = (col_w * 9.0 / 16.0).floor();
        let rows = items.chunks(cols).map(|chunk| {
            let mut r = Row::with_children(chunk.iter().map(|i| card(app, i, thumb_h))).spacing(gap);
            for _ in chunk.len()..cols {
                r = r.push(space::horizontal().width(Length::FillPortion(1)));
            }
            r.into()
        });
        skin.page(Column::new().spacing(gap).extend(rows).padding(iced::Padding { bottom: 8.0 + BAR_ROOM * app.drawer_progress(crate::app::Drawer::Picked), ..Default::default() }))
            .height(Length::Fill)
            .into()
    })
    .into()
}

fn card<'a>(app: &'a Cinder, item: &'a LibraryItem, thumb_h: f32) -> El<'a> {
    let skin = app.skin;
    let marked = app.marked.contains(&item.path);
    let picture: El<'a> = stack![thumb(app, item, thumb_h, skin.radius), container(crate::transitions::tick_over(skin, marked, app.selecting(), Message::Mark(item.path.clone()))).width(Length::Fill).height(thumb_h)].into();
    // When, how big, how much: one quiet line.
    let mut facts = vec![item.when()];
    if item.width > 0 {
        facts.push(format!("{}×{}", item.width, item.height));
    }
    facts.push(human_bytes(item.bytes));
    let tag: El<'a> = if item.game.is_empty() {
        text("No game").size(skin.type_size(Type::Caption)).style(skin.faint_text()).into()
    } else {
        text(item.game.clone()).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(Skin::colored(super::hue::of(&item.game))).into()
    };
    let p = &item.path;
    let act = |glyph: Icon, what: &'a str, m: Message| super::tooltip_key(skin, icon_button(skin, glyph, Some(m)), what, "");
    let mut actions = Row::new().spacing(2).align_y(Alignment::Center);
    if item.is_video() {
        use crate::viewer::{Pane, ViewMsg};
        actions = actions
            .push(act(Icon::Scissors, "Trim", Message::View(ViewMsg::OpenWith(p.clone(), Pane::Trim))))
            .push(act(Icon::Upload, "Share", Message::View(ViewMsg::OpenWith(p.clone(), Pane::Share))))
            .push(act(Icon::Film, "Edit in the Editor", Message::OpenInEditor(p.clone())));
    }
    actions = actions
        .push(act(Icon::FolderOpen, "Show in folder", Message::Reveal(p.clone())))
        .push(space::horizontal())
        .push(act(Icon::Trash2, "Delete", Message::TrashItem(p.clone())));
    let body = column![
        picture,
        column![
            text(item.display_title()).size(skin.type_size(Type::Body)).font(skin.weight(Weight::Semibold)).wrapping(iced::widget::text::Wrapping::None),
            text(facts.join(" · ")).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
            tag,
        ]
        .spacing(3)
        .padding([0, 6]),
        container(actions).padding([0, 2]),
    ]
    .spacing(10);
    // A click opens the clip; right-click (or ⋮) has every action.
    let tile = pressable(container(body).clip(true))
        .on_press(press(app, &item.path))
        .on_down(Message::LibDragDown(item.path.clone()))
        .selected(marked)
        .padding(6)
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.tile_i());
    let tile = with_menu(tile, MenuTarget::LibraryItem(item.path.clone()));
    let tile = crate::transitions::reveal(tile, app.arrived(&item.path), 0.0, skin.bg);
    container(crate::transitions::glide(skin, list_shown(app), &item.path, tile)).width(Length::FillPortion(1)).into()
}

/// A click opens a capture, or picks it while picking.
fn press(app: &Cinder, path: &std::path::Path) -> Message {
    if app.selecting() { Message::Mark(path.into()) } else { Message::SelectItem(Some(path.into())) }
}

/// Which list this is: captures only glide about within one.
fn list_shown(app: &Cinder) -> (crate::app::Tab, Option<&String>, bool, bool) {
    (app.tab, app.library_folder.as_ref(), app.library_layout == LibraryLayout::Grid, app.library_filter == LibraryFilter::Starred)
}

#[allow(dead_code)]
fn meta_line(item: &LibraryItem) -> String {
    let mut parts = Vec::new();
    // The game, unless it is already the name above.
    if !item.game.is_empty() && !item.display_title().eq_ignore_ascii_case(&item.game) {
        parts.push(item.game.clone());
    }
    parts.push(item.when());
    parts.push(human_bytes(item.bytes));
    parts.join(" · ")
}

/// A capture's picture in its own shape: the small still, the sharp one over
/// it once it is there, and the clip playing while the pointer is on it.
fn still<'a>(app: &'a Cinder, item: &'a LibraryItem, height: f32, radius: f32) -> El<'a> {
    use crate::pictures::{self, PicMsg};
    let skin = app.skin;
    let small = app.thumbs.get(&item.path);
    let sharp = app.stills.get(&item.path);
    let picture = |h: &iced::widget::image::Handle, opacity: f32| image(h.clone()).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).border_radius(radius).opacity(opacity);
    let first: El<'a> = match small.or(sharp.map(|s| &s.handle)) {
        Some(h) => picture(h, 1.0).into(),
        None => container(icon(if item.is_video() { Icon::Film } else { Icon::Image }, 22.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).style(skin.media(radius)).into(),
    };
    let aspect = shape(app, item);
    let mut layers = stack![first];
    // The small one stays under it: a new picture takes the screen a moment.
    if let Some(s) = sharp.filter(|_| height >= 100.0) {
        layers = layers.push(picture(&s.handle, s.opacity(app.now, skin.motion)));
    }
    if height >= 100.0
        && let Some(playing) = app.hover.on(&item.path)
    {
        layers = layers.push(playing.view(skin, radius));
    }
    let framed = container(pictures::framed(layers, aspect)).width(Length::Fill).height(height);
    match pictures::sharp_height(height, app.scale) {
        Some(h) => iced::widget::sensor(framed)
            // Again when the file is another one.
            .key((item.path.clone(), item.bytes, h))
            .on_show(move |_| Message::Pic(PicMsg::Want(item.path.clone(), h)))
            .anticipate(200)
            .delay(std::time::Duration::from_millis(60))
            .into(),
        None => framed.into(),
    }
}

/// How wide a capture's picture is for its height.
fn shape(app: &Cinder, item: &LibraryItem) -> f32 {
    app.thumbs.get(&item.path).or_else(|| app.stills.get(&item.path).map(|s| &s.handle)).and_then(crate::pictures::aspect_of).unwrap_or(16.0 / 9.0)
}

/// A thumbnail with its badges (length, star, kind).
pub fn thumb<'a>(app: &'a Cinder, item: &'a LibraryItem, height: f32, radius: f32) -> El<'a> {
    let skin = app.skin;
    let framed = still(app, item, height, radius);

    let mut top = Row::new().spacing(6).align_y(Alignment::Center);
    // Saved in the last quarter of an hour.
    let fresh = item.modified.elapsed().is_ok_and(|d| d.as_secs() < 15 * 60);
    if fresh {
        top = top.push(container(text("NEW").size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Bold)).style(Skin::colored(skin.on_accent))).padding([3, 8]).style(skin.fill(skin.accent, 999.0)));
    }
    // Folders and Favourites mix kinds: say which this is.
    if app.tab == crate::app::Tab::Library {
        let (kind, color) = match item.kind {
            MediaKind::Clip => ("CLIP", skin.accent),
            MediaKind::Session => ("SESSION", skin.recording),
            MediaKind::Screenshot => ("SHOT", skin.success),
            MediaKind::BufferTemp => ("TEMP", skin.muted),
        };
        top = top.push(container(row![super::status_dot(skin, color, 6.0), text(kind).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold))].spacing(5).align_y(Alignment::Center)).padding([3, 7]).style(skin.scrim_badge()));
    }
    top = top.push(space::horizontal());
    let star = pressable(crate::widgets::star(item.starred, 18.0, Color { a: 0.9, ..Color::WHITE }, super::hue::YELLOW, skin.motion))
        .on_press(Message::ToggleStar(item.path.clone()))
        .padding(7)
        .style(move |i| iced::widget::button::Style {
            background: Some(Color { a: 0.45 + 0.2 * i.hover, ..Color::BLACK }.into()),
            border: Border { radius: 999.0.into(), ..Border::default() },
            text_color: Color::WHITE,
            shadow: Shadow::default(),
            snap: true,
        });
    top = top.push(super::tooltip_key(skin, star.into(), if item.starred { "Remove from Favourites" } else { "Add to Favourites" }, ""));
    top = top.push(more_button(app, MenuTarget::LibraryItem(item.path.clone()), true));

    let mut bottom = Row::new().push(space::horizontal());
    if let Some(d) = item.duration {
        bottom = bottom.push(container(text(crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))).size(skin.type_size(Type::Overline) + 0.5).font(skin.mono())).padding([3, 7]).style(skin.scrim_badge()));
    }
    // On the picture; beside it where a narrow one has no room for them.
    let badges = container(column![top, space::vertical(), bottom]).padding(8).width(Length::Fill).height(Length::Fill);
    let badges = container(crate::pictures::framed(badges, shape(app, item).max(16.0 / 9.0))).width(Length::Fill).height(height);
    let all = stack![framed, badges];
    if !item.is_video() || height < 100.0 {
        return all.into();
    }
    use crate::pictures::PicMsg;
    iced::widget::mouse_area(all).on_enter(Message::Pic(PicMsg::Enter(item.path.clone()))).on_exit(Message::Pic(PicMsg::Exit(item.path.clone()))).into()
}

fn list<'a>(app: &'a Cinder, items: Vec<&'a LibraryItem>) -> El<'a> {
    let skin = app.skin;
    let head = row![
        space::horizontal().width(136),
        text("Name").size(skin.type_size(Type::Caption)).width(Length::FillPortion(5)),
        text("Game").size(skin.type_size(Type::Caption)).width(Length::FillPortion(3)),
        text("Length").size(skin.type_size(Type::Caption)).width(80),
        text("Size").size(skin.type_size(Type::Caption)).width(80),
        text("Added").size(skin.type_size(Type::Caption)).width(110),
        space::horizontal().width(25),
    ]
    .spacing(12)
    .padding([0, 10]);
    let head = container(head).style(move |_| iced::widget::container::Style { text_color: Some(skin.muted), ..Default::default() });
    let rows = items.into_iter().map(|item| {
        let marked = app.marked.contains(&item.path);
        let selected = marked || app.selected.as_ref() == Some(&item.path);
        let len = item.duration.map(|d| crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))).unwrap_or_else(|| if item.is_video() { "…".into() } else { "—".into() });
        let r = row![
            crate::transitions::tick(skin, marked, app.selecting(), Message::Mark(item.path.clone())),
            container(thumb(app, item, 56.0, skin.r_sm())).width(100),
            row![
                text(item.display_title().to_string()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
                if item.starred { icon(Icon::StarFilled, 12.0, super::hue::YELLOW) } else { space::horizontal().width(0).into() },
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::FillPortion(5)),
            text(if item.game.is_empty() { "—".to_string() } else { item.game.clone() }).size(skin.type_size(Type::Label)).style(skin.muted_text()).width(Length::FillPortion(3)),
            text(len).font(skin.mono()).size(skin.type_size(Type::Caption)).width(80),
            text(human_bytes(item.bytes)).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(80),
            text(item.when()).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(110),
            more_button(app, MenuTarget::LibraryItem(item.path.clone()), false),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let line = pressable(r).on_press(press(app, &item.path)).selected(selected).padding([6.0, 10.0]).width(Length::Fill).speed(skin.motion).style(skin.row_i());
        crate::transitions::glide(skin, list_shown(app), &item.path, with_menu(line, MenuTarget::LibraryItem(item.path.clone()))).into()
    });
    column![
        container(column![head, divider(skin)].spacing(8)).padding(iced::Padding { right: skin.gutter(), ..Default::default() }),
        skin.page(Column::with_children(rows).spacing(2).padding(iced::Padding { bottom: BAR_ROOM * app.drawer_progress(crate::app::Drawer::Picked), ..Default::default() })).height(Length::Fill)
    ]
    .spacing(8)
    .into()
}
