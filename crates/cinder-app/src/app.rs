//! Application state, messages, update and subscriptions.

use crate::library::{self, LibraryItem};
use crate::style::Skin;
use crate::{ipc, tray, views};
use cinder_core::brand::APP_DISPLAY_NAME;
use cinder_core::cleanup::MediaKind;
use cinder_core::ipc::Action;
use cinder_core::theme::ThemeDef;
use cinder_core::Config;
use cinder_engine::media::mux::{self, ConvertTarget};
use cinder_engine::{Command, EngineHandle, EngineStatus, Event, RecordingState, ScreenshotKind};
use iced::animation::Easing;
use iced::time::Instant;
use iced::{window, Animation, Element, Subscription, Task, Theme};
use crate::icons::Icon;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Library,
    Editor,
    Audio,
    Settings,
    About,
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Home, Tab::Library, Tab::Editor, Tab::Audio, Tab::Settings, Tab::About];
    /// The main navigation; About sits on its own at the foot of the sidebar.
    pub const MAIN: [Tab; 5] = [Tab::Home, Tab::Library, Tab::Editor, Tab::Audio, Tab::Settings];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Home => "Home",
            Tab::Library => "Library",
            Tab::Editor => "Editor",
            Tab::Audio => "Audio",
            Tab::Settings => "Settings",
            Tab::About => "About",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Tab::Home => Icon::House,
            Tab::Library => Icon::LayoutGrid,
            Tab::Editor => Icon::Scissors,
            Tab::Audio => Icon::AudioLines,
            Tab::Settings => Icon::Settings,
            Tab::About => Icon::Info,
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Capture,
    Hotkeys,
    Storage,
    Games,
    Appearance,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 6] = [
        SettingsPage::General,
        SettingsPage::Capture,
        SettingsPage::Hotkeys,
        SettingsPage::Storage,
        SettingsPage::Games,
        SettingsPage::Appearance,
    ];

    pub fn icon(self) -> Icon {
        match self {
            SettingsPage::General => Icon::SlidersHorizontal,
            SettingsPage::Capture => Icon::Video,
            SettingsPage::Hotkeys => Icon::Keyboard,
            SettingsPage::Storage => Icon::HardDrive,
            SettingsPage::Games => Icon::Gamepad2,
            SettingsPage::Appearance => Icon::Palette,
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            SettingsPage::General => "Startup, tray and notifications",
            SettingsPage::Capture => "Quality, replay buffer and formats",
            SettingsPage::Hotkeys => "Global shortcuts",
            SettingsPage::Storage => "Folders, names and cleanup",
            SettingsPage::Games => "Detection and per-game rules",
            SettingsPage::Appearance => "Themes and fine-tuning",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::General => "General",
            SettingsPage::Capture => "Capture",
            SettingsPage::Hotkeys => "Hotkeys",
            SettingsPage::Storage => "Storage",
            SettingsPage::Games => "Games",
            SettingsPage::Appearance => "Appearance",
        }
    }
}

/// Collapsible "Pro" sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Drawer {
    Encoder,
    AudioAdvanced,
    StorageRules,
    Hotkeys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryFilter {
    All,
    Clips,
    Sessions,
    Screenshots,
    Starred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryLayout {
    Grid,
    List,
}

/// Which metadata field an edit in the details panel touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaField {
    Title,
    Game,
    Tags,
    Notes,
}

impl LibraryFilter {
    pub const ALL: [LibraryFilter; 5] =
        [LibraryFilter::All, LibraryFilter::Clips, LibraryFilter::Sessions, LibraryFilter::Screenshots, LibraryFilter::Starred];

    pub fn label(self) -> &'static str {
        match self {
            LibraryFilter::All => "All",
            LibraryFilter::Clips => "Clips",
            LibraryFilter::Sessions => "Sessions",
            LibraryFilter::Screenshots => "Screenshots",
            LibraryFilter::Starred => "Starred",
        }
    }

    pub fn matches(self, item: &LibraryItem) -> bool {
        match self {
            LibraryFilter::All => true,
            LibraryFilter::Clips => item.kind == MediaKind::Clip,
            LibraryFilter::Sessions => item.kind == MediaKind::Session,
            LibraryFilter::Screenshots => item.kind == MediaKind::Screenshot,
            LibraryFilter::Starred => item.starred,
        }
    }
}

/// A config change from a settings control. Wrapping a closure keeps every
/// control a one-liner instead of needing a message variant per field.
#[derive(Clone)]
pub struct Edit(pub Arc<dyn Fn(&mut Config) + Send + Sync>);

impl fmt::Debug for Edit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Edit(..)")
    }
}

