//! Application state, messages, update and subscriptions.

use crate::transitions::Layer;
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
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Home,
    /// The three kinds of capture, each a page of its own.
    Clips,
    Sessions,
    Screenshots,
    /// A folder or Favourites, opened from the sidebar's Folders.
    Library,
    Editor,
    Audio,
    Settings,
    About,
}

impl Tab {
    pub const ALL: [Tab; 9] = [Tab::Home, Tab::Clips, Tab::Sessions, Tab::Screenshots, Tab::Library, Tab::Editor, Tab::Audio, Tab::Settings, Tab::About];
    /// The main navigation; the folders follow it, Settings and About sit at
    /// the foot of the sidebar.
    pub const MAIN: [Tab; 6] = [Tab::Home, Tab::Clips, Tab::Sessions, Tab::Screenshots, Tab::Editor, Tab::Audio];

    /// A page that lists captures.
    pub fn is_library(self) -> bool {
        matches!(self, Tab::Clips | Tab::Sessions | Tab::Screenshots | Tab::Library)
    }

    /// The page for a kind of capture.
    pub fn for_kind(kind: MediaKind) -> Tab {
        match kind {
            MediaKind::Session => Tab::Sessions,
            MediaKind::Screenshot => Tab::Screenshots,
            _ => Tab::Clips,
        }
    }

    /// Which captures a kind page shows.
    pub fn filter(self) -> Option<LibraryFilter> {
        match self {
            Tab::Clips => Some(LibraryFilter::Clips),
            Tab::Sessions => Some(LibraryFilter::Sessions),
            Tab::Screenshots => Some(LibraryFilter::Screenshots),
            _ => None,
        }
    }
    /// At the foot of the sidebar.
    pub const FOOT: [Tab; 2] = [Tab::Settings, Tab::About];

    /// Each page's own colour, for its icon.
    pub fn hue(self) -> iced::Color {
        use crate::views::hue;
        match self {
            Tab::Home => hue::ORANGE,
            Tab::Clips => hue::BLUE,
            Tab::Sessions => hue::RED,
            Tab::Screenshots => hue::YELLOW,
            Tab::Library => hue::BLUE,
            Tab::Editor => hue::PINK,
            Tab::Audio => hue::GREEN,
            Tab::Settings => hue::TEAL,
            Tab::About => hue::PURPLE,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tab::Home => "Home",
            Tab::Clips => "All Clips",
            Tab::Sessions => "Sessions",
            Tab::Screenshots => "Screenshots",
            Tab::Library => "Folders",
            Tab::Editor => "Editor",
            Tab::Audio => "Audio",
            Tab::Settings => "Settings",
            Tab::About => "About",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Tab::Home => Icon::House,
            Tab::Clips => Icon::Film,
            Tab::Sessions => Icon::Video,
            Tab::Screenshots => Icon::Image,
            Tab::Library => Icon::Folder,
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
    Overlay,
    Appearance,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 7] = [
        SettingsPage::General,
        SettingsPage::Capture,
        SettingsPage::Hotkeys,
        SettingsPage::Storage,
        SettingsPage::Games,
        SettingsPage::Overlay,
        SettingsPage::Appearance,
    ];

    pub fn icon(self) -> Icon {
        match self {
            SettingsPage::General => Icon::SlidersHorizontal,
            SettingsPage::Capture => Icon::Video,
            SettingsPage::Hotkeys => Icon::Keyboard,
            SettingsPage::Storage => Icon::HardDrive,
            SettingsPage::Games => Icon::Gamepad2,
            SettingsPage::Overlay => Icon::Mouse,
            SettingsPage::Appearance => Icon::Palette,
        }
    }

    pub fn hue(self) -> iced::Color {
        use crate::views::hue;
        match self {
            SettingsPage::General => hue::TEAL,
            SettingsPage::Capture => hue::RED,
            SettingsPage::Hotkeys => hue::YELLOW,
            SettingsPage::Storage => hue::BLUE,
            SettingsPage::Games => hue::GREEN,
            SettingsPage::Overlay => hue::ORANGE,
            SettingsPage::Appearance => hue::PINK,
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            SettingsPage::General => "Startup, tray and notifications",
            SettingsPage::Capture => "Quality, replay buffer and formats",
            SettingsPage::Hotkeys => "Global shortcuts",
            SettingsPage::Storage => "Folders, names and cleanup",
            SettingsPage::Games => "Detection and per-game rules",
            SettingsPage::Overlay => "Show your keys and clicks in clips",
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
            SettingsPage::Overlay => "Overlay",
            SettingsPage::Appearance => "Appearance",
        }
    }
}

/// What folds open and shut: mostly each page's "Advanced" section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Drawer {
    General,
    Capture,
    Hotkeys,
    Storage,
    Games,
    Appearance,
    Audio,
    /// In the Editor: the Save popup's Advanced and its new folder, the
    /// motion blur settings, and the clips to add.
    Save,
    SaveFolder,
    Blur,
    AddClip,
    /// The sliders of the Custom quality preset.
    Quality,
    /// A setup step's Advanced; each step begins with it closed.
    Setup,
    /// What can be done with the picked captures.
    Picked,
    /// What it means that a shortcut is off, by its place in `KEYS`.
    KeyOff(u8),
}

/// What is being changed on several captures at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkKind {
    Tags,
    Game,
}

/// The popup for it. Nothing changes before Save.
#[derive(Debug, Clone)]
pub struct BulkEdit {
    pub kind: BulkKind,
    pub paths: Vec<PathBuf>,
    pub input: String,
    /// Tags to put on all of them, and to take off.
    pub add: Vec<String>,
    pub drop: Vec<String>,
}

impl BulkEdit {
    /// How many of them will have this tag.
    pub fn having(&self, tag: &str, library: &[LibraryItem]) -> usize {
        let is = |t: &String| t.eq_ignore_ascii_case(tag);
        match (self.add.iter().any(is), self.drop.iter().any(is)) {
            (true, _) => self.paths.len(),
            (_, true) => 0,
            _ => library.iter().filter(|i| i.tags.iter().any(is) && self.paths.contains(&i.path)).count(),
        }
    }

    fn put(&mut self, tag: &str, on: bool) {
        self.add.retain(|t| !t.eq_ignore_ascii_case(tag));
        self.drop.retain(|t| !t.eq_ignore_ascii_case(tag));
        if on { self.add.push(tag.into()) } else { self.drop.push(tag.into()) }
    }

    fn add_typed(&mut self) {
        for t in library::split_tags(&std::mem::take(&mut self.input)) {
            self.put(&t, true);
        }
    }
}

/// The shortcuts that can be switched off, as Settings lists them.
const KEYS: [Action; 6] = [Action::SaveClip, Action::ToggleRecording, Action::TogglePause, Action::Screenshot, Action::ScreenshotRegion, Action::ToggleMic];

impl Drawer {
    pub fn key_off(a: Action) -> Option<Self> {
        KEYS.iter().position(|k| *k == a).map(|i| Self::KeyOff(i as u8))
    }
}

/// The Custom preset's sliders while they are dragged. Changing the quality
/// starts the replay buffer over, so it is done once, on letting go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityDraft {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
}

impl QualityDraft {
    pub fn of(p: &cinder_core::preset::EncoderProfile) -> Self {
        Self { width: p.width, height: p.height, fps: p.fps, kbps: p.bitrate_kbps }
    }

    /// Whether these are the numbers of one of the presets.
    pub fn is_preset(self) -> bool {
        use cinder_core::preset::Preset;
        Preset::ALL.iter().any(|p| *p != Preset::Custom && Self::of(&p.profile()) == self)
    }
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

impl LibraryFilter {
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
    /// Offers to put back what was just moved to the trash.
    pub undo: bool,
    /// The file being saved, until it is: then it says so in its place.
    pub busy: Option<PathBuf>,
    /// When that happened, for its buttons to unfold.
    pub settled: Option<Instant>,
    pub born: Instant,
    pub visible: Animation<bool>,
}

impl Toast {
    const LIFETIME: Duration = Duration::from_millis(3500);
    /// Errors stay long enough to read what to do about them.
    pub fn lifetime(&self) -> Duration {
        if self.busy.is_some() {
            return Duration::from_secs(120);
        }
        if self.undo {
            return Duration::from_secs(8);
        }
        if self.kind == ToastKind::Error { Self::LIFETIME + Duration::from_millis(45) * (self.body.chars().count().min(200) as u32) } else { Self::LIFETIME }
    }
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
    /// Rise almost at once and fall slowly, like a desk meter.
    const ATTACK_S: f32 = 0.018;
    const RELEASE_S: f32 = 0.30;
    const PEAK_HOLD_S: f32 = 1.0;
    const PEAK_FALL_PER_S: f32 = 0.35;

