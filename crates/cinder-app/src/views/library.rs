//! Library: browse captures as a thumbnail grid or a list, filter by kind,
//! folder or search, and edit an item's details in the side panel.

use super::menu::{more_button, with_menu, MenuTarget};
use super::{button, divider, empty_state, icon, icon_button, overline, segmented, subtitle, El, Kind, Size};
use crate::app::{Cinder, LibraryFilter, LibraryLayout, LibrarySort, MetaField, Message};
use crate::style::Skin;
use crate::icons::Icon;
use crate::library::{human_age, human_bytes, LibraryItem, Meta, Totals};
use crate::style::Type;
use crate::widgets::{pill_track, pressable};
use cinder_core::cleanup::MediaKind;
use cinder_engine::media::mux::ConvertTarget;
use iced::font::Weight;
use iced::widget::{column, container, image, responsive, row, scrollable, space, stack, text, text_input, Column, Row};
use iced::{Alignment, Border, Color, ContentFit, Length, Shadow};


pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    let totals = Totals::of(&app.library);
    let search = text_input("Search titles, games, folders", &app.library_search)
        .id(super::SEARCH_INPUT)
        .on_input(Message::LibrarySearch)
        .padding([9, 12])
        .size(skin.type_size(Type::Label))
        .width(240)
        .style(skin.input());
    let layout = segmented(skin, &[(LibraryLayout::Grid, "Grid"), (LibraryLayout::List, "List")], app.library_layout, Message::SetLibraryLayout);
    // What is being looked at: a folder, Favourites, or one of the tabs.
    let shown = app.visible_items();
    let bytes: u64 = shown.iter().map(|i| i.bytes).sum();
    let count = if shown.len() == 1 { "1 capture".to_string() } else { format!("{} captures", shown.len()) };
    let (title, about): (String, String) = match (&app.library_folder, app.library_filter) {
        (Some(f), _) => (f.clone(), format!("Folder · {count} · {}", human_bytes(bytes))),
        (None, LibraryFilter::Starred) => ("Favourites".into(), format!("{count} · never cleaned up")),
        _ => (app.tab.label().to_string(), format!("{count} · {} · {} in the whole library", human_bytes(bytes), human_bytes(totals.total_bytes()))),
    };
    let header = row![
        column![text(title).size(skin.type_size(Type::Title)).font(skin.type_font(Type::Title)).line_height(1.1), subtitle(skin, about)].spacing(4).width(Length::Fill),
        row![
            search,
            super::dropdown::pick(skin, &LibrarySort::ALL, Some(app.library_sort), Message::SetLibrarySort),
            layout,
            super::tooltip_key(skin, icon_button(skin, Icon::RefreshCw, Some(Message::RefreshLibrary)), "Look for new files", ""),
            super::tooltip_key(skin, icon_button(skin, Icon::FolderOpen, Some(Message::OpenPath(app.config.storage.clips_dir.clone()))), "Open the clips folder", ""),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(skin.sp(2.0))
    .align_y(Alignment::Center);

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
        match (&app.library_folder, app.library_filter) {
            (Some(_), _) => empty_state(skin, Icon::Folder, "This folder is empty", "Drag captures onto it in the sidebar, or pick it under Folder in a capture's details.", None),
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
    if let Some(bar) = undo_bar(app) {
        main = main.push(bar);
    }
    if !app.marked.is_empty() {
        main = main.push(bulk_bar(app));
    }
    let shown = super::reveal(container(content).width(Length::Fill).height(Length::Fill), app.anim_progress(crate::app::Anim::LibraryView), 10.0, skin.bg, 0.0);
    body = body.push(main.push(shown));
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
        button(skin, Kind::Quiet, Some(Icon::Star), if all_starred { "Remove from Favourites" } else { "Add to Favourites" }, Some(Message::BulkStar(!all_starred)), Size::Sm),
        super::dropdown::dropdown(skin, "Move to folder", folder_opts.into_iter().map(|f| { let m = Message::BulkFolder((f != "No folder").then(|| f.clone())); (f, m) }).collect(), None),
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

    let is_game = |f: &String| app.library.iter().any(|i| i.folder.as_ref() == Some(f) && i.game.eq_ignore_ascii_case(f));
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
    scrollable(col).style(skin.scroll()).height(Length::Fill).into()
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
        scrollable(Column::new().spacing(gap).extend(rows).padding(iced::Padding { right: 14.0, bottom: 8.0, ..Default::default() }))
            .style(skin.scroll())
            .height(Length::Fill)
            .into()
    })
    .into()
}

