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

/// Collapsible "Advanced" sections.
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

/// The order the Library lists captures in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibrarySort {
    Newest,
    Oldest,
    Largest,
    Longest,
    Name,
}

impl LibrarySort {
    pub const ALL: [LibrarySort; 5] = [LibrarySort::Newest, LibrarySort::Oldest, LibrarySort::Largest, LibrarySort::Longest, LibrarySort::Name];
}

impl fmt::Display for LibrarySort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LibrarySort::Newest => "Newest first",
            LibrarySort::Oldest => "Oldest first",
            LibrarySort::Largest => "Largest first",
            LibrarySort::Longest => "Longest first",
            LibrarySort::Name => "Name",
        })
    }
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

/// One audio meter, with meter ballistics so it reads smoothly instead of
/// jumping with every 30 ms reading. Everything is in bar units (0.0 to 1.0
/// along a -60..0 dB scale, see `views::meter`), which is how loudness is
/// heard, so a quiet voice and a loud game both move it evenly.
#[derive(Debug, Clone, Copy, Default)]
pub struct Meter {
    /// Where the bar is drawn.
    pub level: f32,
    target: f32,
    /// Peak-hold tick.
    pub peak: f32,
    peak_age: f32,
    /// The number shown, in dB; refreshed a few times a second so it can
    /// be read.
    pub readout_db: f32,
    readout_age: f32,
}

impl Meter {
    /// Rise fast (but not instantly) and fall slowly, like a desk meter.
    const ATTACK_S: f32 = 0.045;
    const RELEASE_S: f32 = 0.30;
    const PEAK_HOLD_S: f32 = 1.0;
    const PEAK_FALL_PER_S: f32 = 0.35;

    fn feed(&mut self, l: cinder_engine::Level) {
        use crate::views::meter::bar_fraction;
        // RMS is how loud it sounds; +3 dB so a full-scale tone reads 0 dB.
        self.target = bar_fraction(l.rms * std::f32::consts::SQRT_2);
        let p = bar_fraction(l.peak);
        if p >= self.peak {
            self.peak = p;
            self.peak_age = 0.0;
        }
    }

    fn decay(&mut self, dt: f32) {
        let tau = if self.target > self.level { Self::ATTACK_S } else { Self::RELEASE_S };
        self.level += (self.target - self.level) * (1.0 - (-dt / tau).exp());
        if self.level < 0.002 && self.target <= 0.0 {
            self.level = 0.0;
        }
        self.peak_age += dt;
        if self.peak_age > Self::PEAK_HOLD_S {
            self.peak = (self.peak - dt * Self::PEAK_FALL_PER_S).max(self.level);
        }
        self.readout_age += dt;
        if self.readout_age >= 0.25 {
            self.readout_age = 0.0;
            self.readout_db = crate::views::meter::fraction_to_db(self.level);
        }
    }