    fn feed(&mut self, l: cinder_engine::Level) {
        use crate::views::meter::bar_fraction;
        // RMS is how loud it sounds; +3 dB so a full-scale tone reads 0 dB.
        // The peak lifts it too, so a word or a click shows the moment it
        // starts rather than once the average catches up.
        self.target = bar_fraction((l.rms * std::f32::consts::SQRT_2).max(l.peak * 0.7));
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
    /// Time for the recording dot's next shade.
    Pulse(Instant),
    /// The window's scale factor (HiDPI), for sizing video surfaces.
    ScaleFactor(f32),

    SelectTab(Tab),
    SelectSettings(SettingsPage),
    SettingsSearch(String),
    /// Enter in the search box: the first thing found.
    SettingsFirst,
    /// To the setting with this place in `find::INDEX`.
    SettingsGo(usize),
    ToggleDrawer(Drawer),
    SetDrawer(Drawer, bool),
    /// The Custom quality preset was picked.
    OwnQuality,
    QualityDraft(QualityDraft),
    /// Take the sliders as they are (if they still wait since this change).
    QualityDone(Option<u64>),
    /// Never take this for a game: its name, and what to know it by.
    ExcludeGame(String, String),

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
    /// Pick it, or no longer (a click on its tick, or anywhere on it while
    /// picking).
    Mark(PathBuf),
    /// "Select": clicks pick captures until it is done.
    Picking(bool),
    /// Tags or the game of several captures at once.
    BulkOpen(BulkKind, Vec<PathBuf>),
    BulkInput(String),
    /// This tag on all of them, or on none.
    BulkTag(String),
    BulkAdd,
    BulkSave,
    BulkClose,
    BulkCopy,
    BulkCopied(usize, bool),
    BulkStar(bool),
    BulkFolder(Option<String>),
    BulkTrash,
    /// The close question: quit (true) or keep running in the tray.
    CloseChoice(window::Id, bool),
    CloseRemember(bool),
    /// The delete question was answered yes.
    TrashConfirmed(Vec<PathBuf>),
    DeleteFolderConfirmed(String),
    AskClearEdit,
    ClearEdit,
    BulkToEditor,
    /// Put back what was last moved to the trash.
    UndoTrash,
    /// Files moved to the trash, and what went wrong with the others.
    Trashed(Vec<PathBuf>, Result<(Vec<library::Trashed>, Vec<String>), String>),
    /// How many came back from it, and what went wrong with the others.
    /// And whether one was the clip the Editor saved over.
    /// (with where the edit went, if it was kept).
    Restored(Result<(usize, Vec<String>), String>, bool, Option<PathBuf>),
    /// Modifier keys, so a click knows about Ctrl and Shift.
    Modifiers(iced::keyboard::Modifiers),
    /// Open the shortcut popup for one shortcut.
    KeyCaptureOpen(KeyTarget),
    /// Keep the combination pressed in the popup.
    KeyCaptureSave,
    /// Leave the shortcut unset.
    KeyCaptureClear,
    KeyCaptureCancel,
    /// Rename an app track: start (with its app), type, keep, or give up.
    FolderRenameStart(String),
    FolderRenameInput(String),
    FolderRenameDone,
    TrackRenameStart(String),
    TrackRenameInput(String),
    TrackRenameDone,
    TrackRenameCancel,
    RenameDraft(String),
    CommitRename,
    /// The file was renamed from this, to that.
    Renamed(PathBuf, Result<PathBuf, String>),
    MoveToFolder(PathBuf, Option<String>),
    /// A capture was pressed: it may become a drag.
    LibDragDown(PathBuf),
    /// The cursor moved while a capture may be dragged.
    LibCursor(iced::Point),
    /// The mouse button came up (drop, or a plain click).
    LibRelease,
    /// The drag is over a drop target (a folder, or `None` = no folder).
    LibOver(Option<DropTarget>),
    NewFolderDraft(Option<String>),
    /// Open the folder popup on an existing folder.
    EditFolder(String),
    FolderColor(usize),
    FolderEmoji(String),
    CreateFolder,
    DeleteFolder(String),
    TrashItem(PathBuf),
    ThumbReady(PathBuf, Option<iced::widget::image::Handle>),
    /// The pointer is over a clip's card: load its stills for scrubbing.
    /// The pictures of captures: sharp stills, and playing under the pointer.
    Pic(crate::pictures::PicMsg),
    /// Home's large still of the newest clip.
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
    /// Open a dropdown's list, and pick from it.
    OpenChoices(crate::views::dropdown::Choices),
    ChoicePick(Box<Message>),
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
    /// Settings › Hotkeys.
    OpenHotkeySettings,
    OpenOverlaySettings,

    /// Games: pick an executable to add as a game.
    PickGameExecutable,
    GameExecutablePicked(Result<Option<PathBuf>, String>),
    /// Choose an app, for a game rule or the blocklist.
    OpenAppPicker(PickerTarget),
    /// An app was chosen for a list: (what for, name, matcher).
    PickedApp(PickerTarget, String, String),
    /// Take an app off a list (the chip's ×).
    Unlist(PickerTarget, String),
    /// The overlay layout: select a widget, move or resize one (not saved
    /// until the drag ends), add or remove one.
    OverlaySelect(Option<usize>),
    OverlayWidget(usize, cinder_core::overlay::Widget),
    OverlaySaved,
    OverlayAdd(cinder_core::overlay::WidgetKind),
    OverlayRemove(usize),
    /// Leave a game's sound out of the Game track, or bring it back.
    MuteGame(String, bool),
    /// Show running or installed apps in the picker.
    PickerSource(PickerSource),
    RunningApps(Vec<cinder_engine::games::RunningApp>),
    InstalledApps(Vec<cinder_engine::games::RunningApp>),
    /// Add (name, matcher) to the "Never record these apps" list.
    BlockApp(String, String),
    /// The typed fallback for the blocklist: `None` hides it.
    /// List the audio inputs for the microphone picker.
    RefreshInputs,
    InputsListed(Result<Vec<cinder_engine::audio::pipewire_capture::InputDevice>, String>),
    AppPickerSearch(String),
    CloseAppPicker,
    /// Add (name, matcher) as a game rule.
    AddGameRule(String, String),
    /// Jump to the Library with this item selected.
    OpenInLibrary(PathBuf),
    /// Copy a clip into another format: beside it, or to a chosen file.
    Convert(PathBuf, ConvertTarget, Option<PathBuf>),
    ConvertProgress(PathBuf, f32),
    ConvertCancel(PathBuf),
    /// The clip, whether the result is in the Library, and the result.
    Converted(PathBuf, bool, Result<PathBuf, String>),

    /// New in and out points, in seconds.

    IpcReady(Result<PathBuf, String>),
    /// Put the About page's build details on the clipboard.
    CopyBuildInfo,
    /// First-run setup: show this step.
    WizardStep(usize),
    /// The clip popup.
    View(crate::viewer::ViewMsg),
    /// Public links.
    Link(crate::links::LinkMsg),
    /// Play was pressed on a save notification.
    PlayFromNotification(PathBuf),
    /// Put the settings one setup step covers back to their defaults.
    WizardResetStep(usize),
    /// First-run setup finished or skipped.
    WizardClose,
    /// Settings > General: go through the setup again (asks first, since
    /// it puts every setting back to its default).
    RunSetup,
    /// Reset every setting to its default and start the setup.
    ResetAndRunSetup,
    /// Close the confirmation dialog without doing anything.
    CancelConfirm,
    /// Look for a newer release; `true` when asked for (not the daily check).
    CheckUpdates(bool),
    UpdateChecked(bool, Result<Option<cinder_core::update::Release>, String>),
    /// Don't announce this release again.
    SkipUpdate,
    OpenUrl(String),
    /// Choose a sound file for saved clips.
    PickSaveSound,
    SaveSoundPicked(Result<Option<PathBuf>, String>),
    SaveSoundImported(Result<PathBuf, String>),
    /// Play the save sound as it is set up now.
    TestSaveSound,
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
    pub settings_search: String,
    /// The setting just found, lit up for a moment (see `Skin::spot`).
    spot_since: Option<Instant>,
    pub quality_draft: Option<QualityDraft>,
    quality_gen: u64,
    pub drawers: std::collections::BTreeMap<Drawer, Animation<bool>>,
    pub now: Instant,
    last_frame: Instant,
    /// Seconds between screen refreshes, averaged over frame ticks.
    refresh_dt: f64,

    pub engine: Option<EngineHandle>,
    pub status: EngineStatus,
    /// One per audio track, in the order of `status.audio_tracks`.
    pub meters: Vec<Meter>,
    /// The microphone as it comes in, before the gate and mute.
    pub mic_meter: Meter,
    /// Apps playing sound right now, and where each is recorded.
    pub playing: Vec<cinder_engine::PlayingApp>,

    pub toasts: Vec<Toast>,
    next_toast: u64,

    pub window_width: f32,
    pub window_height: f32,
    pub page_anim: Animation<bool>,
    /// Short reveal animations for things that change in place: wizard
    /// steps and switched panels. (What opens and closes is a [`Layer`].)
    pub anims: std::collections::BTreeMap<Anim, Animation<bool>>,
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
    pub menu: Layer<crate::views::menu::ContextMenu>,
    /// An open dropdown.
    pub choices: Layer<crate::views::dropdown::Choices>,
    pub app_picker: Layer<AppPicker>,
    /// Notes keys for the overlay while it is on.
    keylog: Option<crate::keylog::Logger>,
    /// Why keys can't be read, when they can't (shown on the Overlay page).
    pub key_access: Option<String>,
    pub overlay_selected: Option<usize>,
    /// A capture being dragged onto a folder.
    pub lib_drag: Option<LibDrag>,
    /// When the last drag ended: the click that ends a drag is not a select.
    drag_ended: Option<Instant>,
    /// Typing a blocklist entry by hand (the fallback to the picker).
    /// A question waiting for a yes or no.
    pub confirm: Layer<Confirm>,
    /// "Remember my choice" in the close question.
    pub close_remember: bool,
    /// The shortcut popup, while one is being changed.
    pub key_capture: Layer<KeyCapture>,
    /// An app track being renamed: (its app, the name typed so far).
    pub renaming_track: Option<(String, String)>,
    /// A Library folder being renamed: (its name, the name typed so far).
    pub renaming_folder: Option<(String, String)>,
    /// Audio inputs the microphone can use (listed when the Audio page
    /// opens); `None` until the first listing arrives.
    pub inputs: Option<Result<Vec<cinder_engine::audio::pipewire_capture::InputDevice>, String>>,

    pub library: Vec<LibraryItem>,
    pub folders: Vec<String>,
    pub library_filter: LibraryFilter,
    pub library_folder: Option<String>,
    pub library_layout: LibraryLayout,
    pub library_search: String,
    pub selected: Option<PathBuf>,
    /// Captures selected together (Ctrl or Shift click) for bulk actions.
    pub marked: std::collections::BTreeSet<PathBuf>,
    /// "Select" is on: a click picks a capture rather than open it.
    pub picking: bool,
    /// What the bar for them says, also while it leaves.
    pub marks_shown: std::collections::BTreeSet<PathBuf>,
    pub bulk: Layer<BulkEdit>,
    /// Where a Shift click's range starts.
    mark_anchor: Option<PathBuf>,
    pub library_sort: LibrarySort,
    /// What the last trash action moved, for Undo.
    pub last_trashed: Vec<library::Trashed>,
    /// Files on their way to the trash, kept out of the lists meanwhile.
    trashing: HashSet<PathBuf>,
    /// The "start on login" the desktop has been told.
    autostart_live: Option<bool>,
    pub mods: iced::keyboard::Modifiers,
    pub rename_draft: String,
    /// Files being renamed now: missing by their old name for a moment.
    renames: u32,
    /// The new-folder (or edit-folder) popup's draft.
    pub new_folder: Layer<FolderDraft>,
    pub folder_looks: HashMap<String, library::FolderLook>,
    pub thumbs: HashMap<PathBuf, iced::widget::image::Handle>,
    thumbs_pending: HashSet<PathBuf>,
    /// Captures that are new in the list, and when each starts to show.
    arriving: HashMap<PathBuf, Instant>,
    /// Sharp stills, for the pictures on screen.
    pub stills: crate::pictures::Stills,
    /// The clip playing under the pointer.
    pub hover: crate::pictures::Hover,
    probes_pending: HashSet<PathBuf>,
    pub editor: crate::editor::EditorState,
    pub converting: BTreeMap<PathBuf, Converting>,
    pub ipc_socket: Option<Result<PathBuf, String>>,
    /// The first-run setup's current step, while it is open.
    pub wizard: Layer<usize>,
    /// The clip popup, while open.
    pub viewer: Layer<crate::viewer::Viewer>,
    /// Clips with a public link, or one being made.
    pub links: HashMap<PathBuf, crate::links::LinkUi>,
    /// Whether cloudflared, which public links need, is installed.
    pub cloudflared: bool,
    /// While the loading screen shows: when the app started.
    pub booting: Option<Instant>,
    /// The engine has reported in at least once.
    status_seen: bool,
    /// Which way setup last moved: 1 forward, -1 back (steps slide that way).
    pub wizard_dir: f32,
    pub update: crate::update::UpdateState,
    /// Automatic cleanup can't get under the storage limit because the rest
    /// is starred.
    pub storage_warning: Option<cinder_core::cleanup::Shortfall>,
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
        let keys_off: Vec<Drawer> = KEYS.iter().filter(|a| !config.hotkeys.is_on(**a)).filter_map(|a| Drawer::key_off(*a)).collect();
        let own_quality = config.capture.preset == cinder_core::preset::Preset::Custom && !QualityDraft::of(&config.capture.custom).is_preset();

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
            settings_search: String::new(),
            spot_since: None,
            quality_draft: None,
            quality_gen: 0,
            // (With values of one's own, the sliders are there to begin with.)
            drawers: own_quality.then_some(Drawer::Quality).into_iter().chain(keys_off).map(|d| (d, Animation::new(true).easing(Easing::EaseOutCubic))).collect(),
            now,
            last_frame: now,
            refresh_dt: 0.0,
            engine: None,
            status: EngineStatus::default(),
            meters: Vec::new(),
            mic_meter: Meter::default(),
            playing: Vec::new(),
            toasts: Vec::new(),
            next_toast: 0,
            window_width: 1240.0,
            window_height: 820.0,
            page_anim: Animation::new(true),
            anims: std::collections::BTreeMap::new(),
            scale: 1.0,
            preview: None,
            preview_sent: None,
            hotkeys: Default::default(),
            hotkey_control: Default::default(),
            hotkeys_live: Default::default(),
            hotkeys_gen: 0,
            hotkeys_warned: false,
            last_hotkey: HashMap::new(),
            menu: Layer::menu(),
            choices: Layer::menu(),
            app_picker: Layer::dialog(),
            lib_drag: None,
            keylog: None,
            key_access: None,
            key_capture: Layer::dialog(),
            renaming_track: None,
            renaming_folder: None,
            overlay_selected: None,
            drag_ended: None,
            confirm: Layer::dialog(),
            close_remember: false,
            inputs: None,
            library: Vec::new(),
            folders: Vec::new(),
            library_filter: LibraryFilter::Clips,
            library_folder: None,
            library_layout: LibraryLayout::Grid,
            library_search: String::new(),
            selected: None,
            marked: Default::default(),
            picking: false,
            marks_shown: Default::default(),
            bulk: Layer::dialog(),
            mark_anchor: None,
            library_sort: LibrarySort::Newest,
            last_trashed: Vec::new(),
            trashing: HashSet::new(),
            autostart_live: None,
            mods: Default::default(),
            rename_draft: String::new(),
            renames: 0,
            new_folder: Layer::dialog(),
            folder_looks: HashMap::new(),
            thumbs: HashMap::new(),
            thumbs_pending: HashSet::new(),
            arriving: HashMap::new(),
            stills: Default::default(),
            hover: Default::default(),
            probes_pending: HashSet::new(),
            editor: Default::default(),
            converting: Default::default(),
            ipc_socket: None,
            wizard: Layer::new(360, 260),
            viewer: Layer::new(260, 180),
            links: HashMap::new(),
            cloudflared: cinder_engine::link::cloudflared().is_some(),
            booting: Some(Instant::now()),
            status_seen: false,
            wizard_dir: 1.0,
            update: Default::default(),
            storage_warning: None,
        };
        app.hotkeys_live = app.config.hotkeys.clone();
        crate::editor::apply_listen(&app.config);
        if let Some(e) = load_error {
            let kept = match Config::keep_unreadable(&app.config_path) {
                Ok(p) => format!("Using defaults. Your old settings are kept in {}.", p.display()),
                Err(why) => format!("Using defaults. Your old settings could not be copied ({why}), so copy the file yourself before changing anything."),
            };
            app.toast(ToastKind::Error, "Settings file has an error", &format!("{e}. {kept}"), None);
        }

        let mut tasks = vec![app.refresh_library()];
        if !app.config.general.setup_done {
            // First run: the setup needs a window, even when set to start hidden.
            app.wizard.open_now(0);
            tasks.push(app.update(Message::RefreshInputs));
        }
        if !app.config.general.start_minimized || app.wizard.is_some() {
            tasks.push(app.open_window());
        }
        if app.config.updates.due(chrono::Utc::now().timestamp()) {
            tasks.push(Task::done(Message::CheckUpdates(false)));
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
        let (title, body) = if kind == ToastKind::Error { crate::advice::explain(title, body) } else { (title.into(), body.into()) };
        self.next_toast += 1;
        let now = Instant::now();
        // Ease in and out the same way, so leaving is as smooth as arriving.
        let visible = Animation::new(false).duration(self.skin.ms(260)).easing(Easing::EaseInOutCubic).go(true, now);
        self.toasts.push(Toast { id: self.next_toast, kind, title, body, path, undo: false, busy: None, settled: None, born: now, visible });
        // Keep at most four on screen.
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    /// `file` is saved, or isn't: the notice that it was being saved says
    /// how it went, or a new one does.
    fn settle_toast(&mut self, file: &std::path::Path, kind: ToastKind, title: &str, body: &str, open: Option<PathBuf>) {
        let now = Instant::now();
        let Some(i) = self.toasts.iter().position(|t| t.busy.as_deref() == Some(file) && t.visible.value()) else {
            self.toasts.retain(|t| t.busy.as_deref() != Some(file));
            return self.toast(kind, title, body, open);
        };
        let (title, body) = if kind == ToastKind::Error { crate::advice::explain(title, body) } else { (title.into(), body.into()) };
        let t = &mut self.toasts[i];
        (t.kind, t.title, t.body, t.path) = (kind, title, body, open);
        (t.busy, t.settled, t.born) = (None, Some(now), now);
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
            let report = library::run_cleanup(&config, &items);
            let items = if report.removed.is_empty() { items } else { library::sync(db, &config).map_err(|e| e.to_string())? };
            library::sweep_leftovers(&config, &items);
            Ok(LibrarySnapshot { items, folders: library::folders(db).map_err(|e| e.to_string())?, looks: library::folder_looks(db).map_err(|e| e.to_string())?, removed: report.removed, cleanup: Some(report.shortfall) })
        })
    }