fn card<'a>(app: &'a Cinder, item: &'a LibraryItem, thumb_h: f32) -> El<'a> {
    let skin = app.skin;
    let marked = app.marked.contains(&item.path);
    let picture: El<'a> = if marked {
        stack![thumb(app, item, thumb_h, skin.radius), container(check_badge(app)).padding(8).align_bottom(thumb_h)].into()
    } else {
        thumb(app, item, thumb_h, skin.radius)
    };
    // When, how big, how much: one quiet line.
    let mut facts = vec![item.short_date()];
    if item.width > 0 {
        facts.push(format!("{}×{}", item.width, item.height));
    }
    facts.push(human_bytes(item.bytes));
    let tag: El<'a> = if item.game.is_empty() {
        text("Untagged").size(skin.type_size(Type::Caption)).style(skin.faint_text()).into()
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
            .push(act(Icon::Upload, "Share for Discord", Message::View(ViewMsg::OpenWith(p.clone(), Pane::Share))))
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
        .on_press(Message::SelectItem(Some(item.path.clone())))
        .on_down(Message::LibDragDown(item.path.clone()))
        .selected(marked)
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

#[allow(dead_code)]
fn meta_line(item: &LibraryItem) -> String {
    let mut parts = Vec::new();
    // The game, unless it is already the name above.
    if !item.game.is_empty() && !item.display_title().eq_ignore_ascii_case(&item.game) {
        parts.push(item.game.clone());
    }
    parts.push(item.short_date());
    parts.push(human_bytes(item.bytes));
    parts.join(" · ")
}

/// Scrubbing a clip's stills by moving the pointer across its thumbnail.
/// The pointer's place is kept in the canvas itself, so moving it redraws
/// only this picture; the app hears once, to load the stills.
struct HoverScrub {
    path: std::path::PathBuf,
    frames: Option<std::sync::Arc<crate::app::Filmstrip>>,
    accent: Color,
    radius: f32,
}

#[derive(Default)]
struct HoverState {
    /// Where the pointer is across the picture, 0..1.
    at: Option<f32>,
    asked: bool,
}

impl iced::widget::canvas::Program<Message> for HoverScrub {
    type State = HoverState;

    fn update(&self, state: &mut HoverState, event: &iced::Event, bounds: iced::Rectangle, cursor: iced::mouse::Cursor) -> Option<iced::widget::canvas::Action<Message>> {
        use iced::widget::canvas::Action;
        let iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. } | iced::mouse::Event::CursorLeft) = event else { return None };
        let at = cursor.position_in(bounds).map(|p| (p.x / bounds.width.max(1.0)).clamp(0.0, 0.999));
        if at == state.at {
            return None;
        }
        state.at = at;
        if at.is_some() && self.frames.is_none() && !state.asked {
            state.asked = true;
            return Some(Action::publish(Message::WantFilmstrip(self.path.clone())));
        }
        Some(Action::request_redraw())
    }

    fn draw(&self, state: &HoverState, renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        let (Some(at), Some(strip)) = (state.at, self.frames.as_ref()) else { return Vec::new() };
        let frames = &strip.frames;
        let mut f = iced::widget::canvas::Frame::new(renderer, bounds.size());
        let i = ((at * frames.len() as f32) as usize).min(frames.len() - 1);
        let mut img = iced::advanced::image::Image::new(frames[i].clone());
        img.border_radius = self.radius.into();
        // Cropped to fill the card, like the thumbnail under it.
        let (sw, sh) = (strip.width.max(1) as f32, strip.height.max(1) as f32);
        let k = (bounds.width / sw).max(bounds.height / sh);
        let (dw, dh) = (sw * k, sh * k);
        f.draw_image(iced::Rectangle { x: (bounds.width - dw) / 2.0, y: (bounds.height - dh) / 2.0, width: dw, height: dh }, img);
        // Where in the clip: a thin line along the bottom.
        let (w, h) = (bounds.width, bounds.height);
        f.fill_rectangle(iced::Point::new(0.0, h - 3.0), iced::Size::new(w, 3.0), Color { a: 0.35, ..Color::BLACK });
        f.fill_rectangle(iced::Point::new(0.0, h - 3.0), iced::Size::new(w * (i + 1) as f32 / frames.len() as f32, 3.0), self.accent);
        vec![f.into_geometry()]
    }
}

