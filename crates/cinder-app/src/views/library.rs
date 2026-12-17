//! Library: browse captures as a thumbnail grid or a list, filter by kind,
//! folder or search, and edit an item's details in the side panel.

use super::menu::{more_button, with_menu, MenuTarget};
use super::{badge, button, divider, empty_state, icon, icon_button, overline, page_header, segmented, subtitle, El, Kind, Size};
use crate::app::{Cinder, LibraryFilter, LibraryLayout, LibrarySort, MetaField, Message};
use crate::icons::Icon;
use crate::library::{human_age, human_bytes, LibraryItem, Meta, Totals};
use crate::style::Type;
use crate::widgets::{pill_track, pressable};
use cinder_core::cleanup::MediaKind;
use cinder_engine::media::mux::ConvertTarget;
use iced::font::Weight;
use iced::widget::{column, container, image, pick_list, responsive, row, scrollable, space, stack, text, text_input, Column, Row};
use iced::{Alignment, Border, Color, ContentFit, Length, Shadow};

const RAIL_W: f32 = 196.0;
const DETAILS_W: f32 = 340.0;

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
    let header = page_header(
        skin,
        "Library",
        subtitle(skin, format!("{} captures · {} on disk", totals.count(), human_bytes(totals.total_bytes()))),
        vec![
            search.into(),
            pick_list(LibrarySort::ALL, Some(app.library_sort), Message::SetLibrarySort)
                .text_size(skin.type_size(Type::Label))
                .padding([8, 10])
                .style(skin.pick())
                .menu_style(skin.menu())
                .into(),
            layout,
            icon_button(skin, Icon::RefreshCw, Some(Message::RefreshLibrary)),
            icon_button(skin, Icon::FolderOpen, Some(Message::OpenPath(app.config.storage.clips_dir.clone()))),
        ],
    );

    let items = app.visible_items();

    let content: El<'_> = if app.library.is_empty() {
        empty_state(
            skin,
            Icon::Film,
            "Nothing captured yet",
            "Save a clip, start a recording or take a screenshot and it lands here with a thumbnail.",
            Some(button(skin, Kind::Secondary, Some(Icon::House), "Go to Home", Some(Message::SelectTab(crate::app::Tab::Home)), Size::Md)),
        )
    } else if items.is_empty() {
        empty_state(skin, Icon::Search, "No matches", "Try another filter, folder or search.", None)
    } else {
        match app.library_layout {
            LibraryLayout::Grid => grid(app, items),
            LibraryLayout::List => list(app, items),
        }
    };

    let show_rail = if app.selected.is_some() { app.window_width >= 1380.0 } else { app.window_width >= 960.0 };
    let mut body = Row::new().spacing(skin.sp(2.0)).height(Length::Fill);
    if show_rail {
        body = body.push(rail(app));
    }
    let mut main = Column::new().spacing(skin.sp(1.5)).width(Length::Fill).height(Length::Fill);
    if let Some(bar) = undo_bar(app) {
        main = main.push(bar);
    }
    if !app.marked.is_empty() {
        main = main.push(bulk_bar(app));
    }
    body = body.push(main.push(container(content).width(Length::Fill).height(Length::Fill)));
    if let Some(item) = app.selected_item() {
        body = body.push(details(app, item));
    }
    column![header, body].spacing(skin.sp(2.5)).into()
}

// ---- bulk actions ----------------------------------------------------------------------