    /// Run a change against the database, then reload.
    fn library_op(&self, op: impl FnOnce(&mut rusqlite::Connection) -> Result<(), String> + Send + 'static) -> Task<Message> {
        library_task(move |db| {
            op(db)?;
            Ok(LibrarySnapshot {
                items: library::items(db).map_err(|e| e.to_string())?,
                folders: library::folders(db).map_err(|e| e.to_string())?,
                looks: library::folder_looks(db).map_err(|e| e.to_string())?,
                removed: Vec::new(),
                cleanup: None,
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

    /// Clips in the Editor whose file is gone are taken off the timeline
    /// (one step, so Ctrl Z brings them back if the file returns).
    fn drop_missing_from_editor(&mut self) {
        if self.renames > 0 {
            return;
        }
        let tl = &self.editor.timeline;
        if tl.clips.iter().map(|c| &c.source).chain(tl.music.iter().map(|m| &m.source)).all(|p| p.exists()) {
            return;
        }
        self.editor.checkpoint();
        let n = self.editor.timeline.remove_missing(|p| p.exists());
        if n > 0 {
            let body = if n == 1 { "Its file was moved or deleted.".to_string() } else { format!("{n} files were moved or deleted.") };
            self.toast(ToastKind::Info, "Removed from the Editor", &body, None);
        }
    }

    /// Bulk actions apply to the marked captures, or the open one.
    fn targets(&self) -> Vec<PathBuf> {
        if self.marked.is_empty() { self.selected.iter().cloned().collect() } else { self.marked.iter().cloned().collect() }
    }

    fn trash(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        if paths.is_empty() {
            return Task::none();
        }
        if self.selected.as_ref().is_some_and(|s| paths.contains(s)) {
            self.selected = None;
        }
        self.stop_marking();
        // Gone from view at once. On another drive than the trash each file
        // is copied over, which can take a while; any that can't be moved
        // comes back with the next look at the folders.
        self.library.retain(|i| !paths.contains(&i.path));
        self.trashing.extend(paths.iter().cloned());
        // Undo is about these now, once they are there.
        self.last_trashed.clear();
        self.close_undo();
        let all = paths.clone();
        Task::perform(
            blocking(move || {
                let mut moved = Vec::new();
                let mut failed = Vec::new();
                for p in &paths {
                    match library::move_to_trash(p) {
                        Ok(t) => moved.push(t),
                        Err(e) => failed.push(format!("{}: {e}", library::file_name(p))),
                    }
                }
                Ok((moved, failed))
            }),
            move |res| Message::Trashed(all.clone(), res),
        )
    }

    /// Say what is in the trash now, with a way to put it back. One toast
    /// covers everything Undo would bring back.
    fn undo_toast(&mut self) {
        self.toasts.retain(|t| !t.undo);
        let body = match self.last_trashed.as_slice() {
            [] => return,
            [one] => library::file_name(&one.original),
            many => format!("{} captures", many.len()),
        };
        let before = self.next_toast;
        if self.last_trashed.iter().any(|t| t.replaced) {
            self.toast(ToastKind::Clip, "Clip overwritten", &format!("{body}. The original is in the trash."), None);
        } else {
            self.toast(ToastKind::Info, "Moved to trash", &body, None);
        }
        if let Some(t) = self.toasts.last_mut().filter(|t| t.id > before) {
            t.undo = true;
        }
    }

    /// An edit was saved over `original`: say so, and offer it back.
    pub fn overwritten(&mut self, original: library::Trashed) {
        self.forget_picture(&original.original);
        self.last_trashed = vec![original];
        self.undo_toast();
    }

    /// The file at `path` is another one now: its stills are made again.
    fn forget_picture(&mut self, path: &std::path::Path) {
        self.thumbs.remove(path);
        self.stills.forget(path);
    }

    /// Let the Undo toast go: what it offered is no longer there to undo.
    fn close_undo(&mut self) {
        let now = Instant::now();
        for t in self.toasts.iter_mut().filter(|t| t.undo) {
            t.visible.go_mut(false, now);
        }
    }

    pub fn selected_item(&self) -> Option<&LibraryItem> {
        let sel = self.selected.as_ref()?;
        self.library.iter().find(|i| &i.path == sel)
    }

    /// Select a capture (its details fill the drafts) from another module.
    pub fn select_item(&mut self, path: Option<PathBuf>) {
        self.select(path);
    }

    /// [`Self::library_op`] for other modules.
    pub fn library_op_pub(&self, op: impl FnOnce(&mut rusqlite::Connection) -> Result<(), String> + Send + 'static) -> Task<Message> {
        self.library_op(op)
    }

    fn select(&mut self, path: Option<PathBuf>) {
        self.selected = path;
        if let Some(item) = self.selected_item() {
            self.rename_draft = item.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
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
            off: self.config.hotkeys.off.clone(),
        });
    }

    fn rebuild_skin(&mut self) {
        let def = ThemeDef::by_name(&self.config.appearance.theme, &self.user_themes);
        let spot = self.skin.spot;
        self.skin = Skin::new(&def, &self.config.appearance);
        self.skin.spot = spot;
        self.theme = self.skin.iced_theme(&def.name);
    }

    pub(crate) fn save_config(&mut self) {
        self.sync_keylog();
        // (The first time too, in case the program has moved.)
        let login = self.config.general.start_on_login;
        if self.autostart_live.replace(login) != Some(login)
            && let Err(e) = crate::autostart::apply(login)
        {
            tracing::warn!("autostart: {e}");
        }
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
                || self.anims.values().any(|d| d.is_animating(now))
                || !self.toasts.is_empty()
                || self.lib_drag.as_ref().is_some_and(|d| d.active)
                || (self.shows_meters() && self.meters.iter().chain([&self.mic_meter]).any(|m| !m.idle()))
                || (self.tab == Tab::Editor && self.editor.is_playing())
                || self.booting.is_some()
                || self.layers_moving(now)
)
    }

    /// Whether level meters are on screen. Sound plays most of the time, so
    /// elsewhere they must not keep the window redrawing.
    fn shows_meters(&self) -> bool {
        self.tab == Tab::Audio || self.wizard.is_some()
    }

    /// Whether the recording dot is pulsing with nothing else moving: it gets
    /// a few redraws a second of its own, not one per screen refresh.
    pub(crate) fn pulses(&self) -> bool {
        self.window.is_some() && self.status.recording == RecordingState::Recording && self.skin.motion > 0.0 && !self.is_animating()
    }

    /// Whether the desktop can show its own shortcut settings for Cinder.
    pub fn hotkeys_can_configure(&self) -> bool {
        self.hotkey_control.can_configure() && matches!(self.hotkeys.portal, crate::hotkeys::BackendState::Active(_) | crate::hotkeys::BackendState::Partial(_))
    }

    /// Whether a popup, menu or dialog is coming or going.
    fn layers_moving(&self, now: Instant) -> bool {
        self.menu.is_animating(now)
            || !self.arriving.is_empty()
            || self.spot_since.is_some()
            || self.hover.is_animating()
            || self.stills.is_animating(now)
            || self.choices.is_animating(now)
            || self.app_picker.is_animating(now)
            || self.confirm.is_animating(now)
            || self.bulk.is_animating(now)
            || self.key_capture.is_animating(now)
            || self.new_folder.is_animating(now)
            || self.wizard.is_animating(now)
            || self.viewer.is_animating(now)
            || self.viewer.as_ref().is_some_and(|v| v.is_animating(now))
            || self.editor.save.is_animating(now)
            || self.editor.export.is_animating(now)
    }

    /// Let go of the ones that have left the screen.
    fn sweep_layers(&mut self) {
        let now = self.now;
        self.hover.sweep(now);
        self.arriving.retain(|_, at| now < *at + ARRIVE);
        if let Some(since) = self.spot_since {
            let s = now.saturating_duration_since(since).as_secs_f32();
            // In, a moment to see it, and out.
            let glow = if self.skin.motion > 0.0 { ((s - 0.1) / 0.25).min((2.4 - s) / 0.8).clamp(0.01, 1.0) } else { 1.0 };
            (self.spot_since, self.skin.spot.1) = if s < 2.4 { (Some(since), glow) } else { (None, 0.0) };
        }
        self.menu.sweep(now);
        self.choices.sweep(now);
        self.app_picker.sweep(now);
        self.confirm.sweep(now);
        self.bulk.sweep(now);
        self.key_capture.sweep(now);
        self.new_folder.sweep(now);
        self.wizard.sweep(now);
        self.viewer.sweep(now);
        if let Some(v) = self.viewer.as_mut() {
            v.sweep(now);
        }
        self.editor.save.sweep(now);
        self.editor.export.sweep(now);
    }

    /// Start `a`'s reveal over `ms` milliseconds (scaled by the motion
    /// setting; instant with reduced motion or effects).
    pub fn kick(&mut self, a: Anim, ms: u64) {
        self.now = Instant::now();
        let anim = Animation::new(false).duration(self.skin.ms(ms)).easing(Easing::EaseOutCubic).go(true, self.now);
        self.anims.insert(a, anim);
    }

    /// 0.0 (just appeared) to 1.0 (settled).
    pub fn anim_progress(&self, a: Anim) -> f32 {
        self.anims.get(&a).map(|x| x.interpolate(0.0, 1.0, self.now)).unwrap_or(1.0)
    }

    /// Unfold it or fold it away; nothing if it is that already.
    pub fn set_drawer(&mut self, d: Drawer, open: bool) {
        if self.drawers.get(&d).is_some_and(|a| a.value()) == open {
            return;
        }
        self.now = Instant::now();
        let ms = self.skin.ms(220);
        let anim = self.drawers.entry(d).or_insert_with(|| Animation::new(false).easing(Easing::EaseOutCubic));
        *anim = anim.clone().duration(ms).go(open, self.now);
    }

    pub fn drawer_open(&self, d: Drawer) -> bool {
        self.drawers.get(&d).is_some_and(|a| a.value())
    }

    /// 0.0 (closed) to 1.0 (open), eased.
    pub fn drawer_progress(&self, d: Drawer) -> f32 {
        self.drawers.get(&d).map(|a| a.interpolate(0.0, 1.0, self.now)).unwrap_or(0.0)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        // The bar for what is picked follows, however it came to be picked.
        let selecting = self.selecting();
        self.set_drawer(Drawer::Picked, selecting);
        if selecting && self.marks_shown != self.marked {
            self.marks_shown = self.marked.clone();
        }
        task
    }

    /// Whether a click on a capture picks it.
    pub fn selecting(&self) -> bool {
        self.picking || !self.marked.is_empty()
    }

    /// Pick `p`, or no longer; with Shift the run from the last one picked.
    fn mark(&mut self, p: PathBuf) {
        self.selected = None;
        if self.mods.shift()
            && let Some(a) = self.mark_anchor.clone()
        {
            let order: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).collect();
            if let (Some(x), Some(y)) = (order.iter().position(|q| *q == a), order.iter().position(|q| *q == p)) {
                self.marked.extend(order[x.min(y)..=x.max(y)].iter().cloned());
                return;
            }
        }
        if !self.marked.remove(&p) {
            self.marked.insert(p.clone());
        }
        self.mark_anchor = Some(p);
    }

    fn stop_marking(&mut self) {
        self.marked.clear();
        self.picking = false;
    }

    /// Change what is said about these: shown at once, then written down.
    pub fn change_meta(&mut self, paths: &[PathBuf], mut change: impl FnMut(&mut library::Meta)) -> Task<Message> {
        let mut changed = Vec::new();
        for item in self.library.iter_mut().filter(|i| paths.contains(&i.path)) {
            let was = library::Meta::of(item);
            let mut m = was.clone();
            change(&mut m);
            if m != was {
                item.title = m.title.clone();
                item.game = m.game.clone();
                item.tags = library::split_tags(&m.tags);
                item.notes = m.notes.clone();
                changed.push((item.path.clone(), m));
            }
        }
        if changed.is_empty() {
            return Task::none();
        }
        self.library_op(move |db| changed.iter().try_for_each(|(p, m)| library::set_meta(db, p, m)).map_err(|e| e.to_string()))
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::WindowOpened(id) => {
                self.now = Instant::now();
                self.window = Some(id);
                self.publish_tray();
                self.send(Command::SetMetering(true));
                self.sync_preview();
                return Task::batch([self.refresh_library(), window::scale_factor(id).map(Message::ScaleFactor)]);
            }
            Message::ScaleFactor(s) => {
                self.scale = s.clamp(0.5, 4.0);
                crate::widgets::set_scale(self.scale);
                self.sync_preview();
            }
            Message::WindowCloseRequested(id) => match self.config.general.on_close {
                cinder_core::config::CloseAction::Tray => return window::close(id),
                cinder_core::config::CloseAction::Quit => {
                    self.send(Command::Shutdown);
                    return iced::exit();
                }
                cinder_core::config::CloseAction::Ask => {
                    self.confirm.open(Confirm::Close(id), self.skin);
                }
            },
            Message::CloseRemember(on) => self.close_remember = on,
            Message::CloseChoice(id, quit) => {
                self.confirm.close(self.skin);
                if self.close_remember {
                    let action = if quit { cinder_core::config::CloseAction::Quit } else { cinder_core::config::CloseAction::Tray };
                    self.config.general.on_close = action;
                    self.save_config();
                }
                if quit {
                    self.send(Command::Shutdown);
                    return iced::exit();
                }
                return window::close(id);
            }
            Message::WindowClosed(id) => {
                if self.window == Some(id) {
                    // Drop everything that only matters while visible.
                    self.window = None;
                    self.hover = Default::default();
                    self.toasts.clear();
                    self.meters.clear();
                    self.mic_meter = Meter::default();
                    self.menu.close_now();
                    self.choices.close_now();
                    self.app_picker.close_now();
                    self.confirm.close_now();
                    self.new_folder.close_now();
                    self.key_capture.close_now();
                    self.editor.save.close_now();
                    self.send(Command::SetMetering(false));
                    // No window: no preview frames, decoders or textures.
                    self.sync_preview();
                    crate::editor::release(&mut self.editor);
                    return crate::viewer::window_closed(self);
                }
            }
            Message::Pulse(now) => self.now = now,
            Message::Frame(now) => {
                let raw_dt = (now - self.last_frame).as_secs_f64();
                // Ticks come once per screen refresh; players pace to it.
                if (0.002..0.05).contains(&raw_dt) {
                    self.refresh_dt = if self.refresh_dt > 0.0 { self.refresh_dt * 0.95 + raw_dt * 0.05 } else { raw_dt };
                    cinder_engine::media::player::set_display_refresh(1.0 / self.refresh_dt);
                }
                let dt = (now - self.last_frame).as_secs_f32().min(0.1);
                self.last_frame = now;
                self.now = now;
                self.sweep_layers();
                for m in self.meters.iter_mut().chain([&mut self.mic_meter]) {
                    m.decay(dt);
                }
                self.editor.tick(now);
                if let Some(v) = self.viewer.as_mut() {
                    v.tick(now);
                }
                // The loading screen stays long enough to be seen, until the
                // engine is up (or a few seconds pass, whatever happens).
                if let Some(t0) = self.booting {
                    let up = now.saturating_duration_since(t0);
                    if (self.status_seen && up >= Duration::from_millis(1100)) || up >= Duration::from_secs(5) {
                        self.booting = None;
                        self.kick(Anim::Boot, 520);
                    }
                }
                for t in &mut self.toasts {
                    if t.visible.value() && now.duration_since(t.born) > t.lifetime() {
                        t.visible.go_mut(false, now);
                    }
                }
                self.toasts.retain(|t| t.visible.value() || t.visible.is_animating(now));
            }

            Message::SelectTab(tab) => {
                self.now = Instant::now();
                self.menu.close(self.skin);
                // A kind page shows that kind, out of any folder.
                if let Some(f) = tab.filter() {
                    self.library_filter = f;
                    self.library_folder = None;
                }
                if tab != self.tab {
                    self.page_anim = Animation::new(false).duration(self.skin.ms(240)).easing(Easing::EaseOutCubic).go(true, self.now);
                    if self.tab.is_library() {
                        self.stop_marking();
                    }
                    // The options are as wide as they go each time.
                    self.editor.panel_w = None;
                    if self.tab == Tab::Editor {
                        // Leaving the Editor stops playback and frees its
                        // decoders and frames; they come back on return.
                        crate::editor::release(&mut self.editor);
                    }
                }
                self.tab = tab;
                self.hover.leave();
                self.tab_anim = self.tab_anim.clone().duration(self.skin.ms(200)).go(tab.index() as f32, self.now);
                self.sync_preview();
                if tab.is_library() {
                    return self.refresh_library();
                }
                if tab == Tab::Editor {
                    self.drop_missing_from_editor();
                    return crate::editor::load_assets(&mut self.editor);
                }
                if tab == Tab::Audio {
                    return self.update(Message::RefreshInputs);
                }
            }
            Message::RefreshInputs => {
                return Task::perform(blocking(cinder_engine::audio::pipewire_capture::list_inputs), Message::InputsListed);
            }
            Message::InputsListed(list) => self.inputs = Some(list),
            Message::SelectSettings(page) => {
                if page != self.settings_page || !self.settings_search.is_empty() {
                    self.kick(Anim::SettingsPage, 200);
                    self.settings_search.clear();
                    self.settings_page = page;
                    return crate::find::to_top();
                }
            }
            Message::SettingsSearch(q) => {
                let turned = q.trim().is_empty() != self.settings_search.trim().is_empty();
                self.settings_search = q;
                if turned {
                    self.kick(Anim::SettingsPage, 200);
                }
                return crate::find::to_top();
            }
            Message::SettingsFirst => {
                if let Some(first) = crate::find::search(&self.settings_search).first() {
                    return self.update(Message::SettingsGo(*first));
                }
            }
            Message::SettingsGo(i) => {
                use crate::find::{Place, INDEX};
                let Some(e) = INDEX.get(i) else { return Task::none() };
                self.settings_search.clear();
                let go = match e.place {
                    Place::Settings(page) => {
                        self.settings_page = page;
                        self.kick(Anim::SettingsPage, 240);
                        Task::none()
                    }
                    Place::Audio => self.update(Message::SelectTab(Tab::Audio)),
                };
                // Open already as the page comes in: nothing moves about.
                if e.advanced {
                    self.drawers.insert(e.place.drawer(), Animation::new(true).easing(Easing::EaseOutCubic));
                }
                self.spot_since = Some(Instant::now());
                self.skin.spot = (crate::style::spot_key(e.label), 0.01);
                return Task::batch([go, crate::find::scroll_to_spot()]);
            }
            Message::SetDrawer(d, open) => self.set_drawer(d, open),
            Message::OwnQuality => {
                use cinder_core::preset::Preset;
                self.quality_draft = None;
                self.set_drawer(Drawer::Quality, true);
                let c = &self.config.capture;
                if c.preset != Preset::Custom {
                    // From the preset in use, unless there are own values.
                    let own = (!QualityDraft::of(&c.custom).is_preset()).then(|| c.custom.clone());
                    let start = own.unwrap_or_else(|| c.profile());
                    return self.update(edit(move |c| {
                        c.capture.custom = start.clone();
                        c.capture.preset = Preset::Custom;
                    }));
                }
            }
            Message::QualityDraft(d) => {
                self.quality_draft = Some(d);
                // Keys and the wheel move a slider without letting go of it.
                self.quality_gen += 1;
                let generation = self.quality_gen;
                return Task::perform(async move { tokio::time::sleep(Duration::from_millis(1500)).await }, move |_| Message::QualityDone(Some(generation)));
            }
            Message::QualityDone(generation) => {
                if generation.is_some_and(|g| g != self.quality_gen) {
                    return Task::none();
                }
                let Some(d) = self.quality_draft.take() else { return Task::none() };
                if d == QualityDraft::of(&self.config.capture.profile()) {
                    return Task::none();
                }
                return self.update(crate::views::settings::custom(move |p| {
                    if d.kbps != p.bitrate_kbps {
                        p.max_bitrate_kbps = d.kbps / 2 * 3;
                        if p.rate_control == cinder_core::preset::RateControl::Cqp {
                            p.rate_control = cinder_core::preset::RateControl::Quality;
                        }
                    }
                    (p.width, p.height, p.fps, p.bitrate_kbps) = (d.width, d.height, d.fps, d.kbps);
                }));
            }
            Message::ExcludeGame(name, matcher) => {
                self.app_picker.close(self.skin);
                let m = matcher.trim().to_owned();
                if m.is_empty() {
                    return Task::none();
                }
                if self.config.games.excludes(&m) {
                    self.toast(ToastKind::Info, "Already excluded", &name, None);
                    return Task::none();
                }
                self.toast(ToastKind::Info, &format!("{name} is excluded"), "It is no longer treated as a game. Undo it in Settings › Games.", None);
                return self.update(edit(move |c| c.games.excluded.push(m.clone())));
            }
            Message::ToggleDrawer(d) => {
                let open = !self.drawers.get(&d).is_some_and(|a| a.value());
                self.set_drawer(d, open);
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
                let cap = &self.config.capture;
                if cap.preset != cinder_core::preset::Preset::Custom {
                    self.set_drawer(Drawer::Quality, false);
                } else if !QualityDraft::of(&cap.custom).is_preset() {
                    self.set_drawer(Drawer::Quality, true);
                }
                self.send(Command::ApplyConfig(Box::new(self.config.clone())));
                self.save_config();
                self.publish_tray();
                for (a, d) in KEYS.iter().filter_map(|a| Some((*a, Drawer::key_off(*a)?))) {
                    self.set_drawer(d, !self.config.hotkeys.is_on(a));
                }
                if self.config.hotkeys != self.hotkeys_live {
                    self.hotkeys_gen += 1;
                    let generation = self.hotkeys_gen;
                    return Task::perform(async { tokio::time::sleep(Duration::from_millis(900)).await }, move |_| Message::HotkeysSettled(generation));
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
                self.menu.close(self.skin);
                self.sync_preview();
            }
            Message::LibraryLoaded(res) => match res {
                Ok(snap) => {
                    // One or two new ones come in softly, with their picture.
                    let new: Vec<PathBuf> = snap.items.iter().filter(|n| !self.library.iter().any(|i| i.path == n.path)).take(4).map(|i| i.path.clone()).collect();
                    if !self.library.is_empty() && new.len() < 4 && self.skin.motion > 0.0 {
                        let at = Instant::now() + ARRIVE_WAIT;
                        self.arriving.extend(new.into_iter().map(|p| (p, at)));
                    }
                    self.library = snap.items;
                    self.library.retain(|i| !self.trashing.contains(&i.path));
                    self.folders = snap.folders;
                    self.folder_looks = snap.looks;
                    if let Some(f) = &self.library_folder
                        && !self.folders.contains(f) {
                            self.library_folder = None;
                            if self.tab == Tab::Library && self.library_filter != LibraryFilter::Starred {
                                self.tab = Tab::Clips;
                                self.library_filter = LibraryFilter::Clips;
                            }
                        }
                    if self.selected.as_ref().is_some_and(|p| !self.library.iter().any(|i| &i.path == p)) {
                        self.selected = None;
                    }
                    let lib = &self.library;
                    self.marked.retain(|p| lib.iter().any(|i| &i.path == p));
                    self.drop_missing_from_editor();
                    self.thumbs.retain(|p, _| snap_contains(&self.library, p));
                    if !snap.removed.is_empty() {
                        let body = format!("Removed {} old capture(s) to stay within your storage rules. Favourites are kept.", snap.removed.len());
                        self.toast(ToastKind::Info, "Storage cleaned up", &body, None);
                    }
                    if let Some(shortfall) = snap.cleanup {
                        // Say so once when it starts, not on every refresh.
                        if let (Some(sf), None) = (shortfall, self.storage_warning) {
                            let body = storage_warning_text(&sf);
                            self.toast(ToastKind::Error, "Over your storage limit", &body, None);
                            if self.window.is_none() {
                                crate::notify::send("Over your storage limit".into(), body, crate::notify::About::Nothing);
                            }
                        }
                        self.storage_warning = shortfall;
                    }
                    return Task::batch([crate::links::drop_missing(self), self.fill_library_details()]);
                }
                Err(e) => self.toast(ToastKind::Error, "Library problem", &e, None),
            },
            Message::RefreshLibrary => return self.refresh_library(),
            Message::SetLibraryFilter(f) => {
                // The kinds have pages of their own; Favourites shows on the
                // folder page.
                let tab = match f {
                    LibraryFilter::Clips => Tab::Clips,
                    LibraryFilter::Sessions => Tab::Sessions,
                    LibraryFilter::Screenshots => Tab::Screenshots,
                    _ => Tab::Library,
                };
                if f != self.library_filter || self.library_folder.is_some() {
                    self.kick(Anim::LibraryView, 240);
                }
                let task = if tab != self.tab { self.update(Message::SelectTab(tab)) } else { Task::none() };
                self.library_filter = f;
                self.library_folder = None;
                return task;
            }
            Message::SetLibraryFolder(f) => {
                if f != self.library_folder {
                    self.kick(Anim::LibraryView, 240);
                }
                let tab = if f.is_some() { Tab::Library } else { Tab::Clips };
                let task = if tab != self.tab { self.update(Message::SelectTab(tab)) } else { Task::none() };
                self.library_filter = if f.is_some() { LibraryFilter::All } else { LibraryFilter::Clips };
                self.library_folder = f;
                return task;
            }
            Message::SetLibraryLayout(l) => {
                if l != self.library_layout {
                    self.kick(Anim::LibraryView, 220);
                }
                self.library_layout = l;
            }
            Message::LibrarySearch(q) => self.library_search = q,
            Message::SelectItem(Some(p)) if self.mods.control() || self.mods.shift() => {
                self.mark(p);
            }
            Message::Mark(_) if self.drag_ended.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) => {}
            Message::Mark(p) => self.mark(p),
            Message::Picking(on) => {
                self.selected = None;
                if on { self.picking = true } else { self.stop_marking() }
            }
            Message::SelectItem(_) if self.drag_ended.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) => {}
            Message::SelectItem(p) => {
                self.stop_marking();
                self.mark_anchor = p.clone();
                // A capture opens in the popup; None closes it.
                match p {
                    Some(p) => {
                        self.select(Some(p.clone()));
                        return crate::viewer::open(self, p);
                    }
                    None => {
                        self.select(None);
                        return crate::viewer::update(self, crate::viewer::ViewMsg::Close);
                    }
                }
            }
            Message::SetLibrarySort(s) => self.library_sort = s,
            Message::MarkAll => {
                let all: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).collect();
                self.marked = all.into_iter().collect();
                self.selected = None;
            }
            Message::ClearMarks => self.stop_marking(),
            Message::BulkOpen(kind, paths) => {
                if paths.is_empty() {
                    return Task::none();
                }
                // The game they all have, to change it.
                let mut games = self.library.iter().filter(|i| paths.contains(&i.path)).map(|i| &i.game);
                let first = games.next().cloned().unwrap_or_default();
                let input = if kind == BulkKind::Game && games.all(|g| *g == first) { first } else { String::new() };
                self.bulk.open(BulkEdit { kind, paths, input, add: Vec::new(), drop: Vec::new() }, self.skin);
                return iced::widget::operation::focus(iced::widget::Id::new("bulk-input"));
            }
            Message::BulkInput(s) => {
                if let Some(b) = self.bulk.as_mut() {
                    b.input = s;
                }
            }
            Message::BulkTag(tag) => {
                if let Some(b) = self.bulk.as_mut() {
                    let all = b.having(&tag, &self.library) == b.paths.len();
                    b.put(&tag, !all);
                }
            }
            Message::BulkAdd => {
                if let Some(b) = self.bulk.as_mut() {
                    b.add_typed();
                }
            }
            Message::BulkClose => self.bulk.close(self.skin),
            Message::BulkSave => {
                let Some(mut b) = self.bulk.take(self.skin) else { return Task::none() };
                let n = b.paths.len();
                let (task, title) = match b.kind {
                    BulkKind::Tags => {
                        b.add_typed();
                        let change = |m: &mut library::Meta| {
                            let mut tags = library::split_tags(&m.tags);
                            tags.retain(|t| !b.drop.iter().any(|d| d.eq_ignore_ascii_case(t)));
                            for a in &b.add {
                                if !tags.iter().any(|t| t.eq_ignore_ascii_case(a)) {
                                    tags.push(a.clone());
                                }
                            }
                            m.tags = tags.join(", ");
                        };
                        if b.add.is_empty() && b.drop.is_empty() {
                            return Task::none();
                        }
                        (self.change_meta(&b.paths, change), "Tags changed")
                    }
                    BulkKind::Game => {
                        let game = b.input.trim();
                        (self.change_meta(&b.paths, |m| m.game = game.into()), if game.is_empty() { "Game removed" } else { "Game changed" })
                    }
                };
                self.toast(ToastKind::Info, title, &if n == 1 { "1 capture".to_string() } else { format!("{n} captures") }, None);
                return task;
            }
            Message::BulkCopy => {
                let paths = self.targets();
                let n = paths.len();
                return Task::perform(blocking(move || Ok(cinder_engine::screenshot::copy_files_to_clipboard(paths))), move |r| Message::BulkCopied(n, r == Ok(true)));
            }
            Message::BulkCopied(n, true) => self.toast(ToastKind::Info, &format!("Copied {n} file{}", if n == 1 { "" } else { "s" }), "Paste them into a chat or a folder with Ctrl V", None),
            Message::BulkCopied(_, false) => self.toast(ToastKind::Error, "Could not copy the files", "Drag them from their folder instead", None),
            Message::Modifiers(m) => {
                self.mods = m;
                if let Some(k) = self.key_capture.as_mut() {
                    // Pressing a modifier again starts a new combination.
                    if k.combo.is_some() && !m.is_empty() && m != k.held {
                        k.combo = None;
                        k.note = None;
                    }
                    k.held = m;
                }
            }
            Message::KeyCaptureOpen(target) => {
                self.key_capture.open(KeyCapture { target, held: self.mods, combo: None, note: None }, self.skin);
            }
            Message::KeyCaptureCancel => self.key_capture.close(self.skin),
            Message::FolderRenameStart(name) => {
                self.renaming_folder = Some((name.clone(), name));
                return iced::widget::operation::focus(iced::widget::Id::new("folder-rename"));
            }
            Message::FolderRenameInput(v) => {
                if let Some((_, d)) = self.renaming_folder.as_mut() {
                    *d = v.chars().take(60).collect();
                }
            }
            Message::FolderRenameDone => {
                if let Some((old, new)) = self.renaming_folder.take() {
                    let new = new.trim().to_string();
                    if !new.is_empty() && new != old {
                        if self.library_folder.as_deref() == Some(old.as_str()) {
                            self.library_folder = Some(new.clone());
                        }
                        return self.library_op(move |db| library::rename_folder(db, &old, &new).map_err(|e| e.to_string()));
                    }
                }
            }
            Message::TrackRenameStart(entry) => {
                let now = self.config.audio.track_name(&entry).map(str::to_string).unwrap_or_else(|| cinder_engine::games::app_display_name(&entry));
                self.renaming_track = Some((entry, now));
                return iced::widget::operation::focus(iced::widget::Id::new("track-rename"));
            }
            Message::TrackRenameInput(v) => {
                if let Some((_, d)) = self.renaming_track.as_mut() {
                    *d = v.chars().take(40).collect();
                }
            }
            Message::TrackRenameCancel => self.renaming_track = None,
            Message::TrackRenameDone => {
                if let Some((entry, name)) = self.renaming_track.take() {
                    let key = entry.trim().to_ascii_lowercase();
                    let original = cinder_engine::games::app_display_name(&entry);
                    let name = name.trim().to_string();
                    return self.update(edit(move |c| {
                        // Blank, or back to the real name: no rename.
                        if name.is_empty() || name == original {
                            c.audio.track_names.remove(&key);
                        } else {
                            c.audio.track_names.insert(key.clone(), name.clone());
                        }
                    }));
                }
            }
            Message::KeyCaptureClear => {
                if let Some(k) = self.key_capture.take(self.skin) {
                    return self.update(edit(move |c| k.target.set(c, String::new())));
                }
            }
            Message::KeyCaptureSave => {
                if let Some(k) = self.key_capture.take(self.skin)
                    && let Some(combo) = k.combo
                {
                    return self.update(edit(move |c| {
                        // One shortcut per combination: it moves here.
                        let parsed = crate::hotkeys::keys::Combo::parse(&combo);
                        let others = [Action::SaveClip, Action::ToggleRecording, Action::TogglePause, Action::Screenshot, Action::ScreenshotRegion, Action::ToggleMic]
                            .map(KeyTarget::Action)
                            .into_iter()
                            .chain((0..c.hotkeys.extra_clips.len()).map(KeyTarget::Extra))
                            .filter(|t| *t != k.target)
                            .collect::<Vec<_>>();
                        for t in others {
                            if parsed.is_some() && crate::hotkeys::keys::Combo::parse(&t.get(c)) == parsed {
                                t.set(c, String::new());
                            }
                        }
                        k.target.set(c, combo.clone());
                    }));
                }
            }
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
                if !paths.is_empty() {
                    self.confirm.open(Confirm::Trash(paths), self.skin);
                }
            }
            Message::TrashConfirmed(paths) => {
                self.confirm.close(self.skin);
                // The popup was showing one of them: it closes.
                if self.viewer.as_ref().is_some_and(|v| paths.contains(&v.path)) {
                    let _ = crate::viewer::update(self, crate::viewer::ViewMsg::Close);
                }
                return self.trash(paths);
            }
            Message::AskClearEdit => {
                if !self.editor.timeline.is_empty() {
                    self.confirm.open(Confirm::ClearEdit, self.skin);
                }
            }
            Message::ClearEdit => {
                self.confirm.close(self.skin);
                self.set_drawer(Drawer::AddClip, false);
                self.kick(Anim::EditorCleared, 260);
                return crate::editor::update(self, crate::editor::EdMsg::Clear);
            }
            Message::DeleteFolderConfirmed(name) => {
                self.confirm.close(self.skin);
                if self.library_folder.as_deref() == Some(&name) {
                    self.library_folder = None;
                    if self.tab == Tab::Library {
                        let _ = self.update(Message::SelectTab(Tab::Clips));
                    }
                }
                return self.library_op(move |db| library::delete_folder(db, &name).map_err(|e| e.to_string()));
            }
            Message::BulkToEditor => {
                let videos: Vec<PathBuf> = self.library.iter().filter(|i| i.is_video() && (self.marked.contains(&i.path) || (self.marked.is_empty() && self.selected.as_ref() == Some(&i.path)))).map(|i| i.path.clone()).collect();
                // In the Library's order, so clips land on the timeline as listed.
                let order: Vec<PathBuf> = self.visible_items().iter().map(|i| i.path.clone()).filter(|p| videos.contains(p)).collect();
                self.stop_marking();
                return Task::batch([crate::editor::update(self, crate::editor::EdMsg::Picked(Ok(order))), self.update(Message::SelectTab(Tab::Editor))]);
            }
            Message::UndoTrash => {
                if self.last_trashed.iter().any(|t| t.replaced) && self.editor.export.as_ref().is_some_and(|j| j.over) {
                    self.toast(ToastKind::Info, "Still saving", "Undo works again when the edit is saved.", None);
                    return Task::none();
                }
                let items = std::mem::take(&mut self.last_trashed);
                self.close_undo();
                if items.is_empty() {
                    return Task::none();
                }
                let edited = items.iter().any(|t| t.replaced);
                // Worked on since: that edit is kept, as a clip of its own.
                let keep = items.iter().find(|t| t.replaced).filter(|t| crate::editor::worked_on_since(&self.editor, &t.original)).map(|t| {
                    let ext = t.original.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                    library::sibling_path(&t.original, Some("edit"), &ext)
                });
                let kept = keep.clone();
                for t in items.iter().filter(|t| t.replaced) {
                    self.forget_picture(&t.original);
                }
                return Task::perform(
                    blocking(move || {
                        let failed: Vec<String> = items.iter().filter_map(|t| library::restore_replaced(t, keep.as_deref()).err().map(|e| format!("{}: {e}", library::file_name(&t.original)))).collect();
                        Ok((items.len() - failed.len(), failed))
                    }),
                    move |res| Message::Restored(res, edited, kept.clone()),
                );
            }
            Message::Trashed(all, res) => {
                self.trashing.retain(|p| !all.contains(p));
                let (moved, failed) = res.unwrap_or_else(|e| (Vec::new(), vec![e]));
                // Together with a batch that finished just before.
                if !moved.is_empty() {
                    self.last_trashed.extend(moved);
                    self.undo_toast();
                }
                if !failed.is_empty() {
                    self.toast(ToastKind::Error, "Could not move to trash", &failed.join("\n"), None);
                }
                return self.refresh_library();
            }
            Message::Restored(res, edited, kept) => {
                let (back, failed) = res.unwrap_or_else(|e| (0, vec![e]));
                if back > 0 {
                    self.toast(ToastKind::Info, "Restored from trash", &format!("{back} item{} put back", if back == 1 { "" } else { "s" }), None);
                }
                if !failed.is_empty() {
                    self.toast(ToastKind::Error, "Could not restore", &failed.join("\n"), None);
                } else if edited {
                    let back = crate::editor::original_is_back(self, kept);
                    let shown = crate::viewer::reread(self);
                    return Task::batch([back, shown, self.refresh_library()]);
                }
                return self.refresh_library();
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
                    if new == path {
                        return Task::none();
                    }
                    if self.editor.export.as_ref().is_some_and(|j| j.output == path) || (self.editor.export.is_some() && crate::editor::uses(&self.editor.timeline, &path)) {
                        self.toast(ToastKind::Info, "Still saving your edit", "Rename this clip once that is done.", None);
                        return Task::none();
                    }
                    let link = match self.links.get(&path) {
                        Some(crate::links::LinkUi::Live(url)) => Some(url.clone()),
                        _ => None,
                    };
                    crate::links::renaming(self, &path, &new);
                    self.renames += 1;
                    let from = path.clone();
                    return Task::perform(
                        blocking(move || {
                            let done = library::open_db(&library::db_path()).map_err(|e| format!("Could not open the library database: {e}")).and_then(|db| library::rename_file(&db, &path, &stem));
                            crate::links::renamed(&path, link, &done);
                            done
                        }),
                        move |r| Message::Renamed(from.clone(), r),
                    );
                }
            }
            Message::Renamed(from, res) => {
                self.renames = self.renames.saturating_sub(1);
                match res {
                    Ok(to) => {
                        if let Some(i) = self.library.iter_mut().find(|i| i.path == from) {
                            i.path = to.clone();
                        }
                        if self.selected.as_ref() == Some(&from) {
                            self.selected = Some(to.clone());
                        }
                        if self.marked.remove(&from) {
                            self.marked.insert(to.clone());
                        }
                        if let Some(t) = self.thumbs.remove(&from) {
                            self.thumbs.insert(to.clone(), t);
                        }
                        crate::viewer::moved(self, &from, &to);
                        let edit = crate::editor::moved(&mut self.editor, &from, &to);
                        return Task::batch([edit, self.refresh_library()]);
                    }
                    Err(e) => {
                        self.toast(ToastKind::Error, "Could not rename", &e, None);
                        return self.refresh_library();
                    }
                }
            }
            Message::LibDragDown(path) => {
                self.lib_drag = Some(LibDrag { path, start: None, pos: iced::Point::ORIGIN, active: false, over: None, shown: Animation::new(false).duration(self.skin.ms(160)).easing(Easing::EaseOutCubic) });
            }
            Message::LibCursor(p) => {
                let now = self.now;
                if let Some(d) = &mut self.lib_drag {
                    let start = *d.start.get_or_insert(p);
                    d.pos = p;
                    // A few pixels of movement turn a press into a drag.
                    if !d.active && (p.x - start.x).hypot(p.y - start.y) > 6.0 {
                        d.active = true;
                        d.shown.go_mut(true, now);
                    }
                }
            }
            Message::LibOver(t) => {
                if let Some(d) = &mut self.lib_drag {
                    d.over = t;
                }
            }
            Message::LibRelease => {
                if let Some(d) = self.lib_drag.take()
                    && d.active
                {
                    self.drag_ended = Some(Instant::now());
                    if let Some(target) = d.over {
                        // Dragging one of several selected moves them all.
                        let paths: Vec<PathBuf> = if self.marked.len() > 1 && self.marked.contains(&d.path) { self.marked.iter().cloned().collect() } else { vec![d.path] };
                        let folder = match target {
                            DropTarget::Folder(f) => Some(f),
                            DropTarget::Unfiled => None,
                            // Onto Favourites: starred, wherever they are filed.
                            DropTarget::Favourites => {
                                let n = paths.len();
                                for item in self.library.iter_mut().filter(|i| paths.contains(&i.path)) {
                                    item.starred = true;
                                }
                                self.toast(ToastKind::Info, "Added to Favourites", &if n == 1 { "1 capture".to_string() } else { format!("{n} captures") }, None);
                                return self.library_op(move |db| {
                                    for p in &paths {
                                        library::set_starred(db, p, true).map_err(|e| e.to_string())?;
                                    }
                                    Ok(())
                                });
                            }
                        };
                        let n = paths.len();
                        let what = if n == 1 { "Moved".to_string() } else { format!("Moved {n} captures") };
                        let into = folder.clone().map(|f| format!("Into {f}")).unwrap_or_else(|| "Out of its folder".into());
                        self.toast(ToastKind::Info, &what, &into, None);
                        return self.library_op(move |db| {
                            for p in &paths {
                                library::set_folder(db, p, folder.as_deref()).map_err(|e| e.to_string())?;
                            }
                            Ok(())
                        });
                    }
                }
            }
            Message::MoveToFolder(path, folder) => {
                for item in self.library.iter_mut().filter(|i| i.path == path) {
                    item.folder = folder.clone();
                }
                return self.library_op(move |db| library::set_folder(db, &path, folder.as_deref()).map_err(|e| e.to_string()));
            }
            Message::NewFolderDraft(v) => match (v, self.new_folder.as_mut()) {
                (Some(name), Some(d)) => d.name = name.chars().take(60).collect(),
                (Some(name), None) => {
                    // A new folder gets the next swatch, so they differ.
                    let color = self.folders.len() % FOLDER_SWATCHES;
                    self.new_folder.open(FolderDraft { editing: None, name, color, emoji: String::new() }, self.skin);
                    return iced::widget::operation::focus(iced::widget::Id::new("folder-name"));
                }
                (None, _) => self.new_folder.close(self.skin),
            },
            Message::EditFolder(name) => {
                let look = self.folder_looks.get(&name).cloned().unwrap_or_default();
                let color = look.color.unwrap_or(self.folders.iter().position(|f| *f == name).unwrap_or(0) % FOLDER_SWATCHES);
                self.new_folder.open(FolderDraft { editing: Some(name.clone()), name, color, emoji: look.emoji }, self.skin);
            }
            Message::FolderColor(c) => {
                if let Some(d) = self.new_folder.as_mut() {
                    d.color = c % FOLDER_SWATCHES;
                }
            }
            Message::FolderEmoji(e) => {
                if let Some(d) = self.new_folder.as_mut() {
                    // One emoji (it may be several code points).
                    d.emoji = e.trim().chars().take(8).collect();
                }
            }
            Message::CreateFolder => {
                if let Some(d) = self.new_folder.take(self.skin).filter(|d| !d.name.trim().is_empty()) {
                    let name = d.name.trim().to_string();
                    let look = library::FolderLook { color: Some(d.color), emoji: d.emoji.clone() };
                    let old = d.editing.clone();
                    if self.library_folder.as_ref() == old.as_ref() || old.is_none() {
                        self.library_folder = Some(name.clone());
                    }
                    // A new folder opens, ready for captures dragged onto it.
                    let open = if old.is_none() && self.tab != Tab::Library { self.update(Message::SelectTab(Tab::Library)) } else { Task::none() };
                    if old.is_none() {
                        self.library_filter = LibraryFilter::All;
                    }
                    return Task::batch([
                        open,
                        self.library_op(move |db| {
                            match &old {
                                Some(o) => library::rename_folder(db, o, &name).map_err(|e| e.to_string())?,
                                None => library::add_folder(db, &name).map_err(|e| e.to_string())?,
                            }
                            library::set_folder_look(db, &name, &look).map_err(|e| e.to_string())
                        }),
                    ]);
                }
            }
            Message::DeleteFolder(name) => {
                self.confirm.open(Confirm::DeleteFolder(name), self.skin);
            }
            Message::TrashItem(path) => {
                // From a menu on one of several selected: all of them.
                let paths = if self.marked.len() > 1 && self.marked.contains(&path) { self.marked.iter().cloned().collect() } else { vec![path] };
                self.confirm.open(Confirm::Trash(paths), self.skin);
            }
            Message::Pic(m) => return crate::pictures::update(self, m),
            Message::ThumbReady(path, handle) => {
                self.thumbs_pending.remove(&path);
                if let Some(t) = self.arriving.get_mut(&path) {
                    *t = (*t).min(Instant::now());
                }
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
            // The file manager may take a moment to answer.
            Message::Reveal(path) => {
                std::thread::spawn(move || library::reveal(&path));
            }
            Message::OpenInEditor(path) => {
                // From the clip popup, it makes way for the editor.
                let close = if self.viewer.is_some() { crate::viewer::update(self, crate::viewer::ViewMsg::Close) } else { Task::none() };
                return Task::batch([close, crate::editor::update(self, crate::editor::EdMsg::Add(path))]);
            }
            Message::Ed(msg) => return crate::editor::update(self, msg),
            Message::FileDropped(path) => {
                if crate::editor::is_media(&path) {
                    return crate::editor::update(self, crate::editor::EdMsg::Picked(Ok(vec![path])));
                }
            }
            Message::KeyPressed(key, mods) => {
                use crate::editor::EdMsg;
                use iced::keyboard::{key::Named, Key};
                if let Some(cap) = self.key_capture.as_mut() {
                    cap.held = mods;
                    match key.as_ref() {
                        Key::Named(Named::Escape) if mods.is_empty() => self.key_capture.close(self.skin),
                        Key::Named(Named::Enter) if mods.is_empty() && cap.combo.is_some() => return self.update(Message::KeyCaptureSave),
                        // Modifiers on their own wait for the key that goes with them.
                        Key::Named(Named::Control | Named::Shift | Named::Alt | Named::Super | Named::Meta | Named::Hyper | Named::AltGraph) => {}
                        _ => match crate::hotkeys::keys::iced_key_name(&key) {
                            Some(name) => {
                                let mut parts: Vec<&str> = Vec::new();
                                if mods.control() {
                                    parts.push("Ctrl");
                                }
                                if mods.alt() {
                                    parts.push("Alt");
                                }
                                if mods.shift() {
                                    parts.push("Shift");
                                }
                                if mods.logo() {
                                    parts.push("Super");
                                }
                                parts.push(name);
                                let combo = parts.join("+");
                                let parsed = crate::hotkeys::keys::Combo::parse(&combo);
                                let target = cap.target;
                                let clash = crate::hotkeys::bindings(&self.config.hotkeys).into_iter().find(|(a, k)| {
                                    let mine = match target {
                                        KeyTarget::Action(t) => *a == t,
                                        KeyTarget::Extra(i) => self.config.hotkeys.extra_clips.get(i).is_some_and(|e| *a == Action::SaveClipFor(e.seconds.max(1))),
                                    };
                                    !mine && parsed.is_some() && crate::hotkeys::keys::Combo::parse(k) == parsed
                                });
                                cap.note = clash.map(|(a, _)| match a {
                                    Action::SaveClipFor(s) => format!("Already saves the last {s} s; saving moves it here."),
                                    a => format!("Already used for {}; saving moves it here.", action_label(a)),
                                });
                                cap.combo = Some(combo);
                            }
                            None => cap.note = Some("That key can't be used for a shortcut. Try a letter, number or F-key.".into()),
                        },
                    }
                    return Task::none();
                }
                // The clip popup: Esc closes (what is open in it first),
                // Space plays, the arrows step through the list.
                if self.viewer.is_some() && self.confirm.is_none() && self.menu.is_none() && self.choices.is_none() {
                    use crate::viewer::ViewMsg as V;
                    let v = self.viewer.as_ref().expect("checked");
                    let typing = v.edit.is_some();
                    let sheet = v.sheet.is_some();
                    let plain = !typing && !sheet;
                    let m = match key.as_ref() {
                        Key::Named(Named::Escape) if v.fullscreen => Some(V::Fullscreen(false)),
                        Key::Named(Named::Escape) if typing => Some(V::EditCancel),
                        Key::Named(Named::Escape) if sheet => Some(V::SheetClose),
                        Key::Named(Named::Escape) if v.tagging.is_some() => Some(V::Tagging(false)),
                        Key::Character("f") if plain && v.is_video() => Some(V::Fullscreen(!v.fullscreen)),
                        Key::Named(Named::Escape) if v.trim.is_some() => Some(V::TrimClose),
                        Key::Named(Named::Escape) => Some(V::Close),
                        Key::Named(Named::Space) if plain => Some(V::TogglePlay),
                        Key::Named(Named::ArrowLeft) if plain && v.trim.is_none() => Some(V::Step(-1)),
                        Key::Named(Named::ArrowRight) if plain && v.trim.is_none() => Some(V::Step(1)),
                        _ => None,
                    };
                    if let Some(m) = m {
                        return crate::viewer::update(self, m);
                    }
                    // (Its tooltip says so.)
                    if plain && v.trim.is_none() && matches!(key.as_ref(), Key::Named(Named::Delete)) {
                        let path = v.path.clone();
                        return self.update(Message::TrashItem(path));
                    }
                    return Task::none();
                }
                if matches!(key.as_ref(), Key::Named(Named::Escape)) && self.new_folder.is_some() {
                    self.new_folder.close(self.skin);
                    return Task::none();
                }
                if self.bulk.is_some() {
                    if matches!(key.as_ref(), Key::Named(Named::Escape)) {
                        self.bulk.close(self.skin);
                    }
                    return Task::none();
                }
                if self.editor.save.is_some() {
                    return match key.as_ref() {
                        Key::Named(Named::Escape) => crate::editor::update(self, EdMsg::SaveClose),
                        Key::Named(Named::Enter) => crate::editor::update(self, EdMsg::Export),
                        _ => Task::none(),
                    };
                }
                if matches!(key.as_ref(), Key::Named(Named::Escape)) && (self.renaming_track.is_some() || self.renaming_folder.is_some() || self.editor.renaming.is_some()) {
                    self.renaming_track = None;
                    self.renaming_folder = None;
                    self.editor.renaming = None;
                    return Task::none();
                }
                if matches!(key.as_ref(), Key::Named(Named::Escape)) && self.confirm.is_some() {
                    self.confirm.close(self.skin);
                    return Task::none();
                }
                if matches!(key.as_ref(), Key::Named(Named::Escape)) && (self.menu.is_some() || self.app_picker.is_some() || self.choices.is_some()) {
                    self.menu.close(self.skin);
                    self.choices.close(self.skin);
                    self.app_picker.close(self.skin);
                    return Task::none();
                }
                // A dialog is open: keys belong to it, not to the page behind.
                if self.confirm.is_some() || self.app_picker.is_some() || self.wizard.is_some() {
                    return Task::none();
                }
                // Shortcuts work in the window too, even when the desktop
                // offers no global ones.
                if let Some(action) = crate::hotkeys::match_in_window(&self.config.hotkeys, &key, mods) {
                    return self.fire_hotkey(action);
                }
                if let Some(m) = crate::views::overlay::key(self, &key, mods) {
                    return self.update(m);
                }
                // Anywhere: Ctrl 1-6 for the main pages.
                if mods.control()
                    && !mods.shift()
                    && let Key::Character(c) = key.as_ref()
                    && let Some(tab) = c.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| Tab::MAIN.get(i)) {
                        return self.update(Message::SelectTab(*tab));
                    }
                if self.tab.is_library() {
                    let msg = match (key.as_ref(), mods.control()) {
                        (Key::Character("a"), true) => Message::MarkAll,
                        (Key::Character("f"), true) => return iced::widget::operation::focus(crate::views::SEARCH_INPUT),
                        (Key::Character("z"), true) => Message::UndoTrash,
                        (Key::Named(Named::Escape), _) if self.selecting() => Message::ClearMarks,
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
                if self.tab == Tab::Settings {
                    return match (key.as_ref(), mods.control()) {
                        (Key::Character("f"), true) => iced::widget::operation::focus(crate::find::INPUT),
                        (Key::Named(Named::Escape), _) if !self.settings_search.is_empty() => self.update(Message::SettingsSearch(String::new())),
                        _ => Task::none(),
                    };
                }
                if self.tab != Tab::Editor {
                    return Task::none();
                }
                let msg = match (key.as_ref(), mods.control(), mods.shift()) {
                    (Key::Named(Named::Space), _, _) | (Key::Character("k"), false, false) => EdMsg::TogglePlay,
                    (Key::Character("j"), false, false) => EdMsg::SeekBy(-1.0),
                    (Key::Character("l"), false, false) => EdMsg::SeekBy(1.0),
                    (Key::Character(","), false, _) => EdMsg::Step(-1.0),
                    (Key::Character("."), false, _) => EdMsg::Step(1.0),
                    (Key::Character("0"), false, _) => EdMsg::Zoom(1.0),
                    (Key::Character("s"), true, _) => EdMsg::SaveOpen,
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
                    (Key::Character("m"), false, false) => EdMsg::MuteKey,
                    (Key::Character("t"), false, false) => EdMsg::AddText,
                    (Key::Character("m" | "M"), false, true) => EdMsg::SoloKey,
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
                // Its kind's page, so it is in the list.
                let tab = self.library.iter().find(|i| i.path == path).map(|i| Tab::for_kind(i.kind)).unwrap_or(Tab::Clips);
                self.library_search.clear();
                let task = self.update(Message::SelectTab(tab));
                self.select(Some(path.clone()));
                return Task::batch([task, crate::viewer::open(self, path)]);
            }
            Message::Convert(path, target, to) => {
                if self.converting.contains_key(&path) {
                    return Task::none();
                }
                let cancel = Arc::new(AtomicBool::new(false));
                self.converting.insert(path.clone(), Converting { progress: 0.0, cancel: cancel.clone() });
                let config = self.config.clone();
                let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
                let input = path.clone();
                let started = std::thread::Builder::new().name("cinder-convert".into()).spawn(move || {
                    let ours = to.is_none();
                    let res = (|| {
                        let out = match to {
                            Some(mut to) if to.extension().is_none() => {
                                // Not the name that was asked about.
                                to.set_extension(target.extension());
                                if to.exists() {
                                    return Err(format!("{} already exists.", library::file_name(&to)));
                                }
                                to
                            }
                            Some(to) => to,
                            None => {
                                let suffix = match target {
                                    ConvertTarget::Mp4Share => Some("share"),
                                    _ if input.extension().and_then(|e| e.to_str()) == Some(target.extension()) => Some("converted"),
                                    _ => None,
                                };
                                library::sibling_path(&input, suffix, target.extension())
                            }
                        };
                        let mut last = -1.0;
                        mux::convert_watched(&input, &out, target, &cancel, &mut |p| {
                            if p - last >= 0.01 {
                                last = p;
                                let _ = tx.try_send(Message::ConvertProgress(input.clone(), p));
                            }
                        })
                        .map_err(|e| e.to_string())?;
                        if ours && let Ok(mut db) = library::open_db(&library::db_path()) {
                            // It goes by the same title, tags and folder.
                            let _ = library::carry_over(&mut db, &config, &input, &out);
                        }
                        Ok(out)
                    })();
                    let _ = tx.blocking_send(Message::Converted(input, ours, res));
                });
                if let Err(e) = started {
                    return self.update(Message::Converted(path, true, Err(e.to_string())));
                }
                return Task::run(iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) }), |m| m);
            }
            Message::ConvertProgress(path, p) => {
                if let Some(c) = self.converting.get_mut(&path) {
                    c.progress = p;
                }
            }
            Message::ConvertCancel(path) => {
                if let Some(c) = self.converting.get(&path) {
                    c.cancel.store(true, Ordering::Relaxed);
                }
            }
            Message::Converted(input, ours, res) => {
                self.converting.remove(&input);
                match res {
                    Ok(out) => {
                        self.toast(ToastKind::Clip, if ours { "Converted to a new clip" } else { "Converted clip saved" }, &library::file_name(&out), Some(out));
                        // Its popup has nothing left to show.
                        let waiting = self.viewer.as_ref().is_some_and(|v| v.path == input && matches!(v.sheet.as_ref(), Some(crate::viewer::Sheet::Convert { .. })));
                        let close = if waiting { crate::viewer::update(self, crate::viewer::ViewMsg::SheetClose) } else { Task::none() };
                        return Task::batch([close, self.refresh_library()]);
                    }
                    Err(e) if e == mux::CANCELLED => {}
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
                self.menu.open(crate::views::menu::ContextMenu { target, at }, self.skin);
            }
            Message::CloseMenu => {
                self.menu.close(self.skin);
                self.choices.close(self.skin);
            }
            Message::OpenChoices(c) => {
                self.choices.open(c, self.skin);
            }
            Message::ChoicePick(m) => {
                self.choices.close(self.skin);
                return self.update(*m);
            }
            Message::Batch(msgs) => {
                let tasks: Vec<Task<Message>> = msgs.into_iter().map(|m| self.update(m)).collect();
                return Task::batch(tasks);
            }
            Message::MenuPick(msg) => {
                self.menu.close(self.skin);
                return self.update(*msg);
            }
            Message::StartRename(path) => return crate::viewer::update(self, crate::viewer::ViewMsg::OpenWith(path, crate::viewer::Pane::Rename)),
            Message::CopyPath(path) => {
                self.toast(ToastKind::Info, "Path copied", &library::file_name(&path), None);
                return iced::clipboard::write(path.to_string_lossy().into_owned());
            }
            Message::ReselectScreen => self.send(Command::ReselectSource),
            Message::OpenGamesSettings => {
                self.settings_page = SettingsPage::Games;
                return self.update(Message::SelectTab(Tab::Settings));
            }
            Message::OpenOverlaySettings => {
                self.settings_page = SettingsPage::Overlay;
                return self.update(Message::SelectTab(Tab::Settings));
            }
            Message::OpenHotkeySettings => {
                self.settings_page = SettingsPage::Hotkeys;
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
            Message::OpenAppPicker(target) => {
                // Games are usually running when you add them; apps to keep
                // private usually aren't.
                let source = target.default_source();
                self.app_picker.open(AppPicker { target, source, ..AppPicker::default() }, self.skin);
                return Task::batch([
                    Task::perform(blocking(|| Ok(cinder_engine::games::running_apps())), |r| Message::RunningApps(r.unwrap_or_default())),
                    Task::perform(blocking(|| Ok(cinder_engine::games::installed_apps())), |r| Message::InstalledApps(r.unwrap_or_default())),
                ]);
            }
            Message::PickerSource(source) => {
                if let Some(p) = self.app_picker.as_mut() {
                    p.source = source;
                }
                self.kick(Anim::PickerList, 160);
            }
            Message::RunningApps(apps) => {
                if let Some(p) = self.app_picker.as_mut() {
                    p.apps = Some(apps);
                }
            }
            Message::InstalledApps(apps) => {
                if let Some(p) = self.app_picker.as_mut() {
                    p.installed = Some(apps);
                }
            }
            Message::BlockApp(name, matcher) => {
                let m = matcher.trim().to_owned();
                if m.is_empty() {
                    return Task::none();
                }
                if self.config.capture.blocked_apps.iter().any(|b| b.eq_ignore_ascii_case(&m)) {
                    self.toast(ToastKind::Info, "Already never recorded", &name, None);
                    return Task::none();
                }
                self.toast(ToastKind::Info, "Never recorded from now on", &name, None);
                return self.update(edit(move |c| c.capture.blocked_apps.push(m.clone())));
            }
            Message::AppPickerSearch(q) => {
                if let Some(p) = self.app_picker.as_mut() {
                    p.search = q;
                }
            }
            Message::CloseAppPicker => self.app_picker.close(self.skin),
            Message::OverlaySelect(i) => self.overlay_selected = i,
            Message::OverlayWidget(i, w) => {
                if let Some(x) = self.config.overlay.widgets.get_mut(i) {
                    *x = w;
                }
            }
            Message::OverlaySaved => self.save_config(),
            Message::OverlayAdd(kind) => {
                if self.config.overlay.widgets.iter().any(|w| w.kind == kind) {
                    return Task::none();
                }
                let n = self.config.overlay.widgets.len();
                let w = crate::views::overlay::new_widget(&self.config.overlay.widgets, kind);
                self.overlay_selected = Some(n);
                return self.update(edit(move |c| c.overlay.widgets.push(w.clone())));
            }
            Message::OverlayRemove(i) => {
                self.overlay_selected = None;
                return self.update(edit(move |c| {
                    if i < c.overlay.widgets.len() {
                        c.overlay.widgets.remove(i);
                    }
                }));
            }
            Message::MuteGame(name, mute) => {
                return self.update(edit(move |c| {
                    c.audio.muted_games.retain(|g| !g.eq_ignore_ascii_case(&name));
                    if mute {
                        c.audio.muted_games.push(name.clone());
                    }
                }));
            }
            Message::Unlist(target, m) => {
                return self.update(edit(move |c| {
                    let out = |l: &mut Vec<String>| l.retain(|x| !x.trim().eq_ignore_ascii_case(m.trim()));
                    match target {
                    PickerTarget::Blocklist => out(&mut c.capture.blocked_apps),
                    PickerTarget::Excluded => out(&mut c.games.excluded),
                    PickerTarget::AppTrack | PickerTarget::TrackOrGame => out(&mut c.audio.app_tracks),
                    PickerTarget::Game | PickerTarget::RuleMatch(_) => {}
                    }
                }));
            }
            Message::PickedApp(target, name, matcher) => return self.picked_app(target, name, matcher),
            Message::AddGameRule(name, matcher) => {
                self.app_picker.close(self.skin);
                let m = matcher.trim().to_ascii_lowercase();
                if m.is_empty() {
                    return Task::none();
                }
                // Adding it is a change of mind about leaving it out.
                let back = self.config.games.excludes(&m) || self.config.games.excludes(&name);
                if back {
                    let (n, m) = (name.trim().to_lowercase(), m.clone());
                    let _ = self.update(edit(move |c| c.games.excluded.retain(|e| ![n.as_str(), m.as_str()].contains(&e.trim().to_lowercase().as_str()))));
                }
                if self.config.games.rules.iter().any(|r| r.matcher.eq_ignore_ascii_case(&m)) {
                    if back {
                        self.toast(ToastKind::Info, "A game again", &name, None);
                        return Task::none();
                    }
                    self.toast(ToastKind::Info, "Already in your games", &name, None);
                    return Task::none();
                }
                let rule = cinder_core::config::GameRule { name: name.clone(), matcher: m, action: self.config.games.default_action };
                self.toast(ToastKind::Info, "Game added", &name, None);
                return self.update(edit(move |c| c.games.rules.push(rule.clone())));
            }

            Message::View(m) => return crate::viewer::update(self, m),
            Message::Link(m) => return crate::links::update(self, m),
            Message::PlayFromNotification(path) => {
                // Wayland doesn't let an app raise its own window, so one
                // that is already open asks for attention as well.
                let ask = match self.window {
                    Some(id) => window::request_user_attention(id, Some(window::UserAttention::Informational)),
                    None => Task::none(),
                };
                let window = self.open_window();
                if !path.exists() {
                    self.toast(ToastKind::Error, "Could not play the clip", "It was moved or deleted.", None);
                    return Task::batch([window, ask]);
                }
                crate::editor::pause(&mut self.editor);
                let play = crate::viewer::update(self, crate::viewer::ViewMsg::OpenWith(path, crate::viewer::Pane::Play));
                return Task::batch([window, ask, play]);
            }
            Message::WizardStep(i) => {
                self.wizard_dir = if self.wizard.as_ref().is_some_and(|w| i < *w) { -1.0 } else { 1.0 };
                self.kick(Anim::WizardStep, 320);
                self.drawers.remove(&Drawer::Setup);
                self.wizard.open(i.min(crate::views::wizard::STEPS - 1), self.skin);
                if crate::views::wizard::step_needs_inputs(i) && self.inputs.is_none() {
                    return self.update(Message::RefreshInputs);
                }
            }
            Message::WizardResetStep(step) => {
                let d = Config::default();
                let what = crate::views::wizard::STEP_NAMES.get(step).copied().unwrap_or("This step");
                self.toast(ToastKind::Info, "Back to the defaults", what, None);
                self.kick(Anim::WizardStep, 220);
                return self.update(edit(move |c| crate::views::wizard::reset_step(c, &d, step)));
            }
            Message::WizardClose => {
                self.wizard.close(self.skin);
                if !self.config.general.setup_done {
                    return self.update(edit(|c| c.general.setup_done = true));
                }
            }
            Message::RunSetup => {
                self.confirm.open(Confirm::ResetAndRunSetup, self.skin);
            }
            Message::CancelConfirm => self.confirm.close(self.skin),
            Message::ResetAndRunSetup => {
                self.confirm.close(self.skin);
                // Back to the defaults, keeping only what isn't a choice:
                // the screen the desktop already shared and update bookkeeping.
                let reset = edit(|c| {
                    let token = c.capture.portal_restore_token.take();
                    let updates = c.updates.clone();
                    *c = Config::default();
                    c.capture.portal_restore_token = token;
                    c.updates.last_checked = updates.last_checked;
                    c.updates.skipped_version = updates.skipped_version;
                    c.general.setup_done = false;
                });
                self.toast(ToastKind::Info, "Settings reset", "Everything is back to its defaults. Setup starts now.", None);
                return Task::batch([self.update(reset), self.update(Message::WizardStep(0))]);
            }
            Message::CheckUpdates(manual) => {
                if self.update == crate::update::UpdateState::Checking {
                    return Task::none();
                }
                self.update = crate::update::UpdateState::Checking;
                return Task::perform(blocking(crate::update::check), move |r| Message::UpdateChecked(manual, r));
            }
            Message::UpdateChecked(manual, res) => {
                use crate::update::UpdateState;
                self.config.updates.last_checked = chrono::Utc::now().timestamp();
                self.save_config();
                self.update = match res {
                    Ok(Some(release)) => {
                        let skipped = release.version == self.config.updates.skipped_version;
                        if manual || !skipped {
                            let body = format!("Cinder {} is out (you have {}). See About for what's new.", release.version, crate::update::VERSION);
                            self.toast(ToastKind::Info, "Update available", &body, None);
                            if self.window.is_none() && !manual {
                                crate::notify::send("Cinder update available".into(), body, crate::notify::About::Nothing);
                            }
                        }
                        UpdateState::Available(release)
                    }
                    Ok(None) => {
                        if manual {
                            self.toast(ToastKind::Info, "You're up to date", &format!("Cinder {} is the newest release.", crate::update::VERSION), None);
                        }
                        UpdateState::UpToDate
                    }
                    Err(e) => {
                        if manual {
                            self.toast(ToastKind::Error, "Couldn't check for updates", &e, None);
                        }
                        UpdateState::Failed(e)
                    }
                };
            }
            Message::SkipUpdate => {
                if let crate::update::UpdateState::Available(r) = &self.update {
                    let v = r.version.clone();
                    self.update = crate::update::UpdateState::Idle;
                    return self.update(edit(move |c| c.updates.skipped_version = v.clone()));
                }
            }
            Message::OpenUrl(url) => crate::update::open_url(&url),
            Message::PickSaveSound => return Task::perform(pick_sound(), Message::SaveSoundPicked),
            Message::SaveSoundPicked(Ok(Some(path))) => {
                return Task::perform(blocking(move || import_sound(&path)), Message::SaveSoundImported);
            }
            Message::SaveSoundPicked(Ok(None)) => {}
            Message::SaveSoundPicked(Err(e)) => self.toast(ToastKind::Error, "Could not open the file picker", &e, None),
            Message::SaveSoundImported(Ok(path)) => {
                self.toast(ToastKind::Info, "Save sound set", &library::file_name(&path), None);
                let task = self.update(edit(move |c| {
                    c.feedback.sound_file = Some(path.clone());
                    c.feedback.sound = true;
                }));
                self.play_cue(cinder_engine::media::preview_audio::Cue::Saved);
                return task;
            }
            Message::SaveSoundImported(Err(e)) => self.toast(ToastKind::Error, "Can't use that sound", &e, None),
            Message::TestSaveSound => self.play_cue(cinder_engine::media::preview_audio::Cue::Saved),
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
        // Keys pressed in the shortcut popup are being chosen, not used.
        if self.key_capture.is_some() {
            return Task::none();
        }
        let now = Instant::now();
        if self.last_hotkey.get(&action).is_some_and(|t| now.duration_since(*t) < Duration::from_millis(350)) {
            return Task::none();
        }
        self.last_hotkey.insert(action, now);
        if !self.config.hotkeys.is_on(action) {
            return Task::none();
        }
        // Exactly what the in-app buttons do.
        self.run(action)
    }

    /// Tell the engine whether (and how big) to send preview frames: only
    /// while the Home preview is actually on screen.
    fn sync_preview(&mut self) {
        // No page shows the live preview at the moment (Home lists clips
        // instead), so the engine never spends time scaling frames for it.
        const SHOWN: bool = false;
        let want = (SHOWN && self.window.is_some() && self.tab == Tab::Home).then(|| {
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
            Action::SaveClipFor(secs) => self.send(Command::SaveClipFor(secs)),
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

    /// Put a new capture in the Library at once, with the game it came from;
    /// then look at the folders and the storage rules, which takes longer.
    fn index_capture(&self, path: PathBuf, game: Option<String>) -> Task<Message> {
        let config = self.config.clone();
        self.library_op(move |db| library::add_capture(db, &config, &path, game.as_deref()).map_err(|e| e.to_string())).chain(self.refresh_library())
    }

    /// How far a capture new in the list has come in, 0 to 1.
    pub fn arrived(&self, path: &std::path::Path) -> f32 {
        self.arriving.get(path).map_or(1.0, |at| {
            let x = (self.now.saturating_duration_since(*at).as_secs_f32() / ARRIVE.as_secs_f32()).min(1.0);
            1.0 - (1.0 - x).powi(3)
        })
    }

    /// Whether a save gets a desktop notification.
    fn notify_saves(&self) -> bool {
        match self.config.feedback.notify {
            cinder_core::config::NotifyWhen::Always => true,
            cinder_core::config::NotifyWhen::WhenHidden => self.window.is_none(),
            cinder_core::config::NotifyWhen::Never => false,
        }
    }

    /// An app was picked in the app picker (or a route was chosen for one).
    fn picked_app(&mut self, target: PickerTarget, name: String, matcher: String) -> Task<Message> {
        let m = matcher.trim().to_ascii_lowercase();
        if m.is_empty() {
            return Task::none();
        }
        let later = if self.status.recording == cinder_engine::RecordingState::Idle { "" } else { " from the next recording" };
        match target {
            PickerTarget::Game => self.update(Message::AddGameRule(name, matcher)),
            PickerTarget::Blocklist => self.update(Message::Batch(vec![Message::BlockApp(name, matcher), Message::CloseAppPicker])),
            PickerTarget::Excluded => self.update(Message::ExcludeGame(name, matcher)),
            PickerTarget::RuleMatch(i) => {
                self.app_picker.close(self.skin);
                self.update(edit(move |c| {
                    if let Some(r) = c.games.rules.get_mut(i) {
                        r.matcher = m.clone();
                    }
                }))
            }
            // Setup's audio step: the row's Track button (its Game button
            // sends `Game`).
            PickerTarget::TrackOrGame => self.picked_app(PickerTarget::AppTrack, name, matcher),
            PickerTarget::AppTrack => {
                self.app_picker.close(self.skin);
                if self.config.audio.app_track_list().len() >= cinder_core::config::Audio::MAX_APP_TRACKS && !target.contains(&self.config, &m) {
                    self.toast(ToastKind::Error, "Too many app tracks", &format!("Up to {} apps can have a track of their own.", cinder_core::config::Audio::MAX_APP_TRACKS), None);
                    return Task::none();
                }
                self.toast(ToastKind::Info, &format!("{name} gets its own track"), &format!("Its sound moves off the Game track{later}."), None);
                self.update(edit(move |c| {
                    if !c.audio.app_tracks.iter().any(|x| x.trim().eq_ignore_ascii_case(&m)) {
                        c.audio.app_tracks.push(m.clone());
                    }
                    c.audio.app_tracks_enabled = true;
                }))
            }
        }
    }

    /// Write the keys of a file just saved, when the overlay is on.
    fn save_keys(&self, path: &std::path::Path, started: std::time::SystemTime, duration: Duration) {
        if self.keylog.is_some() {
            crate::keylog::save_for(path, started, duration);
        }
    }

    /// Start or stop noting keys to match the overlay setting, and keep it
    /// paused whenever capture is.
    fn sync_keylog(&mut self) {
        let want = self.config.overlay.enabled;
        if want && self.keylog.is_none() {
            self.keylog = Some(crate::keylog::start());
            // The same permission as reading shortcuts from the keyboard.
            self.key_access = match crate::hotkeys::evdev::probe_permission() {
                crate::hotkeys::BackendState::NeedsPermission(hint) => Some(hint),
                crate::hotkeys::BackendState::Unavailable(why) => Some(format!("Keys can't be read: {why}.")),
                _ => None,
            };
        } else if !want {
            self.keylog = None;
        }
        crate::keylog::set_keep(self.config.capture.replay_seconds.max(60));
        crate::keylog::set_paused(self.status.capture_paused.is_some());
    }

    fn play_cue(&self, cue: cinder_engine::media::preview_audio::Cue) {
        let f = &self.config.feedback;
        cinder_engine::media::preview_audio::play_cue(cue, f.sound_file.clone(), f.sound_volume);
    }

    fn on_engine(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Status(s) => {
                self.status = s;
                self.status_seen = true;
                self.sync_keylog();
                self.publish_tray();
            }
            Event::Levels(levels) => {
                self.meters.resize_with(levels.tracks.len(), Meter::default);
                for (m, l) in self.meters.iter_mut().zip(levels.tracks) {
                    m.feed(l);
                }
                self.mic_meter.feed(levels.mic_input);
                // Nothing lets them fall while they are out of sight.
                if !self.shows_meters() {
                    self.meters.iter_mut().chain([&mut self.mic_meter]).for_each(|m| *m = Meter::default());
                }
            }
            Event::Playing(apps) => self.playing = apps,
            Event::ClipSaving { path } => {
                self.toast(ToastKind::Clip, "Saving clip…", "Writing it to your Library", None);
                if let Some(t) = self.toasts.last_mut().filter(|_| self.window.is_some()) {
                    t.busy = Some(path.clone());
                }
                if self.notify_saves() {
                    crate::notify::saving(path);
                }
            }
            Event::ClipFailed { path, error } => {
                if self.notify_saves() {
                    let (title, body) = crate::advice::explain(crate::advice::VAGUE, &error);
                    crate::notify::send_for(&path, title, body, crate::notify::About::Nothing);
                }
                self.settle_toast(&path, ToastKind::Error, crate::advice::VAGUE, &error, None);
            }
            Event::CopyMade { .. } => return self.refresh_library(),
            Event::ClipSaved { path, duration, bytes, game, buffer_cleared, started } => {
                self.save_keys(&path, started, duration);
                let mut body = format!("{:.0}s, {}", duration.as_secs_f32(), library::human_bytes(bytes));
                if let Some(g) = game.as_ref().filter(|_| self.config.storage.per_game_folders) {
                    body.push_str(&format!(" · in {g}"));
                }
                if buffer_cleared {
                    body.push_str(" · buffer cleared");
                }
                self.settle_toast(&path, ToastKind::Clip, "Clip saved", &body, Some(path.clone()));
                if self.config.feedback.sound {
                    self.play_cue(cinder_engine::media::preview_audio::Cue::Saved);
                }
                if self.notify_saves() {
                    let about = crate::notify::About::Clip { path: path.clone(), limit: self.config.storage.share_limit_bytes() };
                    crate::notify::send_for(&path, "Clip saved".into(), format!("{}\n{body}", library::file_name(&path)), about);
                }
                return self.index_capture(path, game);
            }
            Event::Preview(frame) => {
                if self.preview_sent.is_some() {
                    self.preview = Some(frame);
                }
            }
            Event::Deferred(msg) => self.toast(ToastKind::Info, "Saved for later", &msg, None),
            Event::RecordingSaved { path, duration, auto_session, game, started, .. } => {
                self.save_keys(&path, started, duration);
                let title = if auto_session { "Session saved" } else { "Recording saved" };
                let body = format!("{} long", fmt_duration(duration));
                self.toast(ToastKind::Recording, title, &body, Some(path.clone()));
                if self.notify_saves() {
                    crate::notify::send(title.into(), format!("{}\n{body}", library::file_name(&path)), crate::notify::About::Recording(path.clone()));
                }
                return self.index_capture(path, game);
            }
            Event::Recovered { path, duration, session, clip, game, .. } => {
                let what = if clip { "clip" } else if session { "session" } else { "recording" };
                let title = format!("Recovered a {what}");
                let body = format!("Cinder stopped while saving it. {} was kept.", fmt_duration(duration));
                self.toast(ToastKind::Recording, &title, &body, Some(path.clone()));
                // Shown even with save notifications off: it's news.
                crate::notify::send(title, format!("{}\n{body}", library::file_name(&path)), crate::notify::About::Recording(path.clone()));
                return self.index_capture(path, game);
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
            Event::Error(e) => self.toast(ToastKind::Error, crate::advice::VAGUE, &e, None),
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
            Subscription::run(crate::notify::worker),
            crate::links::subscription(),
            Subscription::run_with(self.hotkeys_live.clone(), crate::hotkeys::worker).map(Message::Hotkey),
            window::close_requests().map(Message::WindowCloseRequested),
            window::close_events().map(Message::WindowClosed),
            window::resize_events().map(|(_, size)| Message::WindowResized(size)),
            window::events().filter_map(|(_, e)| match e {
                window::Event::FileDropped(path) => Some(Message::FileDropped(path)),
                window::Event::Rescaled(s) => Some(Message::ScaleFactor(s)),
                window::Event::Unfocused => Some(Message::Pic(crate::pictures::PicMsg::Away)),
                // Back from a terminal, perhaps from installing it.
                window::Event::Focused => Some(Message::Link(crate::links::LinkMsg::Recheck)),
                _ => None,
            }),
            iced::keyboard::listen().filter_map(|e| match e {
                iced::keyboard::Event::KeyPressed { key, modifiers, repeat: false, .. } => Some(Message::KeyPressed(key, modifiers)),
                iced::keyboard::Event::ModifiersChanged(m) => Some(Message::Modifiers(m)),
                _ => None,
            }),
        ];
        // Age rules ("remove clips after 30 days") also have to fire while
        // Cinder sits in the tray for days without saving anything.
        let rules = &self.config.storage.cleanup;
        if rules.delete_clips_older_than_days.is_some() || rules.delete_sessions_older_than_days.is_some() {
            subs.push(iced::time::every(std::time::Duration::from_secs(6 * 3600)).map(|_| Message::RefreshLibrary));
        }
        // The Editor's decoder thread exists only while the Editor is on
        // screen; leaving the tab ends it and frees its memory.
        if self.tab == Tab::Editor && self.window.is_some() {
            subs.push(crate::editor::previewer_subscription(self));
        }
        // While a capture may be dragged: follow the mouse.
        if self.lib_drag.is_some() {
            subs.push(iced::event::listen_with(|e, _, _| match e {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::LibCursor(position)),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::LibRelease),
                _ => None,
            }));
        }
        subs.push(crate::viewer::subscription(self));
        // Resizing the Editor's side panel: follow the mouse.
        if self.editor.panel_drag.is_some() {
            subs.push(iced::event::listen_with(|e, _, _| match e {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::Ed(crate::editor::EdMsg::PanelMove(position.x))),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => Some(Message::Ed(crate::editor::EdMsg::PanelRelease)),
                _ => None,
            }));
        }
        // Frames only while something moves: zero idle cost.
        if self.is_animating() {
            subs.push(window::frames().map(Message::Frame));
        } else if self.pulses() {
            subs.push(iced::time::every(Duration::from_millis(100)).map(Message::Pulse));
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

/// Whether a page's captures can be made: false while the shortcuts for them
/// are off, and its place in the sidebar is greyed out.
pub fn tab_on(c: &Config, tab: Tab) -> bool {
    match tab {
        Tab::Sessions => c.hotkeys.is_on(Action::ToggleRecording),
        Tab::Screenshots => c.hotkeys.is_on(Action::Screenshot) || c.hotkeys.is_on(Action::ScreenshotRegion),
        _ => true,
    }
}

/// Which shortcut the key-capture popup is changing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTarget {
    Action(Action),
    /// An extra clip key, by position.
    Extra(usize),
}

impl KeyTarget {
    pub fn is_on(self, c: &Config) -> bool {
        match self {
            KeyTarget::Action(a) => c.hotkeys.is_on(a),
            KeyTarget::Extra(i) => c.hotkeys.extra_clips.get(i).is_some_and(|k| !k.off),
        }
    }

    pub fn set_on(self, c: &mut Config, on: bool) {
        match self {
            KeyTarget::Action(a) => c.hotkeys.set_on(a, on),
            KeyTarget::Extra(i) => {
                if let Some(k) = c.hotkeys.extra_clips.get_mut(i) {
                    k.off = !on;
                }
            }
        }
    }

    /// The shortcut's name, as Settings shows it.
    pub fn label(self, c: &Config) -> String {
        match self {
            KeyTarget::Action(a) => action_label(a).to_string(),
            KeyTarget::Extra(i) => c.hotkeys.extra_clips.get(i).map(|k| format!("Save the last {} s", k.seconds)).unwrap_or_else(|| "Extra clip key".into()),
        }
    }

    pub fn get(self, c: &Config) -> String {
        let h = &c.hotkeys;
        match self {
            KeyTarget::Action(Action::SaveClip) => h.save_clip.clone(),
            KeyTarget::Action(Action::ToggleRecording) => h.toggle_recording.clone(),
            KeyTarget::Action(Action::TogglePause) => h.pause_recording.clone(),
            KeyTarget::Action(Action::Screenshot) => h.screenshot.clone(),
            KeyTarget::Action(Action::ScreenshotRegion) => h.screenshot_region.clone(),
            KeyTarget::Action(Action::ToggleMic) => h.toggle_mic.clone(),
            KeyTarget::Action(_) => String::new(),
            KeyTarget::Extra(i) => h.extra_clips.get(i).map(|k| k.keys.clone()).unwrap_or_default(),
        }
    }

    pub fn set(self, c: &mut Config, v: String) {
        let h = &mut c.hotkeys;
        match self {
            KeyTarget::Action(Action::SaveClip) => h.save_clip = v,
            KeyTarget::Action(Action::ToggleRecording) => h.toggle_recording = v,
            KeyTarget::Action(Action::TogglePause) => h.pause_recording = v,
            KeyTarget::Action(Action::Screenshot) => h.screenshot = v,
            KeyTarget::Action(Action::ScreenshotRegion) => h.screenshot_region = v,
            KeyTarget::Action(Action::ToggleMic) => h.toggle_mic = v,
            KeyTarget::Action(_) => {}
            KeyTarget::Extra(i) => {
                if let Some(k) = h.extra_clips.get_mut(i) {
                    k.keys = v;
                }
            }
        }
    }
}

/// The plain name of a shortcut's action.
pub fn action_label(a: Action) -> &'static str {
    match a {
        Action::SaveClip => "Save clip",
        Action::ToggleRecording => "Start / stop recording",
        Action::TogglePause => "Pause / resume recording",
        Action::Screenshot => "Screenshot",
        Action::ScreenshotRegion => "Screenshot a region",
        Action::ToggleMic => "Mute / unmute mic",
        _ => "Shortcut",
    }
}

/// The open "press the new keys" popup.
#[derive(Debug, Clone)]
pub struct KeyCapture {
    pub target: KeyTarget,
    /// Modifiers held right now (shown while waiting for the key).
    pub held: iced::keyboard::Modifiers,
    /// The finished combination, e.g. "Ctrl+Shift+F10".
    pub combo: Option<String>,
    /// Why the last key was not taken, or what the combination clashes with.
    pub note: Option<String>,
}

/// A question the app asks before doing something hard to undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// Run setup again, resetting every setting first.
    ResetAndRunSetup,
    /// Move these captures to the trash.
    Trash(Vec<PathBuf>),
    /// Delete a folder (its captures stay).
    DeleteFolder(String),
    /// Empty the Editor's timeline.
    ClearEdit,
    /// The window's close button: tray or quit?
    Close(window::Id),
}