/// A thumbnail with its badges (length, star, kind).
pub fn thumb<'a>(app: &'a Cinder, item: &'a LibraryItem, height: f32, radius: f32) -> El<'a> {
    let skin = app.skin;
    // Big pictures use the sharp still when there is one.
    let sharp = app.poster.as_ref().filter(|(p, _)| height > 240.0 && *p == item.path).map(|(_, h)| h);
    let media: El<'a> = match sharp.or_else(|| app.thumbs.get(&item.path)) {
        Some(h) => image(h.clone()).content_fit(ContentFit::Cover).width(Length::Fill).height(Length::Fill).into(),
        None => container(icon(if item.is_video() { Icon::Film } else { Icon::Image }, 22.0, skin.soft(skin.muted, 0.5))).center(Length::Fill).into(),
    };
    // Moving the pointer across a clip scrubs through it.
    let media: El<'a> = if item.is_video() && height >= 100.0 {
        let frames = app.filmstrips.get(&item.path).cloned();
        stack![media, iced::widget::Canvas::new(HoverScrub { path: item.path.clone(), frames, accent: skin.accent, radius }).width(Length::Fill).height(Length::Fill)].into()
    } else {
        media
    };
    let framed = container(media).width(Length::Fill).height(height).clip(true).style(skin.media(radius));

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
    let star = pressable(icon(Icon::Star, 18.0, if item.starred { super::hue::YELLOW } else { Color { a: 0.9, ..Color::WHITE } }))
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