/// Shown while several captures are selected: what can be done to all.
fn bulk_bar(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let n = app.marked.len();
    let marked: Vec<&LibraryItem> = app.library.iter().filter(|i| app.marked.contains(&i.path)).collect();
    let bytes: u64 = marked.iter().map(|i| i.bytes).sum();
    let all_starred = !marked.is_empty() && marked.iter().all(|i| i.starred);
    let videos = marked.iter().filter(|i| i.is_video()).count();
    let mut folder_opts = vec!["No folder".to_string()];
    folder_opts.extend(app.folders.iter().cloned());
    let r = row![
        icon(Icon::CircleCheck, 16.0, skin.accent),
        column![
            text(format!("{n} selected")).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold)),
            text(format!("{} · Ctrl click to add or remove, Shift click for a run", human_bytes(bytes))).size(skin.type_size(Type::Caption)).style(skin.muted_text()),
        ]
        .spacing(1),
        space::horizontal(),
        button(skin, Kind::Quiet, Some(Icon::Star), if all_starred { "Unstar" } else { "Star" }, Some(Message::BulkStar(!all_starred)), Size::Sm),
        pick_list(folder_opts, None::<String>, |f| Message::BulkFolder((f != "No folder").then_some(f)))
            .placeholder("Move to folder")
            .text_size(skin.type_size(Type::Label))
            .padding([6, 10])
            .style(skin.pick())
            .menu_style(skin.menu()),
        button(skin, Kind::Quiet, Some(Icon::Film), "Add to Editor", (videos > 0).then_some(Message::BulkToEditor), Size::Sm),
        button(skin, Kind::Danger, Some(Icon::Trash2), "Move to trash", Some(Message::BulkTrash), Size::Sm),
        super::tooltip_key(skin, icon_button(skin, Icon::X, Some(Message::ClearMarks)), "Clear selection", "Esc"),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    container(r).padding([8, 12]).width(Length::Fill).style(skin.raised()).into()
}

/// After moving captures to the trash: a way to put them back.
fn undo_bar(app: &Cinder) -> Option<El<'_>> {
    let skin = app.skin;
    let n = app.last_trashed.len();
    if n == 0 {
        return None;
    }
    let what = if n == 1 { library_name(&app.last_trashed[0].original) } else { format!("{n} captures") };
    let r = row![
        icon(Icon::Trash2, 15.0, skin.muted),
        text(format!("Moved {what} to the trash")).size(skin.type_size(Type::Label)).width(Length::Fill),
        super::tooltip_key(skin, button(skin, Kind::Secondary, Some(Icon::Undo2), "Undo", Some(Message::UndoTrash), Size::Sm), "Put it back", "Ctrl Z"),
        icon_button(skin, Icon::X, Some(Message::DismissUndo)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    Some(container(r).padding([6, 12]).width(Length::Fill).style(skin.well()).into())
}

fn library_name(p: &std::path::Path) -> String {
    crate::library::file_name(p)
}

// ---- left rail: kinds and folders -----------------------------------------------------

fn rail(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let count = |f: LibraryFilter| app.library.iter().filter(|i| f.matches(i)).count();
    let kind_icon = |f: LibraryFilter| match f {
        LibraryFilter::All => Icon::Layers,
        LibraryFilter::Clips => Icon::History,
        LibraryFilter::Sessions => Icon::Video,
        LibraryFilter::Screenshots => Icon::Image,
        LibraryFilter::Starred => Icon::Star,
    };
    let entry = |glyph: Icon, label: String, n: Option<usize>, selected: bool, msg: Message| -> El<'_> {
        let mut r = row![icon(glyph, 15.0, if selected { skin.accent } else { skin.muted }), text(label).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).width(Length::Fill)]
            .spacing(10)
            .align_y(Alignment::Center);
        if let Some(n) = n {
            r = r.push(text(n.to_string()).size(skin.type_size(Type::Caption)).style(skin.faint_text()));
        }
        pressable(r).on_press(msg).selected(selected).padding([7.0, 10.0]).width(Length::Fill).speed(skin.motion).style(skin.nav_i()).into()
    };
    let pill_bg = skin.wash(if skin.dark { 0.07 } else { 0.06 });
    let kinds_sel = if app.library_folder.is_none() { LibraryFilter::ALL.iter().position(|f| *f == app.library_filter) } else { None };
    let kinds = pill_track(
        Column::with_children(
            LibraryFilter::ALL.iter().map(|&f| entry(kind_icon(f), f.label().to_string(), Some(count(f)), app.library_folder.is_none() && app.library_filter == f, Message::SetLibraryFilter(f))),
        )
        .spacing(2),
        kinds_sel,
    )
    .background(pill_bg)
    .border(Border { radius: skin.radius.into(), ..Border::default() })
    .speed(skin.motion);

    let folder_sel = app.library_folder.as_ref().and_then(|f| app.folders.iter().position(|x| x == f));
    let folders = pill_track(
        Column::with_children(app.folders.iter().map(|f| {
            let n = app.library.iter().filter(|i| i.folder.as_ref() == Some(f)).count();
            entry(Icon::Folder, f.clone(), Some(n), app.library_folder.as_ref() == Some(f), Message::SetLibraryFolder(Some(f.clone())))
        }))
        .spacing(2),
        folder_sel,
    )
    .background(pill_bg)
    .border(Border { radius: skin.radius.into(), ..Border::default() })
    .speed(skin.motion);

    let new_folder: El<'_> = match &app.new_folder {
        Some(draft) => row![
            text_input("Folder name", draft)
                .on_input(|s| Message::NewFolderDraft(Some(s)))
                .on_submit(Message::CreateFolder)
                .padding([6, 10])
                .size(skin.type_size(Type::Label))
                .style(skin.input()),
            icon_button(skin, Icon::Check, Some(Message::CreateFolder)),
            icon_button(skin, Icon::X, Some(Message::NewFolderDraft(None))),
        ]
        .spacing(2)
        .align_y(Alignment::Center)
        .into(),
        None => button(skin, Kind::Ghost, Some(Icon::FolderPlus), "New folder", Some(Message::NewFolderDraft(Some(String::new()))), Size::Sm),
    };
    let mut col = column![overline(skin, "Browse"), kinds, space::vertical().height(skin.sp(1.5)), overline(skin, "Folders")].spacing(skin.sp(0.75));
    if app.folders.is_empty() && app.new_folder.is_none() {
        col = col.push(text("Group clips into folders like \"Best of\" or a game.").size(skin.type_size(Type::Caption)).style(skin.faint_text()));
    }
    col = col.push(folders).push(new_folder);
    if let Some(f) = &app.library_folder {
        col = col.push(space::vertical()).push(button(skin, Kind::Ghost, Some(Icon::Trash2), "Delete this folder", Some(Message::DeleteFolder(f.clone())), Size::Sm));
    }
    container(col).width(RAIL_W).height(Length::Fill).into()
}