/// Things that animate in when they appear (see [`Cinder::kick`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Anim {
    PickerList,
    /// The loading screen giving way to the app.
    Boot,
    /// The clip popup's trim pane appearing.
    ViewerPane,
    /// The Library's list after a tab, folder or layout change.
    LibraryView,
    WizardStep,
    EditorPanel,
    /// The Editor back at adding clips, after Clear.
    EditorCleared,
    /// Share's file for chats: asked for, being made, there.
    ShareStep,
    /// The Save popup, another place picked.
    SavePlace,
    SettingsPage,
}

/// Where a dragged capture can go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropTarget {
    Folder(String),
    /// Favourites: dropping stars the capture.
    Favourites,
    /// Out of any folder.
    Unfiled,
}

/// A capture being dragged in the Library.
#[derive(Debug, Clone)]
pub struct LibDrag {
    pub path: PathBuf,
    /// Where the cursor was when it first moved.
    pub start: Option<iced::Point>,
    pub pos: iced::Point,
    /// Moved far enough to be a drag (not a click).
    pub active: bool,
    pub over: Option<DropTarget>,
    /// The floating thumbnail fading in.
    pub shown: Animation<bool>,
}

/// What a picked app is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerTarget {
    /// A game rule (Settings > Games).
    #[default]
    Game,
    /// "Never record these apps" (Settings > Capture > Privacy).
    Blocklist,
    /// Apps that are not games (Settings > Games).
    Excluded,
    /// An app that gets its own audio track (Audio).
    AppTrack,
    /// What game rule `n` matches (Settings > Games).
    RuleMatch(usize),
    /// Setup's audio step: each app goes on a track of its own or is a game.
    TrackOrGame,
}