    /// No signal and nothing left to animate.
    pub fn idle(&self) -> bool {
        self.level <= 0.001 && self.peak <= 0.001 && self.target <= 0.0
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    WindowOpened(window::Id),
    WindowCloseRequested(window::Id),
    WindowClosed(window::Id),
    Frame(Instant),
    /// The window's scale factor (HiDPI), for sizing video surfaces.
    ScaleFactor(f32),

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
    SetLibrarySort(LibrarySort),
    /// Select every capture in view (Ctrl A).
    MarkAll,
    ClearMarks,
    BulkStar(bool),
    BulkFolder(Option<String>),
    BulkTrash,
    BulkToEditor,
    /// Put back what was last moved to the trash.
    UndoTrash,
    DismissUndo,
    /// Modifier keys, so a click knows about Ctrl and Shift.
    Modifiers(iced::keyboard::Modifiers),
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
    /// A key pressed in the window (and not taken by a text field).
    KeyPressed(iced::keyboard::Key, iced::keyboard::Modifiers),
    /// From the global shortcut backends.
    Hotkey(crate::hotkeys::HotkeyMsg),
    /// Open the desktop's own shortcut settings (portal v2).
    ConfigureShortcuts,
    /// Shortcut edits have paused long enough to register them.
    HotkeysSettled(u64),

    /// Show a context menu for something at a window position.
    OpenMenu(crate::views::menu::MenuTarget, iced::Point),
    CloseMenu,
    /// A context menu item: close the menu, then do this.
    MenuPick(Box<Message>),
    /// Select a Library item and put the cursor in its file name field.
    StartRename(PathBuf),
    CopyPath(PathBuf),
    /// Several messages in order (e.g. select, then open a menu).
    Batch(Vec<Message>),

    /// Ask the desktop which screen to share (the one deliberate prompt).
    ReselectScreen,
    /// Jump to Settings > Games.
    OpenGamesSettings,

    /// Games: pick an executable to add as a game.
    PickGameExecutable,
    GameExecutablePicked(Result<Option<PathBuf>, String>),
    /// Games: choose from running programs.
    OpenAppPicker,
    RunningApps(Vec<cinder_engine::games::RunningApp>),
    AppPickerSearch(String),
    CloseAppPicker,
    /// Add (name, matcher) as a game rule.
    AddGameRule(String, String),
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
    /// Master, game, mic, comms, and (index 4) the raw mic input.
    pub meters: [Meter; 5],

    pub toasts: Vec<Toast>,
    next_toast: u64,

    pub window_width: f32,
    pub window_height: f32,
    pub page_anim: Animation<bool>,
    /// HiDPI scale of the window.
    pub scale: f32,
    /// The live preview frame (GPU-ready; drawn by `crate::video`).
    pub preview: Option<Arc<cinder_engine::media::frame::VideoFrame>>,
    /// What the engine was last told about the preview.
    preview_sent: Option<cinder_engine::PreviewSize>,
    pub hotkeys: crate::hotkeys::HotkeyStatus,
    hotkey_control: crate::hotkeys::HotkeyControl,
    /// The shortcuts the global backends are registered with. Trails
    /// `config.hotkeys` by a moment while the user is typing one, so the
    /// desktop isn't asked to re-register (or re-confirm) on every keystroke.
    hotkeys_live: cinder_core::config::Hotkeys,
    hotkeys_gen: u64,
    /// Told the user once that shortcuts aren't global yet.
    hotkeys_warned: bool,
    last_hotkey: HashMap<Action, Instant>,
    pub menu: Option<crate::views::menu::ContextMenu>,
    pub app_picker: Option<AppPicker>,

    pub library: Vec<LibraryItem>,
    pub folders: Vec<String>,
    pub library_filter: LibraryFilter,
    pub library_folder: Option<String>,
    pub library_layout: LibraryLayout,
    pub library_search: String,
    pub selected: Option<PathBuf>,
    /// Captures selected together (Ctrl or Shift click) for bulk actions.
    pub marked: std::collections::BTreeSet<PathBuf>,
    /// Where a Shift click's range starts.
    mark_anchor: Option<PathBuf>,
    pub library_sort: LibrarySort,
    /// What the last trash action moved, for Undo.
    pub last_trashed: Vec<library::Trashed>,
    pub mods: iced::keyboard::Modifiers,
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
            scale: 1.0,
            preview: None,
            preview_sent: None,
            hotkeys: Default::default(),
            hotkey_control: Default::default(),
            hotkeys_live: Default::default(),
            hotkeys_gen: 0,
            hotkeys_warned: false,
            last_hotkey: HashMap::new(),
            menu: None,
            app_picker: None,
            library: Vec::new(),
            folders: Vec::new(),
            library_filter: LibraryFilter::All,
            library_folder: None,
            library_layout: LibraryLayout::Grid,
            library_search: String::new(),
            selected: None,
            marked: Default::default(),
            mark_anchor: None,
            library_sort: LibrarySort::Newest,
            last_trashed: Vec::new(),
            mods: Default::default(),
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
        app.hotkeys_live = app.config.hotkeys.clone();
        crate::editor::apply_listen(&app.config);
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
            // Matches the desktop file (dev.cinder.Capture.desktop), so docks,
            // taskbars and the portals' dialogs show the Cinder name and icon.
            platform_specific: window::settings::PlatformSpecific { application_id: cinder_core::brand::APP_RDNN.into(), ..Default::default() },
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

    /// The captures the Library shows: filtered by kind, folder and search,
    /// in the chosen order.
    pub fn visible_items(&self) -> Vec<&LibraryItem> {
        let mut items: Vec<&LibraryItem> = self
            .library
            .iter()
            .filter(|i| self.library_filter.matches(i))
            .filter(|i| self.library_folder.as_ref().is_none_or(|f| i.folder.as_ref() == Some(f)))
            .filter(|i| i.matches_search(&self.library_search))
            .collect();
        match self.library_sort {
            LibrarySort::Newest => items.sort_by_key(|i| std::cmp::Reverse(i.modified)),
            LibrarySort::Oldest => items.sort_by_key(|i| i.modified),
            LibrarySort::Largest => items.sort_by_key(|i| std::cmp::Reverse(i.bytes)),
            LibrarySort::Longest => items.sort_by(|a, b| b.duration.unwrap_or(0.0).total_cmp(&a.duration.unwrap_or(0.0))),
            LibrarySort::Name => items.sort_by_key(|i| i.display_title().to_lowercase()),
        }
        items
    }

    /// Bulk actions apply to the marked captures, or the open one.
    fn targets(&self) -> Vec<PathBuf> {
        if self.marked.is_empty() { self.selected.iter().cloned().collect() } else { self.marked.iter().cloned().collect() }
    }

    fn trash(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        let mut moved = Vec::new();
        let mut failed = Vec::new();
        for p in &paths {
            match library::move_to_trash(p) {
                Ok(t) => moved.push(t),
                Err(e) => failed.push(format!("{}: {e}", library::file_name(p))),
            }
        }
        if self.selected.as_ref().is_some_and(|s| paths.contains(s)) {
            self.selected = None;
        }
        self.marked.clear();
        if !moved.is_empty() {
            self.last_trashed = moved;
        }
        if !failed.is_empty() {
            self.toast(ToastKind::Error, "Could not move to trash", &failed.join("\n"), None);
        }
        self.refresh_library()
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
            RecordingState::Idle if s.replay_enabled => (tray::TrayState::Buffering, format!("Replay ready · {}", fmt_duration(buffer_shown(s)))),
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

    pub(crate) fn save_config(&mut self) {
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
                || self.meters.iter().any(|m| !m.idle())
                || (self.tab == Tab::Editor && self.editor.is_playing())
                || self.status.recording == RecordingState::Recording)
    }

    /// Whether the desktop can show its own shortcut settings for Cinder.
    pub fn hotkeys_can_configure(&self) -> bool {
        self.hotkey_control.can_configure() && matches!(self.hotkeys.portal, crate::hotkeys::BackendState::Active(_) | crate::hotkeys::BackendState::Partial(_))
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
                self.sync_preview();
                return Task::batch([self.refresh_library(), window::scale_factor(id).map(Message::ScaleFactor)]);
            }
            Message::ScaleFactor(s) => {
                self.scale = s.clamp(0.5, 4.0);
                self.sync_preview();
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
                    self.menu = None;
                    self.app_picker = None;
                    self.send(Command::SetMetering(false));
                    // No window: no preview frames, decoders or textures.
                    self.sync_preview();
                    crate::editor::release(&mut self.editor);
                }
            }
            Message::Frame(now) => {
                let dt = (now - self.last_frame).as_secs_f32().min(0.1);
                self.last_frame = now;
                self.now = now;
                for m in &mut self.meters {
                    m.decay(dt);
                }
                self.editor.tick(now);
                for t in &mut self.toasts {
                    if t.visible.value() && now.duration_since(t.born) > Toast::LIFETIME {
                        t.visible.go_mut(false, now);
                    }
                }
                self.toasts.retain(|t| t.visible.value() || t.visible.is_animating(now));
            }