pub fn detail_groups<'a>(app: &'a Cinder, item: &'a LibraryItem) -> El<'a> {
    let skin = app.skin;
    let label = |l: &'a str| text(l).size(skin.type_size(Type::Caption)).font(skin.weight(Weight::Medium)).style(skin.muted_text());
    let field = |l: &'a str, value: &'a str, placeholder: &str, f: MetaField| -> El<'a> {
        column![
            label(l),
            text_input(placeholder, value).on_input(move |s| Message::MetaEdited(f, s)).on_submit(Message::SaveMeta).padding([8, 11]).size(skin.type_size(Type::Label)).width(Length::Fill).style(skin.input()),
        ]
        .spacing(6)
        .width(Length::Fill)
        .into()
    };
    // A themed group: coloured icon and title, then its contents.
    let group = |glyph: Icon, tint: Color, title: &'a str, body: El<'a>| -> El<'a> {
        container(
            column![row![super::icon_tile(skin, glyph, tint, 24.0), text(title).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Semibold))].spacing(10).align_y(Alignment::Center), body]
                .spacing(skin.sp(1.25)),
        )
        .padding(skin.sp(1.5))
        .width(Length::Fill)
        .style(skin.well())
        .into()
    };
    let dirty = app.meta_draft != Meta::of(item);
    let d = &app.meta_draft;

    let about = column![
        field("Title", &d.title, &item.display_title(), MetaField::Title),
        field("Game", &d.game, "Which game is this?", MetaField::Game),
        field("Tags", &d.tags, "clutch, funny, ranked", MetaField::Tags),
        field("Notes", &d.notes, "Anything to remember", MetaField::Notes),
        row![
            space::horizontal(),
            button(skin, Kind::Ghost, None, "Revert", dirty.then(|| Message::SelectItem(Some(item.path.clone()))), Size::Sm),
            button(skin, Kind::Primary, Some(Icon::Check), "Save", dirty.then_some(Message::SaveMeta), Size::Sm),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    ]
    .spacing(skin.sp(1.25));

    let file_stem = item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut folder_opts = vec!["No folder".to_string()];
    folder_opts.extend(app.folders.iter().cloned());
    let current = item.folder.clone().unwrap_or_else(|| "No folder".into());
    let path = item.path.clone();
    let file = column![
        column![
            label("File name"),
            row![
                text_input("File name", &app.rename_draft).id(super::RENAME_INPUT).on_input(Message::RenameDraft).on_submit(Message::CommitRename).padding([8, 11]).size(skin.type_size(Type::Label)).width(Length::Fill).style(skin.input()),
                button(skin, Kind::Secondary, None, "Rename", (app.rename_draft.trim() != file_stem && !app.rename_draft.trim().is_empty()).then_some(Message::CommitRename), Size::Sm),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6),
        column![
            label("Folder"),
            super::dropdown::pick(skin, &folder_opts, Some(current), move |f| Message::MoveToFolder(path.clone(), (f != "No folder").then_some(f))),
        ]
        .spacing(6),
    ]
    .spacing(skin.sp(1.25));

    // Facts as small tiles, two to a row.
    let mut facts: Vec<(&str, String)> = Vec::new();
    if let Some(d) = item.duration {
        facts.push(("Length", crate::app::fmt_duration(std::time::Duration::from_secs_f64(d))));
    }
    if item.width > 0 {
        facts.push(("Resolution", format!("{}×{}", item.width, item.height)));
    }
    if item.is_video() && item.duration.is_some() {
        facts.push(("Audio tracks", item.audio_tracks.to_string()));
    }
    facts.push(("Size", human_bytes(item.bytes)));
    facts.push(("Format", item.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default()));
    facts.push(("Added", human_age(item.modified)));
    let fact = |(k, v): (&'a str, String)| -> El<'a> {
        container(column![text(k).size(skin.type_size(Type::Caption) - 0.5).style(skin.faint_text()), text(v).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium))].spacing(2))
            .padding([8, 10])
            .width(Length::FillPortion(1))
            .style(skin.fill(skin.wash(if skin.dark { 0.05 } else { 0.04 }), skin.r_sm()))
            .into()
    };
    let mut fact_rows = Column::new().spacing(6);
    let mut it = facts.into_iter().peekable();
    while it.peek().is_some() {
        let a = it.next().map(fact);
        let b = it.next().map(fact).unwrap_or_else(|| space::horizontal().width(Length::FillPortion(1)).into());
        fact_rows = fact_rows.push(row![a.unwrap(), b].spacing(6));
    }

    let mut body = column![].spacing(skin.sp(1.25));
    body = body
        .push(group(Icon::Pencil, super::hue::ORANGE, "About", about.into()))
        .push(group(Icon::Folder, super::hue::BLUE, "File", file.into()))
        .push(group(Icon::Info, super::hue::PURPLE, "Info", fact_rows.into()));
    if item.is_video() {
        let converting = app.converting.contains(&item.path);
        let conv = |l: &'a str, t: ConvertTarget| button(skin, Kind::Secondary, None, l, (!converting).then(|| Message::Convert(item.path.clone(), t)), Size::Sm);
        let mut c = column![row![conv("MP4", ConvertTarget::Mp4), conv("MP4 for sharing", ConvertTarget::Mp4Share), conv("MOV", ConvertTarget::Mov)].spacing(6)].spacing(8);
        c = c.push(text(if converting { "Working on it…" } else { "A copy in another format, made in seconds: the picture and sound are not re-encoded." }).size(skin.type_size(Type::Caption)).style(skin.muted_text()));
        body = body.push(group(Icon::FileOutput, super::hue::GREEN, "Convert", c.into()));
    }

    body.into()
}