impl PickerTarget {
    /// Audio lists match what PipeWire reports, so they start on the apps
    /// playing sound; games are usually running; apps to keep private
    /// usually aren't.
    pub fn default_source(self) -> PickerSource {
        match self {
            PickerTarget::AppTrack | PickerTarget::TrackOrGame => PickerSource::Playing,
            PickerTarget::Game | PickerTarget::Excluded | PickerTarget::RuleMatch(_) => PickerSource::Running,
            PickerTarget::Blocklist => PickerSource::Installed,
        }
    }

    pub fn is_audio(self) -> bool {
        self.default_source() == PickerSource::Playing
    }

    /// Dialog title and the button on each row.
    pub fn title_and_verb(self) -> (&'static str, &'static str) {
        match self {
            PickerTarget::Game => ("Add a game", "Add"),
            PickerTarget::Blocklist => ("Never record an app", "Block"),
            PickerTarget::Excluded => ("Exclude an app", "Exclude"),
            PickerTarget::AppTrack => ("Give an app its own track", "Add"),
            PickerTarget::RuleMatch(_) => ("Which app is this game?", "Use"),
            PickerTarget::TrackOrGame => ("Add an app", "Track"),
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            PickerTarget::Game => "Picks the right name for Steam, Proton, Flatpak and native games, so you never have to type window classes or ids.",
            PickerTarget::Excluded => "It is never taken for a game: no folder, no session, no game sound. To keep it out of your clips altogether, use Settings › Capture › Never record these apps.",
            PickerTarget::Blocklist => "While a blocked app is in front, capture pauses and its sound is never recorded.",
            PickerTarget::AppTrack => "Its sound moves off the Game track onto a track of its own, so you can turn it down or cut it in the Editor.",
            PickerTarget::RuleMatch(_) => "The game is recognised by this app from now on.",
            PickerTarget::TrackOrGame => "Track: its sound gets a track of its own, to turn down or cut later. Game: it is treated as a game, and its sound joins the Game track.",
        }
    }