// ---- grid and list ---------------------------------------------------------------------

fn grid<'a>(app: &'a Cinder, items: Vec<&'a LibraryItem>) -> El<'a> {
    let skin = app.skin;
    responsive(move |size| {
        let gap = skin.sp(2.0);
        let min = 200.0;
        let cols = (((size.width - 14.0 + gap) / (min + gap)).floor() as usize).max(1);
        let col_w = (size.width - 14.0 - gap * (cols - 1) as f32) / cols as f32;
        let thumb_h = (col_w * 9.0 / 16.0).floor();
        let rows = items.chunks(cols).map(|chunk| {
            let mut r = Row::with_children(chunk.iter().map(|i| card(app, i, thumb_h))).spacing(gap);
            for _ in chunk.len()..cols {
                r = r.push(space::horizontal().width(Length::FillPortion(1)));
            }
            r.into()
        });
        scrollable(Column::with_children(rows).spacing(gap).padding(iced::Padding { right: 14.0, bottom: 8.0, ..Default::default() }))
            .style(skin.scroll())
            .height(Length::Fill)
            .into()
    })
    .into()
}

fn card<'a>(app: &'a Cinder, item: &'a LibraryItem, thumb_h: f32) -> El<'a> {
    let skin = app.skin;
    let marked = app.marked.contains(&item.path);
    let selected = marked || app.selected.as_ref() == Some(&item.path);
    let meta = meta_line(item);
    let picture: El<'a> = if marked {
        stack![thumb(app, item, thumb_h, skin.radius), container(check_badge(app)).padding(8).align_bottom(thumb_h)].into()
    } else {
        thumb(app, item, thumb_h, skin.radius)
    };
    let body = column![
        picture,
        column![
            text(item.display_title().to_string()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)).wrapping(iced::widget::text::Wrapping::None),
            text(meta).size(skin.type_size(Type::Caption)).style(skin.muted_text()).wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(3)
        .padding([2, 6]),
    ]
    .spacing(10);
    // Left-click opens the detail panel; right-click (or ⋮ on the
    // thumbnail) opens quick actions.
    let tile = pressable(container(body).clip(true))
        .on_press(Message::SelectItem(Some(item.path.clone())))
        .selected(selected)
        .padding(6)
        .width(Length::Fill)
        .speed(skin.motion)
        .style(skin.tile_i());
    container(with_menu(tile, MenuTarget::LibraryItem(item.path.clone()))).width(Length::FillPortion(1)).into()
}