pub fn edit(f: impl Fn(&mut Config) + Send + Sync + 'static) -> Message {
    Message::Edit(Edit(Arc::new(f)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Clip,
    Recording,
    Screenshot,
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub title: String,
    pub body: String,
    pub path: Option<PathBuf>,
    pub born: Instant,
    pub visible: Animation<bool>,
}

impl Toast {
    pub const LIFETIME: Duration = Duration::from_millis(3500);
}

/// Smoothed meter level with peak hold.
#[derive(Debug, Clone, Copy, Default)]
pub struct Meter {
    pub level: f32,
    pub peak: f32,
    pub peak_age: f32,
}

impl Meter {
    fn feed(&mut self, target: f32) {
        // Fast attack, handled per event; release happens in `decay`.
        if target > self.level {
            self.level = target;
        }
        if target >= self.peak {
            self.peak = target;
            self.peak_age = 0.0;
        }
    }

    fn decay(&mut self, dt: f32) {
        self.level = (self.level - dt * 1.6).max(0.0);
        self.peak_age += dt;
        if self.peak_age > 1.0 {
            self.peak = (self.peak - dt * 0.8).max(self.level);
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    WindowOpened(window::Id),
    WindowCloseRequested(window::Id),
    WindowClosed(window::Id),
    Frame(Instant),

    SelectTab(Tab),
    SelectSettings(SettingsPage),
    ToggleDrawer(Drawer),

    EngineReady(EngineHandle),
    Engine(Event),
    Run(Action),
    Screenshot(ScreenshotKind),
    DismissToast(u64),

    Edit(Edit),
    ResetCustomFromPreset,
    ReloadThemes,
    OpenPath(PathBuf),

    WindowResized(iced::Size),

    LibraryLoaded(Result<LibrarySnapshot, String>),
    RefreshLibrary,
    SetLibraryFilter(LibraryFilter),
    SetLibraryFolder(Option<String>),
    SetLibraryLayout(LibraryLayout),
    LibrarySearch(String),
    SelectItem(Option<PathBuf>),
    MetaEdited(MetaField, String),
    SaveMeta,
    RenameDraft(String),
    CommitRename,
    MoveToFolder(PathBuf, Option<String>),
    NewFolderDraft(Option<String>),
    CreateFolder,
    DeleteFolder(String),
    TrashItem(PathBuf),
    ThumbReady(PathBuf, Option<iced::widget::image::Handle>),
    Probed(PathBuf, Option<cinder_engine::media::thumbs::MediaInfo>),
    ToggleStar(PathBuf),
    Reveal(PathBuf),
    OpenInEditor(PathBuf),
    Ed(crate::editor::EdMsg),
    FileDropped(PathBuf),
    EditorKey(iced::keyboard::Key, iced::keyboard::Modifiers),
    /// Jump to the Library with this item selected.
    OpenInLibrary(PathBuf),
    Convert(PathBuf, ConvertTarget),
    Converted(PathBuf, Result<PathBuf, String>),

    /// New in and out points, in seconds.

    IpcReady(Result<PathBuf, String>),
    /// Put the About page's build details on the clipboard.
    CopyBuildInfo,
    /// Rejected input; changes nothing.
    Noop,
}

pub struct Cinder {
    pub config: Config,
    pub config_path: PathBuf,
    pub user_themes: Vec<ThemeDef>,
    pub skin: Skin,
    pub theme: Theme,
    pub theme_errors: Vec<String>,

    pub window: Option<window::Id>,
    pub tab: Tab,
    pub tab_anim: Animation<f32>,
    pub settings_page: SettingsPage,
    pub drawers: std::collections::BTreeMap<Drawer, Animation<bool>>,
    pub now: Instant,
    last_frame: Instant,

    pub engine: Option<EngineHandle>,
    pub status: EngineStatus,
    pub meters: [Meter; 4],

    pub toasts: Vec<Toast>,
    next_toast: u64,

    pub window_width: f32,
    pub window_height: f32,
    pub page_anim: Animation<bool>,
    pub preview: Option<iced::widget::image::Handle>,

    pub library: Vec<LibraryItem>,
    pub folders: Vec<String>,
    pub library_filter: LibraryFilter,
    pub library_folder: Option<String>,
    pub library_layout: LibraryLayout,
    pub library_search: String,
    pub selected: Option<PathBuf>,
    pub meta_draft: library::Meta,
    pub rename_draft: String,
    pub new_folder: Option<String>,
    pub thumbs: HashMap<PathBuf, iced::widget::image::Handle>,
    thumbs_pending: HashSet<PathBuf>,
    probes_pending: HashSet<PathBuf>,
    pub editor: crate::editor::EditorState,
    pub converting: std::collections::BTreeSet<PathBuf>,
    pub ipc_socket: Option<Result<PathBuf, String>>,
}

impl Cinder {
    pub fn boot() -> (Self, Task<Message>) {
        let config_path = Config::default_path();
        let (config, load_error) = match Config::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(e.to_string())),
        };
        let (user_themes, theme_errors) = ThemeDef::load_dir(&Config::themes_dir());
        let def = ThemeDef::by_name(&config.appearance.theme, &user_themes);
        let skin = Skin::new(&def, &config.appearance);
        let now = Instant::now();

        let mut app = Self {
            theme: skin.iced_theme(&def.name),
            skin,
            config,
            config_path,
            user_themes,
            theme_errors,
            window: None,
            tab: Tab::Home,
            tab_anim: Animation::new(0.0).easing(Easing::EaseOutCubic),
            settings_page: SettingsPage::Capture,
            drawers: Default::default(),
            now,
            last_frame: now,
            engine: None,
            status: EngineStatus::default(),
            meters: Default::default(),
            toasts: Vec::new(),
            next_toast: 0,
            window_width: 1240.0,
            window_height: 820.0,
            page_anim: Animation::new(true),
            preview: None,
            library: Vec::new(),
            folders: Vec::new(),
            library_filter: LibraryFilter::All,
            library_folder: None,
            library_layout: LibraryLayout::Grid,
            library_search: String::new(),
            selected: None,
            meta_draft: Default::default(),
            rename_draft: String::new(),
            new_folder: None,
            thumbs: HashMap::new(),
            thumbs_pending: HashSet::new(),
            probes_pending: HashSet::new(),
            editor: Default::default(),
            converting: Default::default(),
            ipc_socket: None,
        };
        if let Some(e) = load_error {
            app.toast(ToastKind::Error, "Settings file has an error", &format!("{e}. Using defaults; your file was not changed."), None);
        }

        let mut tasks = vec![app.refresh_library()];
        if !app.config.general.start_minimized {
            tasks.push(app.open_window());
        }
        (app, Task::batch(tasks))
    }

    pub fn title(&self, _window: window::Id) -> String {
        APP_DISPLAY_NAME.to_owned()
    }

    pub fn theme(&self, _window: window::Id) -> Theme {
        self.theme.clone()
    }

    fn open_window(&mut self) -> Task<Message> {
        if let Some(id) = self.window {
            return window::gain_focus(id);
        }
        let (_id, open) = window::open(window::Settings {
            size: iced::Size::new(1280.0, 820.0),
            min_size: Some(iced::Size::new(880.0, 600.0)),
            exit_on_close_request: false,
            icon: window_icon(),
            // Matches cinder.desktop, so docks and taskbars show the Cinder icon.
            platform_specific: window::settings::PlatformSpecific { application_id: "cinder".into(), ..Default::default() },
            ..Default::default()
        });
        open.map(Message::WindowOpened)
    }

    pub fn toast(&mut self, kind: ToastKind, title: &str, body: &str, path: Option<PathBuf>) {
        // Toasts only make sense with a window; the tray/notifications cover the rest.
        if self.window.is_none() && kind != ToastKind::Error {
            return;
        }
        self.next_toast += 1;
        let now = Instant::now();
        let visible = Animation::new(false).duration(self.skin.ms(220)).easing(Easing::EaseOutCubic).go(true, now);
        self.toasts.push(Toast { id: self.next_toast, kind, title: title.into(), body: body.into(), path, born: now, visible });
        // Keep at most four on screen.
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn send(&self, cmd: Command) {
        if let Some(engine) = &self.engine {
            engine.send(cmd);
        }
    }

    pub fn refresh_library(&self) -> Task<Message> {
        let config = self.config.clone();
        library_task(move |db| {
            let items = library::sync(db, &config).map_err(|e| e.to_string())?;
            let removed = library::run_cleanup(&config, &items);
            let items = if removed.is_empty() { items } else { library::sync(db, &config).map_err(|e| e.to_string())? };
            Ok(LibrarySnapshot { items, folders: library::folders(db).map_err(|e| e.to_string())?, removed })
        })
    }

    /// Run a change against the database, then reload.
    fn library_op(&self, op: impl FnOnce(&mut rusqlite::Connection) -> Result<(), String> + Send + 'static) -> Task<Message> {
        library_task(move |db| {
            op(db)?;
            Ok(LibrarySnapshot {
                items: library::items(db).map_err(|e| e.to_string())?,
                folders: library::folders(db).map_err(|e| e.to_string())?,
                removed: Vec::new(),
            })
        })
    }

    /// Start thumbnails and probes for items that don't have them yet.
    fn fill_library_details(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for item in &self.library {
            if !self.thumbs.contains_key(&item.path) && self.thumbs_pending.insert(item.path.clone()) {
                let it = item.clone();
                let path = item.path.clone();
                tasks.push(Task::perform(
                    async move {
                        let _permit = WORK_SLOTS.acquire().await;
                        tokio::task::spawn_blocking(move || library::thumbnail(&it)).await.ok().flatten()
                    },
                    move |t| Message::ThumbReady(path.clone(), t.map(|(w, h, rgba)| iced::widget::image::Handle::from_rgba(w, h, rgba))),
                ));
            }
            if item.is_video() && item.duration.is_none() && self.probes_pending.insert(item.path.clone()) {
                let path = item.path.clone();
                let p2 = path.clone();
                tasks.push(Task::perform(
                    async move {
                        let _permit = WORK_SLOTS.acquire().await;
                        tokio::task::spawn_blocking(move || {
                            let info = cinder_engine::media::thumbs::info(&p2).ok()?;
                            if let Ok(db) = library::open_db(&library::db_path()) {
                                let _ = library::set_probe(&db, &p2, &info);
                            }
                            Some(info)
                        })
                        .await
                        .ok()
                        .flatten()
                    },
                    move |info| Message::Probed(path.clone(), info),
                ));
            }
        }
        Task::batch(tasks)
    }

    pub fn selected_item(&self) -> Option<&LibraryItem> {
        let sel = self.selected.as_ref()?;
        self.library.iter().find(|i| &i.path == sel)
    }

    fn select(&mut self, path: Option<PathBuf>) {
        self.selected = path;
        if let Some(item) = self.selected_item() {
            let (meta, stem) = (library::Meta::of(item), item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            self.meta_draft = meta;
            self.rename_draft = stem;
        }
    }

    /// Mirror the engine state into the tray.
    fn publish_tray(&self) {
        let s = &self.status;
        let (state, headline) = match s.recording {
            RecordingState::Recording => (tray::TrayState::Recording, format!("Recording {}", fmt_duration(s.recording_elapsed))),
            RecordingState::Paused => (tray::TrayState::Paused, format!("Paused at {}", fmt_duration(s.recording_elapsed))),
            RecordingState::Idle if s.replay_enabled => (tray::TrayState::Buffering, format!("Replay ready · {}", fmt_duration(s.buffered))),
            RecordingState::Idle => (tray::TrayState::Idle, "Replay buffer off".into()),
        };
        tray::publish(tray::TrayView {
            state,
            headline,
            game: s.game.clone(),
            replay_on: s.replay_enabled,
            mic_on: self.config.audio.mic_enabled && !s.mic_muted,
            actions: self.config.general.tray_actions.clone(),
        });
    }

    fn rebuild_skin(&mut self) {
        let def = ThemeDef::by_name(&self.config.appearance.theme, &self.user_themes);
        self.skin = Skin::new(&def, &self.config.appearance);
        self.theme = self.skin.iced_theme(&def.name);
    }

    fn save_config(&mut self) {
        if let Err(e) = self.config.save(&self.config_path) {
            self.toast(ToastKind::Error, "Could not save settings", &e.to_string(), None);
        }
    }

    /// True while anything on screen is moving, so frames are only requested then.
    pub fn is_animating(&self) -> bool {
        let now = self.now;
        self.window.is_some()
            && (self.tab_anim.is_animating(now)
                || self.page_anim.is_animating(now)
                || self.drawers.values().any(|d| d.is_animating(now))
                || !self.toasts.is_empty()
                || self.meters.iter().any(|m| m.level > 0.001 || m.peak > 0.001)
                || self.status.recording == RecordingState::Recording)
    }

    pub fn drawer_open(&self, d: Drawer) -> bool {
        self.drawers.get(&d).is_some_and(|a| a.value())
    }

    /// 0.0 (closed) to 1.0 (open), eased.
    pub fn drawer_progress(&self, d: Drawer) -> f32 {
        self.drawers.get(&d).map(|a| a.interpolate(0.0, 1.0, self.now)).unwrap_or(0.0)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowOpened(id) => {
                self.window = Some(id);
                self.publish_tray();
                self.send(Command::SetMetering(true));
                return self.refresh_library();
            }
            Message::WindowCloseRequested(id) => {
                if self.config.general.close_to_tray {
                    return window::close(id);
                }
                self.send(Command::Shutdown);
                return iced::exit();
            }
            Message::WindowClosed(id) => {
                if self.window == Some(id) {
                    // Drop everything that only matters while visible.
                    self.window = None;
                    self.toasts.clear();
                    self.meters = Default::default();
                    self.preview = None;
                    self.send(Command::SetMetering(false));
                }
            }
            Message::Frame(now) => {
                let dt = (now - self.last_frame).as_secs_f32().min(0.1);
                self.last_frame = now;
                self.now = now;
                for m in &mut self.meters {
                    m.decay(dt);
                }
                for t in &mut self.toasts {
                    if t.visible.value() && now.duration_since(t.born) > Toast::LIFETIME {
                        t.visible.go_mut(false, now);
                    }
                }
                self.toasts.retain(|t| t.visible.value() || t.visible.is_animating(now));
            }

            Message::SelectTab(tab) => {
                self.now = Instant::now();
                if tab != self.tab {
                    self.page_anim = Animation::new(false).duration(self.skin.ms(240)).easing(Easing::EaseOutCubic).go(true, self.now);
                }
                self.tab = tab;
                self.tab_anim = self.tab_anim.clone().duration(self.skin.ms(200)).go(tab.index() as f32, self.now);
                if tab == Tab::Library {
                    return self.refresh_library();
                }
                if tab == Tab::Editor {
                    let mut tasks = vec![crate::editor::load_assets(&mut self.editor)];
                    if self.editor.frame.is_none() {
                        tasks.push(crate::editor::update(self, crate::editor::EdMsg::Seek(self.editor.playhead)));
                    }
                    return Task::batch(tasks);
                }
            }
            Message::SelectSettings(page) => self.settings_page = page,
            Message::ToggleDrawer(d) => {
                self.now = Instant::now();
                let ms = self.skin.ms(220);
                let anim = self.drawers.entry(d).or_insert_with(|| Animation::new(false).easing(Easing::EaseOutCubic));
                let open = !anim.value();
                *anim = anim.clone().duration(ms).go(open, self.now);
            }

            Message::EngineReady(handle) => {
                handle.send(Command::SetMetering(self.window.is_some()));
                self.engine = Some(handle);
            }
            Message::Engine(event) => return self.on_engine(event),
            Message::Run(action) => return self.run(action),
            Message::Screenshot(kind) => self.send(Command::Screenshot(kind)),
            Message::DismissToast(id) => {
                let now = Instant::now();
                if let Some(t) = self.toasts.iter_mut().find(|t| t.id == id) {
                    t.visible.go_mut(false, now);
                }
            }

            Message::Edit(Edit(f)) => {
                let before = self.config.appearance.clone();
                f(&mut self.config);
                if self.config.appearance != before {
                    self.rebuild_skin();
                }
                self.send(Command::ApplyConfig(Box::new(self.config.clone())));
                self.save_config();
                self.publish_tray();
            }
            Message::ResetCustomFromPreset => {
                let base = match self.config.capture.preset {
                    cinder_core::preset::Preset::Custom => cinder_core::preset::Preset::Balanced1080p60,
                    p => p,
                };
                self.config.capture.custom = base.profile();
                self.send(Command::ApplyConfig(Box::new(self.config.clone())));
                self.save_config();
            }
            Message::ReloadThemes => {
                let dir = Config::themes_dir();
                let _ = std::fs::create_dir_all(&dir);
                let (themes, errors) = ThemeDef::load_dir(&dir);
                self.user_themes = themes;
                self.theme_errors = errors;
                self.rebuild_skin();
            }
            Message::OpenPath(path) => {
                let _ = std::fs::create_dir_all(&path);
                library::open_path(&path);
            }

            Message::WindowResized(size) => {
                self.window_width = size.width;
                self.window_height = size.height;
            }
            Message::LibraryLoaded(res) => match res {
                Ok(snap) => {
                    self.library = snap.items;
                    self.folders = snap.folders;
                    if let Some(f) = &self.library_folder
                        && !self.folders.contains(f) {
                            self.library_folder = None;
                        }
                    if self.selected.as_ref().is_some_and(|p| !self.library.iter().any(|i| &i.path == p)) {
                        self.selected = None;
                    }
                    self.thumbs.retain(|p, _| snap_contains(&self.library, p));
                    if !snap.removed.is_empty() {
                        let body = format!("{} file(s) removed by your storage rules.", snap.removed.len());
                        self.toast(ToastKind::Info, "Storage cleaned up", &body, None);
                    }
                    return self.fill_library_details();
                }
                Err(e) => self.toast(ToastKind::Error, "Library problem", &e, None),
            },
            Message::RefreshLibrary => return self.refresh_library(),
            Message::SetLibraryFilter(f) => {
                self.library_filter = f;
                self.library_folder = None;
            }
            Message::SetLibraryFolder(f) => {
                self.library_folder = f;
                self.library_filter = LibraryFilter::All;
            }
            Message::SetLibraryLayout(l) => self.library_layout = l,
            Message::LibrarySearch(q) => self.library_search = q,
            Message::SelectItem(p) => {
                let same = p.is_some() && p == self.selected;
                self.select(if same { None } else { p });
            }
            Message::MetaEdited(field, v) => match field {
                MetaField::Title => self.meta_draft.title = v,
                MetaField::Game => self.meta_draft.game = v,
                MetaField::Tags => self.meta_draft.tags = v,
                MetaField::Notes => self.meta_draft.notes = v,
            },
            Message::SaveMeta => {
                if let Some(path) = self.selected.clone() {
                    let meta = self.meta_draft.clone();
                    return self.library_op(move |db| library::set_meta(db, &path, &meta).map_err(|e| e.to_string()));
                }
            }
            Message::RenameDraft(v) => self.rename_draft = v,
            Message::CommitRename => {
                if let Some(path) = self.selected.clone() {
                    let stem = self.rename_draft.clone();
                    let new = path.with_file_name(format!(
                        "{}.{}",
                        cinder_core::template::sanitize(stem.trim()),
                        path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
                    ));
                    self.selected = Some(new);
                    return self.library_op(move |db| library::rename_file(db, &path, &stem).map(|_| ()));
                }
            }
            Message::MoveToFolder(path, folder) => {
                return self.library_op(move |db| library::set_folder(db, &path, folder.as_deref()).map_err(|e| e.to_string()));
            }
            Message::NewFolderDraft(v) => self.new_folder = v,
            Message::CreateFolder => {
                if let Some(name) = self.new_folder.take().filter(|n| !n.trim().is_empty()) {
                    self.library_folder = Some(name.trim().to_string());
                    return self.library_op(move |db| library::add_folder(db, &name).map_err(|e| e.to_string()));
                }
            }
            Message::DeleteFolder(name) => {
                if self.library_folder.as_deref() == Some(&name) {
                    self.library_folder = None;
                }
                return self.library_op(move |db| library::delete_folder(db, &name).map_err(|e| e.to_string()));
            }
            Message::TrashItem(path) => {
                if self.selected.as_ref() == Some(&path) {
                    self.selected = None;
                }
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match library::move_to_trash(&path) {
                    Ok(()) => self.toast(ToastKind::Info, "Moved to trash", &name, None),
                    Err(e) => self.toast(ToastKind::Error, "Could not move to trash", &e.to_string(), None),
                }
                return self.refresh_library();
            }
            Message::ThumbReady(path, handle) => {
                self.thumbs_pending.remove(&path);
                if let Some(h) = handle {
                    self.thumbs.insert(path, h);
                }
            }
            Message::Probed(path, info) => {
                if let (Some(info), Some(item)) = (info, self.library.iter_mut().find(|i| i.path == path)) {
                    item.duration = Some(info.duration);
                    item.width = info.width;
                    item.height = info.height;
                    item.audio_tracks = info.audio_tracks;
                }
            }
            Message::ToggleStar(path) => {
                let starred = !self.library.iter().any(|i| i.path == path && i.starred);
                for item in self.library.iter_mut().filter(|i| i.path == path) {
                    item.starred = starred;
                }
                return self.library_op(move |db| library::set_starred(db, &path, starred).map_err(|e| e.to_string()));
            }
            Message::Reveal(path) => library::reveal(&path),
            Message::OpenInEditor(path) => return crate::editor::update(self, crate::editor::EdMsg::Add(path)),
            Message::Ed(msg) => return crate::editor::update(self, msg),
            Message::FileDropped(path) => {
                if crate::editor::is_media(&path) {
                    return crate::editor::update(self, crate::editor::EdMsg::Picked(Ok(vec![path])));
                }
            }
            Message::EditorKey(key, mods) => {
                use crate::editor::EdMsg;
                use iced::keyboard::{key::Named, Key};
                if self.tab != Tab::Editor {
                    return Task::none();
                }
                let msg = match (key.as_ref(), mods.control(), mods.shift()) {
                    (Key::Named(Named::Space), _, _) => EdMsg::TogglePlay,
                    (Key::Character("s"), false, _) => EdMsg::Split,
                    (Key::Named(Named::Delete | Named::Backspace), _, _) => EdMsg::Delete,
                    (Key::Character("z"), true, false) => EdMsg::Undo,
                    (Key::Character("z"), true, true) | (Key::Character("y"), true, _) => EdMsg::Redo,
                    (Key::Character("d"), true, _) => EdMsg::Duplicate,
                    (Key::Named(Named::ArrowLeft), _, false) => EdMsg::Step(-1.0),
                    (Key::Named(Named::ArrowRight), _, false) => EdMsg::Step(1.0),
                    (Key::Named(Named::ArrowLeft), _, true) => EdMsg::JumpCut(-1),
                    (Key::Named(Named::ArrowRight), _, true) => EdMsg::JumpCut(1),
                    (Key::Named(Named::Home), _, _) => EdMsg::Seek(0.0),
                    (Key::Named(Named::End), _, _) => EdMsg::Seek(f64::MAX),
                    _ => return Task::none(),
                };
                return crate::editor::update(self, msg);
            }
            Message::OpenInLibrary(path) => {
                self.library_filter = LibraryFilter::All;
                self.library_folder = None;
                self.library_search.clear();
                self.select(Some(path));
                return self.update(Message::SelectTab(Tab::Library));
            }
            Message::Convert(path, target) => {
                if !self.converting.insert(path.clone()) {
                    return Task::none();
                }
                let suffix = if path.extension().and_then(|e| e.to_str()) == Some(target.extension()) || target == ConvertTarget::Mp4Share {
                    Some(if target == ConvertTarget::Mp4Share { "share" } else { "converted" })
                } else {
                    None
                };
                let out = library::sibling_path(&path, suffix, target.extension());
                let input = path.clone();
                return Task::perform(
                    blocking(move || mux::convert(&input, &out, target).map(|_| out).map_err(|e| e.to_string())),
                    move |res| Message::Converted(path.clone(), res),
                );
            }
            Message::Converted(input, res) => {
                self.converting.remove(&input);
                match res {
                    Ok(out) => {
                        let body = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.toast(ToastKind::Clip, "Converted", &body, Some(out));
                        return self.refresh_library();
                    }
                    Err(e) => self.toast(ToastKind::Error, "Conversion failed", &e, None),
                }
            }

            Message::Noop => {}
            Message::CopyBuildInfo => {
                let info = format!(
                    "{} {} (commit {}, built {})\ncapture: {}\nencoder: {}",
                    APP_DISPLAY_NAME,
                    crate::views::about_version(),
                    crate::views::about_hash(),
                    crate::views::about_date(),
                    self.status.backend,
                    self.status.encoder
                );
                self.toast(ToastKind::Info, "Build details copied", "Paste them into a bug report.", None);
                return iced::clipboard::write(info);
            }
            Message::IpcReady(res) => {
                if let Err(e) = &res {
                    tracing::warn!("control socket unavailable: {e}");
                }
                self.ipc_socket = Some(res);
            }
        }
        Task::none()
    }

    fn run(&mut self, action: Action) -> Task<Message> {
        match action {
            Action::SaveClip => self.send(Command::SaveClip),
            Action::ToggleRecording => self.send(Command::ToggleRecording),
            Action::StartRecording => self.send(Command::StartRecording),
            Action::StopRecording => self.send(Command::StopRecording),
            Action::TogglePause => self.send(Command::TogglePause),
            Action::Screenshot => self.send(Command::Screenshot(ScreenshotKind::Monitor)),
            Action::ScreenshotWindow => self.send(Command::Screenshot(ScreenshotKind::Window)),
            Action::ScreenshotRegion => self.send(Command::Screenshot(ScreenshotKind::Region)),
            Action::ToggleMic => self.send(Command::ToggleMic),
            Action::ToggleReplay => {
                let on = !self.config.capture.replay_enabled;
                self.config.capture.replay_enabled = on;
                self.send(Command::SetReplayEnabled(on));
                self.save_config();
            }
            Action::Show => return self.open_window(),
            Action::Quit => {
                self.send(Command::Shutdown);
                ipc::cleanup();
                return iced::exit();
            }
        }
        Task::none()
    }

    /// Remember which game a new capture came from.
    fn tag_game(&self, path: PathBuf) -> Task<Message> {
        match self.status.game.clone() {
            Some(game) => self.library_op(move |db| {
                // The file may not be indexed yet: index first, then tag.
                let config = Config::load(&Config::default_path()).unwrap_or_default();
                library::sync(db, &config).map_err(|e| e.to_string())?;
                library::set_game_if_empty(db, &path, &game).map_err(|e| e.to_string())
            }),
            None => Task::none(),
        }
    }

    fn on_engine(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Status(s) => {
                self.status = s;
                self.publish_tray();
            }
            Event::Levels(levels) => {
                for (m, l) in self.meters.iter_mut().zip(levels) {
                    m.feed(l);
                }
            }
            Event::ClipSaved { path, duration, bytes } => {
                let body = format!("{:.0}s, {}", duration.as_secs_f32(), library::human_bytes(bytes));
                self.toast(ToastKind::Clip, "Clip saved", &body, Some(path.clone()));
                return Task::batch([self.tag_game(path), self.refresh_library()]);
            }
            Event::Preview(p) => self.preview = Some(iced::widget::image::Handle::from_rgba(p.width, p.height, p.rgba)),
            Event::RecordingSaved { path, duration, auto_session, .. } => {
                let title = if auto_session { "Session saved" } else { "Recording saved" };
                let body = format!("{} long", fmt_duration(duration));
                self.toast(ToastKind::Recording, title, &body, Some(path.clone()));
                return Task::batch([self.tag_game(path), self.refresh_library()]);
            }
            Event::ScreenshotSaved { path, copied_to_clipboard } => {
                let body = if copied_to_clipboard { "Copied to clipboard" } else { "Saved" };
                self.toast(ToastKind::Screenshot, "Screenshot", body, Some(path));
                return self.refresh_library();
            }
            Event::GameDetected(game) => {
                if let Some(g) = game {
                    self.toast(ToastKind::Info, "Game detected", &g, None);
                }
            }
            Event::PortalToken(token) => {
                self.config.capture.portal_restore_token = Some(token);
                self.save_config();
            }
            Event::Error(e) => self.toast(ToastKind::Error, "Something went wrong", &e, None),
        }
        Task::none()
    }

    pub fn view(&self, _window: window::Id) -> Element<'_, Message> {
        views::root(self)
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(engine_worker),
            Subscription::run(tray::worker).map(Message::Run),
            Subscription::run(ipc::worker),
            Subscription::run_with(self.config.hotkeys.clone(), crate::hotkeys::worker).map(Message::Run),
            window::close_requests().map(Message::WindowCloseRequested),
            window::close_events().map(Message::WindowClosed),
            window::resize_events().map(|(_, size)| Message::WindowResized(size)),
            window::events().filter_map(|(_, e)| match e {
                window::Event::FileDropped(path) => Some(Message::FileDropped(path)),
                _ => None,
            }),
        ];
        if self.tab == Tab::Editor {
            subs.push(iced::keyboard::listen().filter_map(|e| match e {
                iced::keyboard::Event::KeyPressed { key, modifiers, .. } => Some(Message::EditorKey(key, modifiers)),
                _ => None,
            }));
        }
        // Frames only while something moves: zero idle cost.
        if self.is_animating() {
            subs.push(window::frames().map(Message::Frame));
        }
        Subscription::batch(subs)
    }
}