            Message::SelectTab(tab) => {
                self.now = Instant::now();
                self.menu = None;
                if tab != self.tab {
                    self.page_anim = Animation::new(false).duration(self.skin.ms(240)).easing(Easing::EaseOutCubic).go(true, self.now);
                    if self.tab == Tab::Library {
                        self.marked.clear();
                    }
                    if self.tab == Tab::Editor {
                        // Leaving the Editor stops playback and frees its
                        // decoders and frames; they come back on return.
                        crate::editor::release(&mut self.editor);
                    }
                }
                self.tab = tab;
                self.tab_anim = self.tab_anim.clone().duration(self.skin.ms(200)).go(tab.index() as f32, self.now);
                self.sync_preview();
                if tab == Tab::Library {
                    return self.refresh_library();
                }
                if tab == Tab::Editor {
                    return crate::editor::load_assets(&mut self.editor);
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
                self.preview_sent = None;
                self.sync_preview();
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
                if self.config.hotkeys != self.hotkeys_live {
                    self.hotkeys_gen += 1;
                    let generation = self.hotkeys_gen;
                    return Task::perform(tokio::time::sleep(Duration::from_millis(900)), move |_| Message::HotkeysSettled(generation));
                }
            }
            Message::HotkeysSettled(generation) => {
                if generation == self.hotkeys_gen {
                    self.hotkeys_live = self.config.hotkeys.clone();
                }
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
                self.menu = None;
                self.sync_preview();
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
                    let lib = &self.library;
                    self.marked.retain(|p| lib.iter().any(|i| &i.path == p));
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
            Message::SelectItem(Some(p)) if self.mods.control() || self.mods.shift() => {
                // Ctrl click toggles one; Shift click takes the run from the
                // last one clicked. The open item joins the selection.
                if self.marked.is_empty()
                    && let Some(open) = self.selected.clone() {
                        self.marked.insert(open);
                    }
                let anchor = self.mark_anchor.clone().or_else(|| self.selected.clone());
                if self.mods.shift()
                    && let Some(a) = anchor {
                        let order: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).collect();
                        if let (Some(x), Some(y)) = (order.iter().position(|q| *q == a), order.iter().position(|q| *q == p)) {
                            self.marked.extend(order[x.min(y)..=x.max(y)].iter().cloned());
                        } else {
                            self.marked.insert(p.clone());
                        }
                    } else if !self.marked.remove(&p) {
                        self.marked.insert(p.clone());
                        self.mark_anchor = Some(p);
                    }
                // Details of one capture make no sense for several.
                if self.marked.len() > 1 {
                    self.selected = None;
                }
            }
            Message::SelectItem(p) => {
                self.marked.clear();
                self.mark_anchor = p.clone();
                let same = p.is_some() && p == self.selected;
                self.select(if same { None } else { p });
            }
            Message::SetLibrarySort(s) => self.library_sort = s,
            Message::MarkAll => {
                let all: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).collect();
                self.marked = all.into_iter().collect();
                self.selected = None;
            }
            Message::ClearMarks => self.marked.clear(),
            Message::Modifiers(m) => self.mods = m,
            Message::BulkStar(starred) => {
                let paths = self.targets();
                for item in self.library.iter_mut().filter(|i| paths.contains(&i.path)) {
                    item.starred = starred;
                }
                return self.library_op(move |db| paths.iter().try_for_each(|p| library::set_starred(db, p, starred)).map_err(|e| e.to_string()));
            }
            Message::BulkFolder(folder) => {
                let paths = self.targets();
                return self.library_op(move |db| paths.iter().try_for_each(|p| library::set_folder(db, p, folder.as_deref())).map_err(|e| e.to_string()));
            }
            Message::BulkTrash => {
                let paths = self.targets();
                return self.trash(paths);
            }
            Message::BulkToEditor => {
                let videos: Vec<PathBuf> = self.library.iter().filter(|i| i.is_video() && (self.marked.contains(&i.path) || (self.marked.is_empty() && self.selected.as_ref() == Some(&i.path)))).map(|i| i.path.clone()).collect();
                // In the Library's order, so clips land on the timeline as listed.
                let order: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).filter(|p| videos.contains(p)).collect();
                self.marked.clear();
                return Task::batch([crate::editor::update(self, crate::editor::EdMsg::Picked(Ok(order))), self.update(Message::SelectTab(Tab::Editor))]);
            }
            Message::UndoTrash => {
                let items = std::mem::take(&mut self.last_trashed);
                if items.is_empty() {
                    return Task::none();
                }
                let failed: Vec<String> = items.iter().filter_map(|t| library::restore_from_trash(t).err().map(|e| format!("{}: {e}", library::file_name(&t.original)))).collect();
                let back = items.len() - failed.len();
                if back > 0 {
                    self.toast(ToastKind::Info, "Restored from trash", &format!("{back} item{} put back", if back == 1 { "" } else { "s" }), None);
                }
                if !failed.is_empty() {
                    self.toast(ToastKind::Error, "Could not restore", &failed.join("\n"), None);
                }
                return self.refresh_library();
            }
            Message::DismissUndo => self.last_trashed.clear(),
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
                // From a menu on one of several selected: all of them.
                let paths = if self.marked.len() > 1 && self.marked.contains(&path) { self.marked.iter().cloned().collect() } else { vec![path] };
                return self.trash(paths);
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
            Message::KeyPressed(key, mods) => {
                use crate::editor::EdMsg;
                use iced::keyboard::{key::Named, Key};
                if matches!(key.as_ref(), Key::Named(Named::Escape)) && (self.menu.is_some() || self.app_picker.is_some()) {
                    self.menu = None;
                    self.app_picker = None;
                    return Task::none();
                }
                // Shortcuts work in the window too, even when the desktop
                // offers no global ones.
                if let Some(action) = crate::hotkeys::match_in_window(&self.config.hotkeys, &key, mods) {
                    return self.fire_hotkey(action);
                }
                // Anywhere: Ctrl 1-5 for the pages.
                if mods.control()
                    && !mods.shift()
                    && let Key::Character(c) = key.as_ref()
                    && let Some(tab) = c.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| Tab::MAIN.get(i)) {
                        return self.update(Message::SelectTab(*tab));
                    }
                if self.tab == Tab::Library {
                    let msg = match (key.as_ref(), mods.control()) {
                        (Key::Character("a"), true) => Message::MarkAll,
                        (Key::Character("f"), true) => return iced::widget::operation::focus(crate::views::SEARCH_INPUT),
                        (Key::Character("z"), true) => Message::UndoTrash,
                        (Key::Named(Named::Escape), _) if !self.marked.is_empty() => Message::ClearMarks,
                        (Key::Named(Named::Escape), _) => Message::SelectItem(None),
                        (Key::Named(Named::Delete), _) => Message::BulkTrash,
                        (Key::Named(Named::F5), _) => Message::RefreshLibrary,
                        (Key::Named(Named::Enter), _) => match self.selected.clone() {
                            Some(p) => Message::OpenPath(p),
                            None => return Task::none(),
                        },
                        _ => return Task::none(),
                    };
                    return self.update(msg);
                }
                if self.tab != Tab::Editor {
                    return Task::none();
                }
                let msg = match (key.as_ref(), mods.control(), mods.shift()) {
                    (Key::Named(Named::Space), _, _) => EdMsg::TogglePlay,
                    (Key::Character("s"), false, _) => EdMsg::Split,
                    (Key::Character("q"), false, false) => EdMsg::TrimStartToPlayhead,
                    (Key::Character("w"), false, false) => EdMsg::TrimEndToPlayhead,
                    (Key::Character("+" | "="), false, _) => EdMsg::Zoom(self.editor.zoom * 1.25),
                    (Key::Character("-"), false, _) => EdMsg::Zoom(self.editor.zoom / 1.25),
                    (Key::Named(Named::Delete | Named::Backspace), _, _) => EdMsg::Delete,
                    (Key::Character("z"), true, false) => EdMsg::Undo,
                    (Key::Character("z"), true, true) | (Key::Character("y"), true, _) => EdMsg::Redo,
                    (Key::Character("d"), true, _) => EdMsg::Duplicate,
                    (Key::Character("a"), true, _) => EdMsg::SelectAll,
                    (Key::Named(Named::Escape), _, _) => EdMsg::Select(None),
                    (Key::Character("m"), false, false) => EdMsg::ToggleListen,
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

            Message::Hotkey(m) => match m {
                crate::hotkeys::HotkeyMsg::Ready(c) => self.hotkey_control = c,
                crate::hotkeys::HotkeyMsg::Status(s) => {
                    use crate::hotkeys::BackendState;
                    // Once everything has settled and nothing catches keys
                    // system-wide, say so (once) and point to the fix.
                    let settled = !matches!(s.portal, BackendState::Starting(_)) && !matches!(s.evdev, BackendState::Starting(_)) && !matches!(s.x11, BackendState::Starting(_));
                    if settled && !s.working() && self.config.hotkeys.backend != cinder_core::config::HotkeyBackend::Off && !self.hotkeys_warned {
                        self.hotkeys_warned = true;
                        let body = if matches!(s.evdev, BackendState::NeedsPermission(_)) {
                            "They work while Cinder's window is focused. To use them in games, allow Cinder to read the keyboard: see Settings > Hotkeys."
                        } else {
                            "They work while Cinder's window is focused. Settings > Hotkeys shows how to make them global."
                        };
                        self.toast(ToastKind::Info, "Shortcuts aren't global yet", body, None);
                    }
                    self.hotkeys = s;
                }
                crate::hotkeys::HotkeyMsg::Fired(action) => return self.fire_hotkey(action),
            },
            Message::ConfigureShortcuts => self.hotkey_control.configure(),

            Message::OpenMenu(target, at) => {
                self.menu = Some(crate::views::menu::ContextMenu { target, at });
            }
            Message::CloseMenu => self.menu = None,
            Message::Batch(msgs) => {
                let tasks: Vec<Task<Message>> = msgs.into_iter().map(|m| self.update(m)).collect();
                return Task::batch(tasks);
            }
            Message::MenuPick(msg) => {
                self.menu = None;
                return self.update(*msg);
            }
            Message::StartRename(path) => {
                self.select(Some(path));
                if self.tab != Tab::Library {
                    let _ = self.update(Message::SelectTab(Tab::Library));
                }
                return iced::widget::operation::focus(crate::views::RENAME_INPUT);
            }
            Message::CopyPath(path) => {
                self.toast(ToastKind::Info, "Path copied", &library::file_name(&path), None);
                return iced::clipboard::write(path.to_string_lossy().into_owned());
            }
            Message::ReselectScreen => self.send(Command::ReselectSource),
            Message::OpenGamesSettings => {
                self.settings_page = SettingsPage::Games;
                return self.update(Message::SelectTab(Tab::Settings));
            }

            Message::PickGameExecutable => {
                return Task::perform(pick_executable(), Message::GameExecutablePicked);
            }
            Message::GameExecutablePicked(Ok(Some(path))) => {
                let (name, matcher) = cinder_engine::games::matcher_for_executable(&path);
                return self.update(Message::AddGameRule(name, matcher));
            }
            Message::GameExecutablePicked(Ok(None)) => {}
            Message::GameExecutablePicked(Err(e)) => self.toast(ToastKind::Error, "Could not open the file picker", &e, None),
            Message::OpenAppPicker => {
                self.app_picker = Some(AppPicker { apps: None, search: String::new() });
                return Task::perform(blocking(|| Ok(cinder_engine::games::running_apps())), |r| Message::RunningApps(r.unwrap_or_default()));
            }
            Message::RunningApps(apps) => {
                if let Some(p) = &mut self.app_picker {
                    p.apps = Some(apps);
                }
            }
            Message::AppPickerSearch(q) => {
                if let Some(p) = &mut self.app_picker {
                    p.search = q;
                }
            }
            Message::CloseAppPicker => self.app_picker = None,
            Message::AddGameRule(name, matcher) => {
                self.app_picker = None;
                let m = matcher.trim().to_ascii_lowercase();
                if m.is_empty() {
                    return Task::none();
                }
                if self.config.games.rules.iter().any(|r| r.matcher.eq_ignore_ascii_case(&m)) {
                    self.toast(ToastKind::Info, "Already in your games", &name, None);
                    return Task::none();
                }
                let rule = cinder_core::config::GameRule { name: name.clone(), matcher: m, action: self.config.games.default_action };
                self.toast(ToastKind::Info, "Game added", &name, None);
                return self.update(edit(move |c| c.games.rules.push(rule.clone())));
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

    /// A shortcut fired. Two backends (or a backend and the window) can see
    /// the same keypress, so repeats within a moment are dropped.
    fn fire_hotkey(&mut self, action: Action) -> Task<Message> {
        let now = Instant::now();
        if self.last_hotkey.get(&action).is_some_and(|t| now.duration_since(*t) < Duration::from_millis(350)) {
            return Task::none();
        }
        self.last_hotkey.insert(action, now);
        // Exactly what the in-app buttons do.
        self.run(action)
    }

    /// Tell the engine whether (and how big) to send preview frames: only
    /// while the Home preview is actually on screen.
    fn sync_preview(&mut self) {
        let want = (self.window.is_some() && self.tab == Tab::Home).then(|| {
            // The preview is about two thirds of the window wide on large
            // windows and full width when stacked; size it in real pixels.
            let share = if self.window_width < 1240.0 { 1.0 } else { 0.68 };
            let w = (self.window_width * share * self.scale).ceil() as u32;
            let h = (520.0 * self.scale).ceil() as u32;
            cinder_engine::PreviewSize { max_width: w.clamp(320, 2560), max_height: h.clamp(180, 1440), fps: 30 }
        });
        if want != self.preview_sent {
            self.preview_sent = want;
            self.send(Command::SetPreview(want));
            if want.is_none() {
                self.preview = None;
            }
        }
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
                for (m, l) in self.meters.iter_mut().zip(levels.tracks.into_iter().chain([levels.mic_input])) {
                    m.feed(l);
                }
            }
            Event::ClipSaved { path, duration, bytes } => {
                let body = format!("{:.0}s, {}", duration.as_secs_f32(), library::human_bytes(bytes));
                self.toast(ToastKind::Clip, "Clip saved", &body, Some(path.clone()));
                return Task::batch([self.tag_game(path), self.refresh_library()]);
            }
            Event::Preview(frame) => {
                if self.preview_sent.is_some() {
                    self.preview = Some(frame);
                }
            }
            Event::Deferred(msg) => self.toast(ToastKind::Info, "Saved for later", &msg, None),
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
                self.config.capture.portal_restore_token = token;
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
            Subscription::run_with(self.hotkeys_live.clone(), crate::hotkeys::worker).map(Message::Hotkey),
            window::close_requests().map(Message::WindowCloseRequested),
            window::close_events().map(Message::WindowClosed),
            window::resize_events().map(|(_, size)| Message::WindowResized(size)),
            window::events().filter_map(|(_, e)| match e {
                window::Event::FileDropped(path) => Some(Message::FileDropped(path)),
                window::Event::Rescaled(s) => Some(Message::ScaleFactor(s)),
                _ => None,
            }),
            iced::keyboard::listen().filter_map(|e| match e {
                iced::keyboard::Event::KeyPressed { key, modifiers, repeat: false, .. } => Some(Message::KeyPressed(key, modifiers)),
                iced::keyboard::Event::ModifiersChanged(m) => Some(Message::Modifiers(m)),
                _ => None,
            }),
        ];
        // The Editor's decoder thread exists only while the Editor is on
        // screen; leaving the tab ends it and frees its memory.
        if self.tab == Tab::Editor && self.window.is_some() {
            subs.push(crate::editor::previewer_subscription(self));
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

/// The "choose a running program" list on Settings > Games.
#[derive(Debug, Clone, Default)]
pub struct AppPicker {
    /// None while the list is loading.
    pub apps: Option<Vec<cinder_engine::games::RunningApp>>,
    pub search: String,
}

/// Ask the desktop's file chooser for a game's executable.
async fn pick_executable() -> Result<Option<PathBuf>, String> {
    cinder_engine::dbus::spawn(async {
        use ashpd::desktop::file_chooser::SelectedFiles;
        cinder_engine::dbus::ensure_registered().await;
        let request = SelectedFiles::open_file().title("Choose the game's program").modal(true).multiple(false).send().await.map_err(|e| e.to_string())?;
        match request.response() {
            Ok(files) => Ok(files.uris().first().and_then(|u| crate::editor::file_uri_to_path(u.as_str()))),
            Err(ashpd::Error::Response(_)) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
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

/// The buffer length to show. Once the buffer is full it slides by whole
/// keyframe intervals, so its exact length wobbles just under the limit;
/// showing the limit then (it is what a saved clip holds, to within a
/// second) keeps the display steady instead of ticking back and forth.
pub fn buffer_shown(s: &EngineStatus) -> Duration {
    if s.buffer_full { s.buffer_target } else { s.buffered.min(s.buffer_target) }
}

pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[cfg(test)]
mod meter_tests {
    use super::Meter;
    use cinder_engine::Level;

    fn run(m: &mut Meter, secs: f32, mut level_at: impl FnMut(f32) -> f32, mut seen: impl FnMut(&Meter)) {
        let dt = 1.0 / 60.0;
        let mut t = 0.0;
        while t < secs {
            // Levels arrive about every 30 ms; the display ticks at 60 fps.
            if (t / 0.03).fract() < dt / 0.03 {
                let v = level_at(t);
                m.feed(Level { peak: v, rms: v / std::f32::consts::SQRT_2 });
            }
            m.decay(dt);
            seen(m);
            t += dt;
        }
    }

    #[test]
    fn choppy_speech_moves_the_bar_smoothly() {
        let mut m = Meter::default();
        // Loud, silent, loud... every 60 ms: the raw level swings the bar
        // nearly end to end.
        let swing = |t: f32| if ((t / 0.06) as u32).is_multiple_of(2) { 0.5 } else { 0.0 };
        run(&mut m, 1.0, swing, |_| {});
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        run(&mut m, 1.0, swing, |m| {
            lo = lo.min(m.level);
            hi = hi.max(m.level);
        });
        let raw = crate::views::meter::bar_fraction(0.5);
        assert!(hi - lo < raw * 0.35, "bar jumps {lo}..{hi} for a raw swing of 0..{raw}");
    }

    #[test]
    fn a_steady_tone_settles_and_silence_falls_back() {
        let mut m = Meter::default();
        run(&mut m, 0.4, |_| 0.5, |_| {});
        let want = crate::views::meter::bar_fraction(0.5);
        assert!((m.level - want).abs() < 0.01, "{} vs {want}", m.level);
        assert!((m.peak - want).abs() < 0.01);
        // The peak tick holds a second, then glides down.
        run(&mut m, 4.0, |_| 0.0, |_| {});
        assert!(m.idle(), "level {} peak {}", m.level, m.peak);
    }

    #[test]
    fn the_number_changes_a_few_times_a_second_at_most() {
        let mut m = Meter::default();
        let mut last = m.readout_db;
        let mut changes = 0;
        run(&mut m, 2.0, |t| 0.1 + 0.4 * (t * 9.0).sin().abs(), |m| {
            if m.readout_db != last {
                changes += 1;
                last = m.readout_db;
            }
        });
        assert!(changes <= 9, "readout changed {changes} times in 2 s");
    }
}