/// The tick on a selected capture.
fn check_badge(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    container(icon(Icon::Check, 13.0, skin.on_accent))
        .padding(4)
        .style(move |_| iced::widget::container::Style { background: Some(skin.accent.into()), border: Border { radius: 999.0.into(), ..Border::default() }, ..Default::default() })
        .into()
}

fn meta_line(item: &LibraryItem) -> String {
    let mut parts = Vec::new();
    if !item.game.is_empty() {
        parts.push(item.game.clone());
    }
    parts.push(human_age(item.modified));
    parts.push(human_bytes(item.bytes));
    parts.join(" · ")
}

/// A thumbnail with its badges (length, star, kind).
pub fn thumb<'a>(app: &'a Cinder, item: &'a LibraryItem, height: f32, radius: f32) -> El<'a> {
    let skin = app.skin;
    let media: El<'a> = match app.thumbs.get(&item.path) {
        Some(h) => image(h.clone()).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).into(),
        None => container(icon(if item.is_video() { Icon::Film } else { Icon::Image }, 22.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).into(),
    };
    let framed = container(media).width(Length::Fill).height(height).clip(true).style(skin.media(radius));

    let mut top = Row::new().spacing(6).align_y(Alignment::Center);
    let (kind, color) = match item.kind {
        MediaKind::Clip => ("CLIP", skin.accent),
        MediaKind::Session => ("SESSION", skin.recording),
        MediaKind::Screenshot => ("SHOT", skin.success),
        MediaKind::BufferTemp => ("TEMP", skin.muted),
    };
    top = top.push(container(row![super::status_dot(skin, color, 6.0), text(kind).size(skin.type_size(Type::Overline)).font(skin.weight(Weight::Semibold))].spacing(5).align_y(Alignment::Center)).padding([3, 7]).style(skin.scrim_badge()));
    if let Some(folder) = &item.folder {
        top = top.push(container(row![icon(Icon::Folder, 11.0, Color::WHITE), text(folder.clone()).size(skin.type_size(Type::Overline))].spacing(4).align_y(Alignment::Center)).padding([3, 7]).style(skin.scrim_badge()));
    }
    top = top.push(space::horizontal());
    let star = pressable(icon(Icon::Star, 14.0, if item.starred { skin.warning } else { Color { a: 0.85, ..Color::WHITE } }))
        .on_press(Message::ToggleStar(item.path.clone()))
        .padding(5)
        .style(move |i| iced::widget::button::Style {
            background: Some(Color { a: 0.45 + 0.2 * i.hover, ..Color::BLACK }.into()),
            border: Border { radius: 999.0.into(), ..Border::default() },
            text_color: Color::WHITE,
            shadow: Shadow::default(),
            snap: true,
        });
    top = top.push(star);
    top = top.push(more_button(app, MenuTarget::LibraryItem(item.path.clone()), true));

    let mut bottom = Row::new().push(space::horizontal());
    if let Some(d) = item.duration {
        bottom = bottom.push(container(text(crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))).size(skin.type_size(Type::Overline) + 0.5).font(skin.mono())).padding([3, 7]).style(skin.scrim_badge()));
    }
    stack![framed, container(column![top, space::vertical(), bottom]).padding(8).width(Length::Fill).height(height)].into()
}