    /// The badge shown on apps already on the list.
    pub fn done_badge(self) -> &'static str {
        match self {
            PickerTarget::Game | PickerTarget::AppTrack | PickerTarget::TrackOrGame => "ADDED",
            PickerTarget::Blocklist => "BLOCKED",
            PickerTarget::Excluded => "EXCLUDED",
            PickerTarget::RuleMatch(_) => "CURRENT",
        }
    }

    /// Whether `matcher` is already on this target's list.
    pub fn contains(self, c: &Config, matcher: &str) -> bool {
        let has = |l: &[String]| l.iter().any(|x| x.trim().eq_ignore_ascii_case(matcher));
        match self {
            PickerTarget::Game => c.games.rules.iter().any(|r| r.matcher.eq_ignore_ascii_case(matcher)),
            PickerTarget::Blocklist => has(&c.capture.blocked_apps),
            PickerTarget::Excluded => c.games.excludes(matcher),
            PickerTarget::AppTrack => c.audio.app_tracks_enabled && has(&c.audio.app_tracks),
            PickerTarget::RuleMatch(i) => c.games.rules.get(i).is_some_and(|r| r.matcher.eq_ignore_ascii_case(matcher)),
            PickerTarget::TrackOrGame => PickerTarget::AppTrack.contains(c, matcher) || PickerTarget::Game.contains(c, matcher),
        }
    }
}