fn engine_worker() -> impl iced::futures::Stream<Item = Message> {
    use iced::futures::SinkExt;
    iced::stream::channel(256, async |mut output| {
        let config = Config::load(&Config::default_path()).unwrap_or_default();
        let backend = if std::env::var_os("CINDER_SIM").is_some() { cinder_engine::Backend::Simulated } else { cinder_engine::Backend::Portal };
        let (handle, mut events) = cinder_engine::spawn(config, backend);
        let _ = output.send(Message::EngineReady(handle)).await;
        while let Some(event) = events.recv().await {
            if output.send(Message::Engine(event)).await.is_err() {
                break;
            }
        }
    })
}

/// The library as last read from the database.
#[derive(Debug, Clone)]
pub struct LibrarySnapshot {
    pub items: Vec<LibraryItem>,
    pub folders: Vec<String>,
    pub removed: Vec<String>,
}

fn snap_contains(items: &[LibraryItem], p: &std::path::Path) -> bool {
    items.iter().any(|i| i.path == p)
}

/// Limits background thumbnail and probe work to two files at a time.
static WORK_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn library_task(f: impl FnOnce(&mut rusqlite::Connection) -> Result<LibrarySnapshot, String> + Send + 'static) -> Task<Message> {
    Task::perform(
        blocking(move || {
            let mut db = library::open_db(&library::db_path()).map_err(|e| format!("Could not open the library database: {e}"))?;
            f(&mut db)
        }),
        Message::LibraryLoaded,
    )
}

fn window_icon() -> Option<window::Icon> {
    let img = image::load_from_memory_with_format(include_bytes!("../../../assets/icons/hicolor/128x128/apps/cinder.png"), image::ImageFormat::Png).ok()?.to_rgba8();
    window::icon::from_rgba(img.as_raw().clone(), img.width(), img.height()).ok()
}

/// 0..1..0 over about 1.6 s, for gently pulsing live indicators.
pub fn pulse(now: Instant) -> f32 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    let t = now.saturating_duration_since(*START).as_secs_f32();
    0.5 - 0.5 * (t * std::f32::consts::TAU / 1.6).cos()
}

/// Run file work off the UI thread.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| Err(format!("worker stopped: {e}")))
}

pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