fn list<'a>(app: &'a Cinder, items: Vec<&'a LibraryItem>) -> El<'a> {
    let skin = app.skin;
    let head = row![
        space::horizontal().width(145),
        text("Name").width(Length::FillPortion(5)),
        text("Game").width(Length::FillPortion(3)),
        text("Length").width(80),
        text("Size").width(80),
        text("Added").width(110),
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
            container(if marked { check_badge(app) } else { space::horizontal().width(21).into() }).width(21),
            container(thumb(app, item, 56.0, skin.r_sm())).width(100),
            row![
                text(item.display_title().to_string()).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)),
                if item.starred { icon(Icon::Star, 12.0, skin.warning) } else { space::horizontal().width(0).into() },
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::FillPortion(5)),
            text(if item.game.is_empty() { "—".to_string() } else { item.game.clone() }).style(skin.muted_text()).width(Length::FillPortion(3)),
            text(len).font(skin.mono()).size(skin.type_size(Type::Caption)).width(80),
            text(human_bytes(item.bytes)).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(80),
            text(human_age(item.modified)).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(110),
            more_button(app, MenuTarget::LibraryItem(item.path.clone()), false),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let line = pressable(r).on_press(Message::SelectItem(Some(item.path.clone()))).selected(selected).padding([6.0, 10.0]).width(Length::Fill).speed(skin.motion).style(skin.row_i());
        with_menu(line, MenuTarget::LibraryItem(item.path.clone()))
    });
    column![
        container(head).padding([0, 0]).style(move |_| iced::widget::container::Style::default()),
        divider(skin),
        scrollable(Column::with_children(rows).spacing(2).padding(iced::Padding { right: 14.0, ..Default::default() })).style(skin.scroll()).height(Length::Fill)
    ]
    .spacing(8)
    .into()
}

// ---- details panel --------------------------------------------------------------------------