/// Which apps the picker lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerSource {
    /// Apps making sound right now (audio lists only).
    Playing,
    #[default]
    Running,
    Installed,
}

/// The "choose an app" dialog: running programs, or everything installed
/// (desktop entries, Flatpak and Snap included).
#[derive(Debug, Clone, Default)]
pub struct AppPicker {
    pub target: PickerTarget,
    pub source: PickerSource,
    /// Running apps; None while the list is loading.
    pub apps: Option<Vec<cinder_engine::games::RunningApp>>,
    /// Installed apps; None while the list is loading.
    pub installed: Option<Vec<cinder_engine::games::RunningApp>>,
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

/// How many swatches a folder can have.
pub const FOLDER_SWATCHES: usize = 8;

/// A clip being copied into another format.
pub struct Converting {
    /// 0 to 1.
    pub progress: f32,
    pub cancel: Arc<AtomicBool>,
}

/// The folder popup's fields.
#[derive(Debug, Clone)]
pub struct FolderDraft {
    /// The folder being changed; `None` makes a new one.
    pub editing: Option<String>,
    pub name: String,
    pub color: usize,
    pub emoji: String,
}

/// The library as last read from the database.
#[derive(Debug, Clone)]
pub struct LibrarySnapshot {
    pub items: Vec<LibraryItem>,
    pub folders: Vec<String>,
    pub looks: HashMap<String, library::FolderLook>,
    pub removed: Vec<String>,
    /// Set when automatic cleanup ran: whether it fell short of the
    /// storage limit because of starred captures.
    pub cleanup: Option<Option<cinder_core::cleanup::Shortfall>>,
}

fn snap_contains(items: &[LibraryItem], p: &std::path::Path) -> bool {
    items.iter().any(|i| i.path == p)
}

/// A new capture waits this long for its picture, then fades in without.
const ARRIVE_WAIT: Duration = Duration::from_millis(500);
const ARRIVE: Duration = Duration::from_millis(280);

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

/// What to tell the user when starred captures keep storage over the limit.
pub fn storage_warning_text(sf: &cinder_core::cleanup::Shortfall) -> String {
    format!(
        "Still {} over the limit because of {} favourite{} ({}), which are never removed. Remove some from Favourites or raise the limit.",
        library::human_bytes(sf.over_by),
        sf.starred,
        if sf.starred == 1 { "" } else { "s" },
        library::human_bytes(sf.starred_bytes)
    )
}

/// Ask the desktop's file chooser for a sound file.
async fn pick_sound() -> Result<Option<PathBuf>, String> {
    cinder_engine::dbus::spawn(async {
        use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
        cinder_engine::dbus::ensure_registered().await;
        let filter = ["ogg", "oga", "opus", "wav", "mp3", "flac", "m4a"].iter().fold(FileFilter::new("Sound files"), |f, e| f.glob(&format!("*.{e}")));
        let request = SelectedFiles::open_file().title("Choose a save sound").modal(true).multiple(false).filter(filter).send().await.map_err(|e| e.to_string())?;
        match request.response() {
            Ok(files) => Ok(files.uris().first().and_then(|u| crate::editor::file_uri_to_path(u.as_str()))),
            Err(ashpd::Error::Response(_)) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
}

/// Check a sound plays, then keep a copy in Cinder's settings folder so it
/// keeps working if the original moves.
fn import_sound(path: &std::path::Path) -> Result<PathBuf, String> {
    cinder_engine::media::preview_audio::check_cue(path).map_err(|e| format!("{}: {e}", library::file_name(path)))?;
    let dir = cinder_core::config::Feedback::sounds_dir();
    if path.starts_with(&dir) {
        return Ok(path.to_path_buf());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = path.file_name().map(|n| cinder_core::template::sanitize(&n.to_string_lossy())).filter(|n| !n.is_empty()).unwrap_or_else(|| "save-sound".into());
    let dest = dir.join(name);
    std::fs::copy(path, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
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