fn details<'a>(app: &'a Cinder, item: &'a LibraryItem) -> El<'a> {
    let skin = app.skin;
    let field = |label: &'a str, value: &'a str, placeholder: &'a str, f: MetaField| -> El<'a> {
        column![
            text(label).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(skin.muted_text()),
            text_input(placeholder, value)
                .on_input(move |s| Message::MetaEdited(f, s))
                .on_submit(Message::SaveMeta)
                .padding([7, 10])
                .size(skin.type_size(Type::Label))
                .style(skin.input()),
        ]
        .spacing(5)
        .into()
    };
    let dirty = app.meta_draft != Meta::of(item);
    let d = &app.meta_draft;

    let file_stem = item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let rename = column![
        text("File name").size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(skin.muted_text()),
        row![
            text_input("File name", &app.rename_draft)
                .id(super::RENAME_INPUT)
                .on_input(Message::RenameDraft)
                .on_submit(Message::CommitRename)
                .padding([7, 10])
                .size(skin.type_size(Type::Label))
                .style(skin.input()),
            button(skin, Kind::Secondary, None, "Rename", (app.rename_draft.trim() != file_stem && !app.rename_draft.trim().is_empty()).then_some(Message::CommitRename), Size::Sm),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    ]
    .spacing(5);

    let mut folder_opts = vec!["No folder".to_string()];
    folder_opts.extend(app.folders.iter().cloned());
    let current = item.folder.clone().unwrap_or_else(|| "No folder".into());
    let path = item.path.clone();
    let folder = column![
        text("Folder").size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(skin.muted_text()),
        pick_list(folder_opts, Some(current), move |f| Message::MoveToFolder(path.clone(), (f != "No folder").then_some(f)))
            .text_size(skin.type_size(Type::Label))
            .padding([7, 10])
            .width(Length::Fill)
            .style(skin.pick())
            .menu_style(skin.menu()),
    ]
    .spacing(5);

    let info_row = |k: &'a str, v: String| -> El<'a> {
        row![text(k).size(skin.type_size(Type::Caption)).style(skin.muted_text()).width(96), text(v).size(skin.type_size(Type::Caption))].spacing(8).into()
    };
    let mut info = column![].spacing(6);
    if let Some(d) = item.duration {
        info = info.push(info_row("Length", crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))));
    }
    if item.width > 0 {
        info = info.push(info_row("Resolution", format!("{}×{}", item.width, item.height)));
    }
    if item.is_video() && item.duration.is_some() {
        info = info.push(info_row("Audio tracks", item.audio_tracks.to_string()));
    }
    info = info
        .push(info_row("Size", human_bytes(item.bytes)))
        .push(info_row("Added", human_age(item.modified)))
        .push(info_row("Format", item.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default()));

    let mut actions = column![row![
        container(button(skin, Kind::Primary, Some(Icon::Play), "Open", Some(Message::OpenPath(item.path.clone())), Size::Md)).width(Length::Fill),
        icon_button(skin, Icon::FolderOpen, Some(Message::Reveal(item.path.clone()))),
        icon_button(skin, Icon::Star, Some(Message::ToggleStar(item.path.clone()))),
        icon_button(skin, Icon::Trash2, Some(Message::TrashItem(item.path.clone()))),
    ]
    .spacing(4)
    .align_y(Alignment::Center)]
    .spacing(skin.sp(1.0));
    if item.is_video() {
        let converting = app.converting.contains(&item.path);
        let conv = |label: &'a str, t: ConvertTarget| button(skin, Kind::Secondary, None, label, (!converting).then(|| Message::Convert(item.path.clone(), t)), Size::Sm);
        actions = actions
            .push(button(skin, Kind::Secondary, Some(Icon::Film), "Add to Editor", Some(Message::OpenInEditor(item.path.clone())), Size::Md))
            .push(
                column![
                    row![overline(skin, "Convert, no re-encode"), space::horizontal(), if converting { badge(skin, "WORKING", skin.accent) } else { space::horizontal().width(0).into() }].align_y(Alignment::Center),
                    row![conv("MP4", ConvertTarget::Mp4), conv("MP4 share", ConvertTarget::Mp4Share), conv("MOV", ConvertTarget::Mov)].spacing(6),
                ]
                .spacing(8),
            );
    }

    let header = row![
        overline(skin, "Details"),
        space::horizontal(),
        more_button(app, MenuTarget::LibraryItem(item.path.clone()), false),
        icon_button(skin, Icon::X, Some(Message::SelectItem(None))),
    ]
    .align_y(Alignment::Center);

    let save = row![
        space::horizontal(),
        button(skin, Kind::Ghost, None, "Revert", dirty.then(|| Message::SelectItem(Some(item.path.clone()))), Size::Sm),
        button(skin, Kind::Primary, Some(Icon::Check), "Save details", dirty.then_some(Message::SaveMeta), Size::Sm),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let body = column![
        header,
        thumb(app, item, (DETAILS_W - 40.0) * 9.0 / 16.0, skin.radius),
        actions,
        divider(skin),
        field("Title", &d.title, item.display_title(), MetaField::Title),
        field("Game", &d.game, "Which game is this?", MetaField::Game),
        field("Tags", &d.tags, "clutch, funny, ranked", MetaField::Tags),
        field("Notes", &d.notes, "Anything to remember", MetaField::Notes),
        save,
        divider(skin),
        rename,
        folder,
        divider(skin),
        info,
    ]
    .spacing(skin.sp(1.5));

    container(scrollable(container(body).padding(iced::Padding { right: 16.0, ..Default::default() })).style(skin.scroll()).height(Length::Fill))
        .padding(skin.sp(2.0))
        .width(DETAILS_W)
        .height(Length::Fill)
        .style(skin.card())
        .into()
}
