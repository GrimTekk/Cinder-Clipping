//! Game detection, from standard Linux interfaces only.
//!
//! Every two seconds the detector looks at the user's own processes in
//! `/proc` and the open windows (see [`crate::windows`]), and decides which
//! game, if any, is running. Signals, strongest first:
//!
//! 1. **Your rules**: a name matched against the process name, executable,
//!    command line, Flatpak or Snap id, or window class.
//! 2. **Steam**: the `SteamAppId` / `SteamGameId` environment Steam gives
//!    every game it launches (native or Proton), or `SteamLaunch AppId=`.
//!    The name comes from the app manifest.
//! 3. **Wine and Proton** executables (`*.exe`, minus launcher helpers),
//!    including Lutris, Heroic, Bottles and umu launches.
//! 4. **Installed games**: any running program whose `.desktop` entry is in
//!    the `Game` category (system, user, Flatpak and Snap entries), matched
//!    by executable, Flatpak id, Snap name or window class. This is what
//!    catches sandboxed games like Sober (Roblox) and native ports.
//! 5. A short list of well-known games that ship without a desktop entry.
//!
//! When several games run at once, the one with the focused (or
//! fullscreen) window wins.
//!
//! The same watcher reports what is in front ([`FocusState`]): whether the
//! game's window is focused or fullscreen (for games-only capture), and
//! whether a blocked app is (for the "never record these apps" list). When
//! either feature is on, windows are checked five times a second so capture
//! pauses promptly; processes are still read every two seconds.

use crate::windows::{WindowInfo, WindowWatcher};
use cinder_core::config::{GameAction, Games};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGame {
    pub name: String,
    pub action: GameAction,
    /// Lower-case process name, used for audio isolation.
    pub process: String,
}

/// What is in front of the user, as far as the desktop tells.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusState {
    /// The game's window is focused or fullscreen (`Some(true)`), another
    /// window is focused (`Some(false)`), or the desktop doesn't say which
    /// window is focused, or no game runs (`None`).
    pub game_in_front: Option<bool>,
    /// A blocked app that is in front: its window is focused or fullscreen.
    /// On desktops that don't say which window is focused, a blocked app
    /// that is running at all. The value is the blocklist entry it matched.
    pub blocked: Option<String>,
}

/// What the watcher thread looks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Watch {
    pub games: Games,
    /// Detect games (game detection on, or games-only capture).
    pub detect_games: bool,
    /// Lower-case blocklist entries.
    pub blocked: Vec<String>,
    /// Check windows several times a second (games-only or a blocklist).
    pub fast: bool,
    /// Report every running game, for the Game audio track.
    pub audio_games: bool,
}

/// The blocklist entry matching an app in front (see [`FocusState::blocked`]).
pub fn blocked_app(blocked: &[String], procs: &[Proc], windows: &[WindowInfo]) -> Option<String> {
    if blocked.is_empty() {
        return None;
    }
    let hit_window = |w: &WindowInfo| -> Option<String> {
        let (class, title) = (w.class.to_ascii_lowercase(), w.title.to_ascii_lowercase());
        let proc = w.pid.and_then(|pid| procs.iter().find(|p| p.pid == pid));
        blocked
            .iter()
            .find(|m| class.contains(m.as_str()) || title.contains(m.as_str()) || proc.is_some_and(|p| matches_rule(m, p)))
            .cloned()
    };
    let focus_known = windows.iter().any(|w| w.focused);
    if focus_known {
        return windows.iter().filter(|w| w.focused || w.fullscreen).find_map(hit_window);
    }
    // No focus information (GNOME, some KDE setups): be safe and treat a
    // blocked app with any window, or running at all, as in front.
    windows.iter().find_map(hit_window).or_else(|| procs.iter().find_map(|p| blocked.iter().find(|m| matches_rule(m, p)).cloned()))
}

/// Wine/Proton helper executables that are never "the game".
const NOT_GAMES: [&str; 32] = [
    "steam.exe", "steamwebhelper.exe", "steamerrorreporter.exe", "explorer.exe", "services.exe", "winedevice.exe",
    "plugplay.exe", "svchost.exe", "rpcss.exe", "conhost.exe", "start.exe", "rundll32.exe", "tabtip.exe", "wineboot.exe",
    "winemenubuilder.exe", "epicgameslauncher.exe", "epicwebhelper.exe", "eosoverlayrenderer-win64-shipping.exe",
    "galaxyclient.exe", "galaxyclient helper.exe", "ubisoftconnect.exe", "upc.exe", "eadesktop.exe", "battle.net.exe",
    "crashpad_handler.exe", "unitycrashhandler64.exe", "crashreportclient.exe", "easyanticheat.exe", "iexplore.exe",
    "msiexec.exe", "regedit.exe", "winecfg.exe",
];

/// Native helpers of launchers and runtimes: never the game.
const NOT_GAME_PROCS: [&str; 22] = [
    "steam", "steamwebhelper", "reaper", "pressure-vessel", "pressure-vessel-wrap", "pv-bwrap", "srt-bwrap", "gameoverlayui",
    "wineserver", "wine", "wine64", "wine-preloader", "wine64-preloader", "proton", "umu-run", "gamescope", "gamemoded",
    "bwrap", "xdg-dbus-proxy", "steam-runtime-launcher-service", "mangohud", "fossilize_replay",
];

/// Programs that start games but aren't games themselves, even though their
/// desktop entries say "Game".
const LAUNCHERS: [&str; 18] = [
    "steam", "lutris", "heroic", "bottles", "itch", "prismlauncher", "polymc", "multimc", "atlauncher", "minigalaxy",
    "gamehub", "legendary", "rare", "faugus", "cartridges", "gnome-games", "playonlinux", "vinegar",
];

/// Well-known games that are easy to miss: (match, display name). Matched
/// against Flatpak ids, executables and Java main classes.
const KNOWN: [(&str, &str); 10] = [
    ("org.vinegarhq.sober", "Roblox"),
    ("sober", "Roblox"),
    ("net.minecraft.client.main.main", "Minecraft"),
    ("net.minecraft.launchwrapper", "Minecraft"),
    ("minecraftlauncher", "Minecraft Launcher"),
    ("sh.ppy.osu", "osu!"),
    ("osu!", "osu!"),
    ("factorio", "Factorio"),
    ("terraria", "Terraria"),
    ("hytale", "Hytale"),
];

/// How a process is packaged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sandbox {
    Flatpak(String),
    Snap(String),
}

/// One process as seen in /proc.
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub comm: String,
    pub args: Vec<String>,
    /// File name of the executable (`/proc/<pid>/exe`), when readable.
    pub exe: Option<String>,
    pub sandbox: Option<Sandbox>,
    /// `SteamAppId` / `SteamGameId` / `STEAM_COMPAT_APP_ID` from the environment.
    pub steam_app: Option<u32>,
}

impl Proc {
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        let arg0 = self.args.first().map(|a| a.rsplit(['/', '\\']).next().unwrap_or(a).to_ascii_lowercase());
        [Some(self.comm.to_ascii_lowercase()), self.exe.as_ref().map(|e| e.to_ascii_lowercase()), arg0].into_iter().flatten()
    }

    fn sandbox_id(&self) -> Option<String> {
        self.sandbox.as_ref().map(|s| match s {
            Sandbox::Flatpak(id) | Sandbox::Snap(id) => id.to_ascii_lowercase(),
        })
    }

    fn is_helper(&self) -> bool {
        self.names().any(|n| NOT_GAME_PROCS.contains(&n.as_str()) || LAUNCHERS.contains(&n.as_str()))
    }
}

/// Facts about a process that don't change while it runs, cached by pid
/// and start time so the environment is read once per process.
#[derive(Debug, Clone)]
struct Extra {
    start: u64,
    exe: Option<String>,
    sandbox: Option<Sandbox>,
    steam_app: Option<u32>,
}

fn my_uid() -> u32 {
    unsafe { libc::getuid() }
}

/// `ppid` and start time from `/proc/<pid>/stat`.
fn parse_stat(stat: &str) -> Option<(u32, u64)> {
    // The command name is in parentheses and may itself contain spaces.
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

fn read_environ(dir: &Path) -> Option<u32> {
    let raw = std::fs::read(dir.join("environ")).ok()?;
    let mut app = None;
    for var in raw.split(|b| *b == 0) {
        for key in [&b"SteamAppId="[..], b"SteamGameId=", b"STEAM_COMPAT_APP_ID="] {
            if let Some(v) = var.strip_prefix(key)
                && let Some(id) = std::str::from_utf8(v).ok().and_then(|s| s.parse::<u64>().ok())
                    // Non-Steam shortcuts get huge synthetic ids; real apps fit in u32.
                    && id > 0 && id <= u32::MAX as u64 {
                        app = app.or(Some(id as u32));
                    }
        }
    }
    app
}

fn read_sandbox(dir: &Path) -> Option<Sandbox> {
    // Flatpak: the app's id is in /.flatpak-info inside its mount namespace.
    if let Ok(info) = std::fs::read_to_string(dir.join("root/.flatpak-info")) {
        let mut in_app = false;
        for line in info.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_app = l == "[Application]";
            } else if in_app && let Some(id) = l.strip_prefix("name=") {
                return Some(Sandbox::Flatpak(id.trim().to_owned()));
            }
        }
    }
    // Both also show in the cgroup name: app-flatpak-<id>-<n>.scope, snap.<name>.<app>.
    let cg = std::fs::read_to_string(dir.join("cgroup")).ok()?;
    sandbox_from_cgroup(&cg)
}

pub fn sandbox_from_cgroup(cg: &str) -> Option<Sandbox> {
    for part in cg.lines().flat_map(|l| l.rsplit('/')) {
        if let Some(rest) = part.strip_prefix("app-flatpak-") {
            let id = rest.trim_end_matches(".scope");
            let id = id.rsplit_once('-').map(|(a, b)| if b.bytes().all(|c| c.is_ascii_digit()) { a } else { id }).unwrap_or(id);
            return Some(Sandbox::Flatpak(id.to_owned()));
        }
        if let Some(rest) = part.strip_prefix("snap.") {
            let name = rest.split('.').next().unwrap_or(rest);
            return Some(Sandbox::Snap(name.to_owned()));
        }
    }
    None
}

/// Reads processes, caching what doesn't change.
#[derive(Default)]
pub struct ProcScanner {
    cache: HashMap<u32, Extra>,
}

impl ProcScanner {
    /// The current user's processes.
    pub fn scan(&mut self) -> Vec<Proc> {
        use std::os::unix::fs::MetadataExt;
        let uid = my_uid();
        let mut out = Vec::new();
        let mut alive = std::collections::HashSet::new();
        let Ok(entries) = std::fs::read_dir("/proc") else { return out };
        for e in entries.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            let dir = e.path();
            if std::fs::metadata(&dir).map(|m| m.uid() != uid).unwrap_or(true) {
                continue;
            }
            let Ok(raw) = std::fs::read(dir.join("cmdline")) else { continue };
            if raw.is_empty() {
                continue; // kernel thread or zombie
            }
            let Some((ppid, start)) = std::fs::read_to_string(dir.join("stat")).ok().and_then(|s| parse_stat(&s)) else { continue };
            alive.insert(pid);
            let extra = match self.cache.get(&pid).filter(|x| x.start == start) {
                Some(x) => x.clone(),
                None => {
                    let x = Extra {
                        start,
                        exe: std::fs::read_link(dir.join("exe")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
                        sandbox: read_sandbox(&dir),
                        steam_app: read_environ(&dir),
                    };
                    self.cache.insert(pid, x.clone());
                    x
                }
            };
            let args = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
            let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default().trim().to_owned();
            out.push(Proc { pid, ppid, comm, args, exe: extra.exe, sandbox: extra.sandbox, steam_app: extra.steam_app });
        }
        self.cache.retain(|pid, _| alive.contains(pid));
        out
    }
}

/// Every process of the current user (no caching).
pub fn read_procs() -> Vec<Proc> {
    ProcScanner::default().scan()
}

/// Steam app id if this is a Steam launch wrapper.
pub fn steam_app_id(p: &Proc) -> Option<u32> {
    if p.args.iter().any(|a| a.ends_with("SteamLaunch") || a == "SteamLaunch")
        && let Some(id) = p.args.iter().find_map(|a| a.strip_prefix("AppId=")).and_then(|id| id.parse().ok()) {
            return Some(id);
        }
    None
}

/// The game's exe file name for Wine/Proton processes, e.g. `EldenRing.exe`.
pub fn wine_exe(p: &Proc) -> Option<String> {
    let first = p.args.first()?;
    let candidate = if first.to_ascii_lowercase().ends_with(".exe") {
        first.clone()
    } else {
        // `wine64 C:\\Games\\X.exe` or `proton run X.exe`
        p.args.iter().skip(1).find(|a| a.to_ascii_lowercase().ends_with(".exe"))?.clone()
    };
    let file = candidate.rsplit(['/', '\\']).next()?.to_string();
    let lower = file.to_ascii_lowercase();
    if NOT_GAMES.contains(&lower.as_str()) || lower.contains("launcher") || lower.contains("setup") || lower.contains("install") || lower.contains("redist") {
        return None;
    }
    Some(file)
}

pub fn pretty_exe_name(file: &str) -> String {
    let stem = file.trim_end_matches(".exe").trim_end_matches(".EXE").trim_end_matches(".x86_64").trim_end_matches(".AppImage");
    let stem = stem.trim_end_matches("-Win64-Shipping").trim_end_matches("_x64").trim_end_matches("64");
    stem.replace(['_', '-'], " ").trim().to_owned()
}

// ---- Steam ----------------------------------------------------------------------------

/// Steam library folders (the main one plus any in libraryfolders.vdf).
fn steam_libraries() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    let roots = [
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".steam/root"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join("snap/steam/common/.local/share/Steam"),
    ];
    let mut libs = Vec::new();
    for r in roots {
        let apps = r.join("steamapps");
        if apps.is_dir() {
            if let Ok(vdf) = std::fs::read_to_string(apps.join("libraryfolders.vdf")) {
                for path in vdf_values(&vdf, "path") {
                    libs.push(PathBuf::from(path).join("steamapps"));
                }
            }
            libs.push(apps);
        }
    }
    libs.sort();
    libs.dedup();
    libs
}

/// All values for `"key" "value"` pairs in a Valve KeyValues file.
pub fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\"");
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix(&needle)?.trim();
            Some(rest.trim_matches('"').replace("\\\\", "\\"))
        })
        .collect()
}

// ---- desktop entries ---------------------------------------------------------------

/// What a `.desktop` file says about a program.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesktopEntry {
    pub name: String,
    /// Executable file name from `Exec=` (wrappers like `env` and
    /// `flatpak run` unwrapped).
    pub exec: Option<String>,
    pub flatpak: Option<String>,
    pub wm_class: Option<String>,
    pub is_game: bool,
    /// Kept out of app menus (`NoDisplay=true`): helpers, handlers.
    pub no_display: bool,
}

impl DesktopEntry {
    fn is_launcher(&self) -> bool {
        let n = self.name.to_ascii_lowercase();
        let e = self.exec.as_deref().unwrap_or("").to_ascii_lowercase();
        LAUNCHERS.iter().any(|l| e == *l || n == *l || n.starts_with(&format!("{l} ")))
            || self.flatpak.as_deref().is_some_and(|f| LAUNCHERS.iter().any(|l| f.to_ascii_lowercase().ends_with(&format!(".{l}"))))
    }
}

pub fn parse_desktop(text: &str) -> Option<DesktopEntry> {
    let mut e = DesktopEntry::default();
    let mut in_entry = false;
    let mut hidden = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_entry = l == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "Name" => e.name = v.to_owned(),
            "Categories" => e.is_game = v.split(';').any(|c| c.trim() == "Game"),
            "StartupWMClass" if !v.is_empty() => e.wm_class = Some(v.to_owned()),
            "X-Flatpak" if !v.is_empty() => e.flatpak = Some(v.to_owned()),
            "Hidden" => hidden = v == "true",
            "NoDisplay" => e.no_display = v == "true",
            "Type" if v != "Application" => return None,
            "Exec" => {
                let mut toks = v.split_whitespace().filter(|t| !t.starts_with('%'));
                let mut first = toks.next();
                // Unwrap `env VAR=x prog` and `flatpak run [opts] app.id`.
                while let Some(t) = first {
                    let base = t.rsplit('/').next().unwrap_or(t);
                    if base == "env" || t.contains('=') {
                        first = toks.next();
                    } else if base == "flatpak" {
                        let rest: Vec<&str> = toks.by_ref().collect();
                        if let Some(id) = rest.iter().skip_while(|t| **t != "run").skip(1).find(|t| !t.starts_with('-')) {
                            e.flatpak = e.flatpak.take().or(Some((*id).to_owned()));
                        }
                        first = None;
                    } else {
                        break;
                    }
                }
                if let Some(t) = first {
                    e.exec = Some(t.trim_matches('"').rsplit('/').next().unwrap_or(t).to_owned());
                }
            }
            _ => {}
        }
    }
    (!e.name.is_empty() && !hidden).then_some(e)
}

/// Desktop entries from every standard place, user entries first.
pub fn desktop_entries() -> Vec<DesktopEntry> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![data_home.join("applications"), data_home.join("flatpak/exports/share/applications")];
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("applications")));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().is_none_or(|e| e != "desktop") || !seen.insert(f.file_name()) {
                continue;
            }
            if let Some(e) = std::fs::read_to_string(&p).ok().and_then(|t| parse_desktop(&t)) {
                out.push(e);
            }
        }
    }
    out
}

/// The desktop entry for a process or window, if any.
fn entry_for<'a>(p: Option<&Proc>, class: Option<&str>, entries: &'a [DesktopEntry]) -> Option<&'a DesktopEntry> {
    let sid = p.and_then(Proc::sandbox_id);
    let names: Vec<String> = p.map(|p| p.names().collect()).unwrap_or_default();
    let class = class.map(str::to_ascii_lowercase);
    entries.iter().find(|e| {
        let flat = e.flatpak.as_deref().map(str::to_ascii_lowercase);
        let exec = e.exec.as_deref().map(str::to_ascii_lowercase);
        let wm = e.wm_class.as_deref().map(str::to_ascii_lowercase);
        (sid.is_some() && flat == sid)
            || exec.as_ref().is_some_and(|x| names.iter().any(|n| n == x) || sid.as_ref().is_some_and(|s| s.ends_with(&format!(".{x}")) || s == x))
            || class.as_ref().is_some_and(|c| wm.as_ref() == Some(c) || flat.as_ref() == Some(c) || exec.as_ref() == Some(c))
    })
}

// ---- detection ----------------------------------------------------------------------

/// What the detector reads, every scan.
pub struct Snapshot<'a> {
    pub procs: &'a [Proc],
    pub windows: &'a [WindowInfo],
}

/// Long-lived lookup state.
#[derive(Default)]
pub struct Context {
    pub libs: Vec<PathBuf>,
    pub entries: Vec<DesktopEntry>,
    pub steam_names: HashMap<u32, Option<String>>,
}

impl Context {
    pub fn load() -> Self {
        Self { libs: steam_libraries(), entries: desktop_entries(), steam_names: HashMap::new() }
    }

    fn steam_name(&mut self, app_id: u32) -> Option<String> {
        let libs = &self.libs;
        self.steam_names
            .entry(app_id)
            .or_insert_with(|| {
                libs.iter().find_map(|lib| {
                    let text = std::fs::read_to_string(lib.join(format!("appmanifest_{app_id}.acf"))).ok()?;
                    vdf_values(&text, "name").into_iter().next()
                })
            })
            .clone()
    }
}

struct Candidate {
    name: String,
    action: GameAction,
    process: String,
    pid: Option<u32>,
    /// Higher wins; focus breaks ties within a rank.
    rank: u8,
}

fn matches_rule(m: &str, p: &Proc) -> bool {
    p.names().any(|n| n.contains(m))
        || p.args.iter().take(4).any(|a| a.to_ascii_lowercase().contains(m))
        || p.sandbox_id().is_some_and(|s| s.contains(m))
}

/// Decide the current game.
pub fn detect(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> Option<DetectedGame> {
    detect_in_front(snap, cfg, ctx).0
}

/// Decide the current game, and whether it is in front (see
/// [`FocusState::game_in_front`]).
pub fn detect_in_front(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> (Option<DetectedGame>, Option<bool>) {
    let Some((game, score)) = detect_scored(snap, cfg, ctx) else { return (None, None) };
    let front = if score > 0 {
        Some(true)
    } else if snap.windows.iter().any(|w| w.focused) {
        Some(false)
    } else {
        None
    };
    (Some(game), front)
}

/// Every game that is running, by the same rules as [`detect`].
fn candidates(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> Vec<Candidate> {
    let mut found = recognised(snap, cfg, ctx);
    if cfg.excluded.is_empty() {
        return found;
    }
    let excluded = |c: &Candidate| {
        cfg.excludes(&c.name)
            || cfg.excludes(&c.process)
            || c.pid.is_some_and(|pid| {
                snap.procs.iter().filter(|p| p.pid == pid).any(|p| p.names().chain(p.sandbox_id()).any(|n| cfg.excludes(&n)))
                    || snap.windows.iter().filter(|w| w.pid == Some(pid)).any(|w| cfg.excludes(&w.class))
            })
    };
    // A game is often several processes; they all go by its name.
    let names: Vec<String> = found.iter().filter(|c| excluded(c)).map(|c| c.name.clone()).collect();
    found.retain(|c| !names.contains(&c.name));
    found
}

fn recognised(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> Vec<Candidate> {
    let ignored = |name: &str| {
        let n = name.to_ascii_lowercase();
        cfg.rules.iter().any(|r| r.action == GameAction::Ignore && !r.matcher.trim().is_empty() && n.contains(&r.matcher.trim().to_ascii_lowercase()))
    };
    let mut found: Vec<Candidate> = Vec::new();

    // 1. User rules win, by process or window.
    for rule in &cfg.rules {
        let m = rule.matcher.trim().to_ascii_lowercase();
        if m.is_empty() || rule.action == GameAction::Ignore {
            continue;
        }
        let proc_hit = snap.procs.iter().find(|p| matches_rule(&m, p));
        let win_hit = snap.windows.iter().find(|w| w.class.to_ascii_lowercase().contains(&m));
        if proc_hit.is_some() || win_hit.is_some() {
            let pid = proc_hit.map(|p| p.pid).or(win_hit.and_then(|w| w.pid));
            let name = if rule.name.trim().is_empty() { rule.matcher.clone() } else { rule.name.clone() };
            found.push(Candidate { name, action: rule.action, process: proc_hit.map(|p| p.comm.to_ascii_lowercase()).unwrap_or_else(|| m.clone()), pid, rank: 5 });
        }
    }

    if cfg.detect_launchers {
        for p in snap.procs {
            // 2. Steam, by environment or launch wrapper.
            if let Some(id) = p.steam_app.or_else(|| steam_app_id(p))
                && !p.is_helper()
                && let Some(name) = ctx.steam_name(id) {
                    let l = name.to_ascii_lowercase();
                    if !(l.contains("proton") || l.contains("runtime") || l.contains("steamworks") || ignored(&name)) {
                        found.push(Candidate { name, action: cfg.default_action, process: p.comm.to_ascii_lowercase(), pid: Some(p.pid), rank: 4 });
                        continue;
                    }
                }
            // 3. Wine / Proton executables.
            if let Some(exe) = wine_exe(p) {
                let name = pretty_exe_name(&exe);
                if !name.is_empty() && !ignored(&name) {
                    found.push(Candidate { name, action: cfg.default_action, process: exe.to_ascii_lowercase(), pid: Some(p.pid), rank: 3 });
                    continue;
                }
            }
            if p.is_helper() {
                continue;
            }
            // 4. Installed games by desktop entry (native, Flatpak, Snap).
            if let Some(e) = entry_for(Some(p), None, &ctx.entries).filter(|e| e.is_game && !e.is_launcher())
                && !ignored(&e.name) {
                    found.push(Candidate { name: e.name.clone(), action: cfg.default_action, process: p.comm.to_ascii_lowercase(), pid: Some(p.pid), rank: 2 });
                    continue;
                }
            // 5. Well-known games without desktop entries.
            let keys: Vec<String> = p.names().chain(p.sandbox_id()).chain(p.args.iter().take(12).map(|a| a.to_ascii_lowercase())).collect();
            if let Some((_, name)) = KNOWN.iter().find(|(k, _)| keys.iter().any(|x| x == k)) && !ignored(name) {
                found.push(Candidate { name: (*name).to_owned(), action: cfg.default_action, process: p.comm.to_ascii_lowercase(), pid: Some(p.pid), rank: 2 });
            }
        }
        // Windows of installed games whose process wasn't recognised (e.g.
        // a sandbox hid its executable name).
        for w in snap.windows {
            if let Some(e) = entry_for(None, Some(&w.class), &ctx.entries).filter(|e| e.is_game && !e.is_launcher())
                && !ignored(&e.name) && !found.iter().any(|c| c.name == e.name) {
                    found.push(Candidate { name: e.name.clone(), action: cfg.default_action, process: w.class.to_ascii_lowercase(), pid: w.pid, rank: 1 });
                }
        }
    }
    found
}

fn detect_scored(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> Option<(DetectedGame, u8)> {
    let found = candidates(snap, cfg, ctx);
    if found.is_empty() {
        return None;
    }

    // Prefer the game in front: focused or fullscreen window, matched by
    // process tree (X11 gives pids) or by name.
    let parent: HashMap<u32, u32> = snap.procs.iter().map(|p| (p.pid, p.ppid)).collect();
    let related = |a: u32, b: u32| {
        let up = |mut x: u32, target: u32| {
            for _ in 0..32 {
                if x == target {
                    return true;
                }
                match parent.get(&x) {
                    Some(&p) if p > 1 && p != x => x = p,
                    _ => return false,
                }
            }
            false
        };
        up(a, b) || up(b, a)
    };
    let front_score = |c: &Candidate| -> u8 {
        snap.windows
            .iter()
            .filter(|w| w.focused || w.fullscreen)
            .map(|w| {
                let by_pid = c.pid.zip(w.pid).is_some_and(|(a, b)| related(a, b));
                let wc = w.class.to_ascii_lowercase();
                let by_name = !wc.is_empty() && (wc.contains(&c.process) || c.name.to_ascii_lowercase().contains(&wc) || wc.contains(&c.name.to_ascii_lowercase()));
                if by_pid || by_name { if w.focused { 2 } else { 1 } } else { 0 }
            })
            .max()
            .unwrap_or(0)
    };
    let best = found.into_iter().max_by_key(|c| (c.rank >= 5, front_score(c), c.rank))?;
    let score = front_score(&best);
    Some((DetectedGame { name: best.name, action: best.action, process: best.process }, score))
}

/// A game that is running, with what its sound streams may be known by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningGame {
    pub name: String,
    /// The game's processes and all their children.
    pub pids: Vec<u32>,
    /// Lower-case names: its process and its own name.
    pub keys: Vec<String>,
}

/// Every running game (several can run at once), for the Game track.
pub fn running_games(snap: &Snapshot<'_>, cfg: &Games, ctx: &mut Context) -> Vec<RunningGame> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in snap.procs {
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let mut out: Vec<RunningGame> = Vec::new();
    let mut found = candidates(snap, cfg, ctx);
    // Your rules first; one process is one game, whatever else it matches.
    found.sort_by_key(|c| std::cmp::Reverse(c.rank));
    for c in found {
        let i = match out.iter().position(|g| g.name == c.name || c.pid.is_some_and(|p| g.pids.contains(&p))) {
            Some(i) => i,
            None => {
                out.push(RunningGame { name: c.name.clone(), pids: Vec::new(), keys: vec![c.name.to_ascii_lowercase()] });
                out.len() - 1
            }
        };
        let g = &mut out[i];
        if !c.process.is_empty() && !g.keys.contains(&c.process) {
            g.keys.push(c.process.clone());
        }
        // The game's process tree: sound often comes from a child.
        let mut stack: Vec<u32> = c.pid.into_iter().collect();
        while let Some(pid) = stack.pop() {
            if g.pids.contains(&pid) || g.pids.len() > 256 {
                continue;
            }
            g.pids.push(pid);
            stack.extend(children.get(&pid).into_iter().flatten().copied());
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    for g in &mut out {
        g.pids.sort_unstable();
    }
    out
}

/// Whether a sound stream (its process id and lower-case program, app name
/// and app id) belongs to this game. Sandboxed apps report process ids from
/// their own namespace, so names count too.
pub fn stream_is_game(g: &RunningGame, pid: Option<u32>, names: [&str; 3]) -> bool {
    pid.is_some_and(|p| g.pids.binary_search(&p).is_ok())
        || g.keys.iter().any(|k| k.len() >= 3 && names.iter().any(|n| !n.is_empty() && (n.contains(k.as_str()) || (n.len() >= 3 && k.contains(n)))))
}

// ---- for the manual picker ----------------------------------------------------------

/// A running program the user may want to add as a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    /// What to call it.
    pub name: String,
    /// What a rule should match (executable, Flatpak id or window class).
    pub matcher: String,
    /// Where it comes from, for the list: "Flatpak · org.vinegarhq.Sober".
    pub detail: String,
    /// Looks like a game already.
    pub likely_game: bool,
    /// Has a visible window (shown first).
    pub windowed: bool,
}

/// Running programs worth offering as games: anything with a window or a
/// desktop entry, without system services and helpers.
pub fn running_apps() -> Vec<RunningApp> {
    let procs = read_procs();
    let windows = WindowWatcher::default().windows();
    let entries = desktop_entries();
    let mut out: Vec<RunningApp> = Vec::new();
    let push = |out: &mut Vec<RunningApp>, app: RunningApp| {
        if let Some(existing) = out.iter_mut().find(|a| a.matcher.eq_ignore_ascii_case(&app.matcher) || a.name.eq_ignore_ascii_case(&app.name)) {
            existing.windowed |= app.windowed;
            existing.likely_game |= app.likely_game;
        } else {
            out.push(app);
        }
    };
    for w in &windows {
        if w.class.is_empty() {
            continue;
        }
        let p = w.pid.and_then(|pid| procs.iter().find(|p| p.pid == pid));
        let e = entry_for(p, Some(&w.class), &entries);
        let (matcher, detail) = match p {
            Some(p) => match &p.sandbox {
                Some(Sandbox::Flatpak(id)) => (id.clone(), format!("Flatpak · {id}")),
                Some(Sandbox::Snap(id)) => (id.clone(), format!("Snap · {id}")),
                None => {
                    // A Windows game by its own program, not Wine's.
                    let exe = wine_exe(p).or_else(|| p.exe.clone()).unwrap_or_else(|| p.comm.clone());
                    (exe.clone(), format!("Window · {exe}"))
                }
            },
            None => (w.class.clone(), format!("Window · {}", w.class)),
        };
        let name = e.map(|e| e.name.clone()).unwrap_or_else(|| if w.title.is_empty() { pretty_exe_name(&w.class) } else { w.title.clone() });
        let likely = e.is_some_and(|e| e.is_game && !e.is_launcher()) || p.is_some_and(|p| wine_exe(p).is_some() || p.steam_app.is_some());
        push(&mut out, RunningApp { name, matcher, detail, likely_game: likely, windowed: true });
    }
    for p in &procs {
        if p.is_helper() {
            continue;
        }
        if let Some(exe) = wine_exe(p) {
            push(&mut out, RunningApp { name: pretty_exe_name(&exe), matcher: exe.clone(), detail: format!("Wine / Proton · {exe}"), likely_game: true, windowed: false });
            continue;
        }
        if let Some(e) = entry_for(Some(p), None, &entries) {
            let (matcher, detail) = match &p.sandbox {
                Some(Sandbox::Flatpak(id)) => (id.clone(), format!("Flatpak · {id}")),
                Some(Sandbox::Snap(id)) => (id.clone(), format!("Snap · {id}")),
                None => {
                    let exe = p.exe.clone().unwrap_or_else(|| p.comm.clone());
                    (exe.clone(), format!("App · {exe}"))
                }
            };
            push(&mut out, RunningApp { name: e.name.clone(), matcher, detail, likely_game: e.is_game && !e.is_launcher(), windowed: false });
        }
    }
    out.sort_by_key(|a| (!a.likely_game, !a.windowed, a.name.to_ascii_lowercase()));
    out
}

/// Every installed app from the desktop's app menu (native, Flatpak and
/// Snap), with what a rule should match for it: the Flatpak id when there is
/// one, since that is what the sandboxed process reports, else the program.
pub fn installed_apps() -> Vec<RunningApp> {
    let mut out: Vec<RunningApp> = Vec::new();
    for e in desktop_entries() {
        if e.no_display {
            continue;
        }
        let (matcher, detail) = match (&e.flatpak, &e.exec, &e.wm_class) {
            (Some(id), _, _) => (id.clone(), format!("Flatpak · {id}")),
            (None, Some(x), _) if x == "snap" || x.ends_with(".snap") => continue,
            (None, Some(x), _) => (x.clone(), format!("App · {x}")),
            (None, None, Some(c)) => (c.clone(), format!("Window · {c}")),
            (None, None, None) => continue,
        };
        if out.iter().any(|a| a.matcher.eq_ignore_ascii_case(&matcher)) {
            continue;
        }
        out.push(RunningApp { name: e.name.clone(), matcher, detail, likely_game: e.is_game && !e.is_launcher(), windowed: false });
    }
    out.sort_by_key(|a| a.name.to_ascii_lowercase());
    out
}

/// Other names an audio stream may carry for a list entry. Apps picked
/// from the app menu are stored by Flatpak id (`com.spotify.Client`), but
/// their sound streams often only name the program (`spotify`): the id's
/// distinctive parts stand in for it. Generic parts (`com`, `client`…)
/// never do.
pub fn audio_aliases(entry: &str) -> Vec<String> {
    const GENERIC: [&str; 16] = ["com", "org", "net", "io", "dev", "app", "apps", "client", "desktop", "github", "gitlab", "gnome", "kde", "freedesktop", "flathub", "www"];
    let e = entry.trim().to_ascii_lowercase();
    let parts: Vec<&str> = e.split('.').collect();
    if parts.len() < 3 {
        return Vec::new();
    }
    parts[1..].iter().filter(|p| p.len() >= 3 && !GENERIC.contains(p)).map(|p| p.to_string()).collect()
}

/// What to call an app on a list entry such as `discord` or
/// `com.spotify.Client`: its name from the app menu when one matches (looked
/// up once per run), else the entry with a capital letter.
pub fn app_display_name(entry: &str) -> String {
    static NAMES: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| installed_apps().into_iter().map(|a| (a.matcher.to_ascii_lowercase(), a.name)).collect());
    let e = entry.trim().to_ascii_lowercase();
    if let Some((_, n)) = names.iter().find(|(m, _)| *m == e) {
        return n.clone();
    }
    // Written the way it is meant to look, as a game's name is.
    let aliases = audio_aliases(&e);
    if aliases.is_empty() && entry.trim().chars().any(char::is_uppercase) {
        return entry.trim().to_owned();
    }
    // A reverse-DNS id: its most distinctive part ("com.spotify.Client").
    let base = aliases.into_iter().last().unwrap_or_else(|| e.clone());
    let mut c = base.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// A rule matcher for an executable the user picked from a file dialog.
pub fn matcher_for_executable(path: &Path) -> (String, String) {
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    (pretty_exe_name(&file), file.to_ascii_lowercase())
}

/// Watch processes and windows; sends a message only when the game or what
/// is in front changes. Processes are read every 2 s; windows every 200 ms
/// in fast mode, otherwise along with the processes.
pub fn run(watch: Watch, tx: Sender<crate::engine::EngineMsg>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-games".into())
        .spawn(move || {
            let mut ctx = Context::load();
            let mut loaded = Instant::now();
            let mut scanner = ProcScanner::default();
            let mut windows = WindowWatcher::default();
            // Unknown to begin with: "none" is news too, to an engine that
            // knew of a game before this watcher took over.
            let mut current: Option<Option<DetectedGame>> = None;
            let started = Instant::now();
            let mut games: Option<Vec<RunningGame>> = None;
            let mut focus = FocusState::default();
            let mut procs: Vec<Proc> = Vec::new();
            let mut procs_at: Option<Instant> = None;
            let tick = if watch.fast { Duration::from_millis(200) } else { Duration::from_secs(2) };
            while !stop.load(Ordering::Relaxed) {
                // Pick up newly installed games now and then.
                if loaded.elapsed() > Duration::from_secs(120) {
                    let names = std::mem::take(&mut ctx.steam_names);
                    ctx = Context { steam_names: names, ..Context::load() };
                    loaded = Instant::now();
                }
                if procs_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
                    procs = scanner.scan();
                    procs_at = Some(Instant::now());
                }
                let wins = windows.windows();
                let snap = Snapshot { procs: &procs, windows: &wins };
                let (found, front) = if watch.detect_games { detect_in_front(&snap, &watch.games, &mut ctx) } else { (None, None) };
                let now = FocusState { game_in_front: front, blocked: blocked_app(&watch.blocked, &procs, &wins) };
                // What is in front goes first: the engine must pause before
                // it reacts to anything else.
                if now != focus {
                    focus = now.clone();
                    if tx.send(crate::engine::EngineMsg::Focus(now)).is_err() {
                        break;
                    }
                }
                // (Windows may take a moment to be listed.)
                let sure = found.is_some() || current.is_some() || started.elapsed() > Duration::from_millis(2500);
                if sure && current.as_ref() != Some(&found) {
                    current = Some(found.clone());
                    if tx.send(crate::engine::EngineMsg::Game(found)).is_err() {
                        break;
                    }
                }
                if watch.audio_games {
                    let now = running_games(&snap, &watch.games, &mut ctx);
                    if games.as_ref() != Some(&now) {
                        games = Some(now.clone());
                        if tx.send(crate::engine::EngineMsg::Games(now)).is_err() {
                            break;
                        }
                    }
                }
                let until = Instant::now() + tick;
                while Instant::now() < until {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50).min(tick));
                }
            }
        })
        .expect("spawn game detector");
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_core::config::GameRule;

    fn p(comm: &str, args: &[&str]) -> Proc {
        Proc { pid: 100, ppid: 1, comm: comm.into(), args: args.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    fn detect_in(procs: &[Proc], windows: &[WindowInfo], cfg: &Games, entries: Vec<DesktopEntry>) -> Option<DetectedGame> {
        let mut ctx = Context { entries, ..Default::default() };
        detect(&Snapshot { procs, windows }, cfg, &mut ctx)
    }

    #[test]
    fn running_games_cover_every_game_and_its_children() {
        let mut cfg = Games::default();
        cfg.rules.push(GameRule { name: "Sober".into(), matcher: "sober".into(), action: GameAction::BufferOnly });
        let mut wine = p("x", &["Z:\\a\\Hades.exe"]);
        wine.pid = 200;
        let mut child = p("pressure-vessel", &["pv"]);
        child.pid = 201;
        child.ppid = 200;
        let mut sober = p("sober", &["/app/bin/sober"]);
        sober.pid = 300;
        let procs = [wine, child, sober];
        let mut ctx = Context::default();
        let g = running_games(&Snapshot { procs: &procs, windows: &[] }, &cfg, &mut ctx);
        assert_eq!(g.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Hades", "Sober"]);
        assert_eq!(g[0].pids, vec![200, 201]);
        assert!(stream_is_game(&g[0], Some(201), ["", "", ""]), "sound from a child process");
        assert!(stream_is_game(&g[1], Some(9), ["", "sober", "org.vinegarhq.sober"]), "a sandboxed pid, matched by name");
        assert!(!stream_is_game(&g[1], Some(9), ["firefox", "firefox", ""]));
    }

    #[test]
    fn finds_steam_app_id() {
        let reaper = p("reaper", &["/home/u/.local/share/Steam/ubuntu12_32/reaper", "SteamLaunch", "AppId=1245620", "--", "proton"]);
        assert_eq!(steam_app_id(&reaper), Some(1245620));
        assert_eq!(steam_app_id(&p("bash", &["bash"])), None);
    }

    #[test]
    fn finds_wine_exes_and_skips_helpers() {
        assert_eq!(wine_exe(&p("EldenRing.exe", &["Z:\\games\\ELDEN RING\\Game\\eldenring.exe"])), Some("eldenring.exe".into()));
        assert_eq!(wine_exe(&p("wine64", &["wine64", "C:\\Games\\Hades.exe"])), Some("Hades.exe".into()));
        assert_eq!(wine_exe(&p("steam.exe", &["C:\\Program Files (x86)\\Steam\\steam.exe"])), None);
        assert_eq!(wine_exe(&p("x", &["/opt/RockstarLauncher.exe"])), None);
    }

    #[test]
    fn pretty_names() {
        assert_eq!(pretty_exe_name("FSD-Win64-Shipping.exe"), "FSD");
        assert_eq!(pretty_exe_name("Hollow_Knight.exe"), "Hollow Knight");
    }

    #[test]
    fn parses_vdf() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"1245620\"\n\t\"name\"\t\t\"ELDEN RING\"\n}";
        assert_eq!(vdf_values(acf, "name"), vec!["ELDEN RING"]);
    }

    #[test]
    fn rules_beat_auto_detection_and_ignore_works() {
        let procs = [p("cs2", &["/steam/cs2"]), p("x", &["Z:\\a\\Hades.exe"])];
        let mut cfg = Games::default();
        cfg.rules.push(GameRule { name: "Counter-Strike 2".into(), matcher: "cs2".into(), action: GameAction::AutoRecord });
        let g = detect_in(&procs, &[], &cfg, vec![]).unwrap();
        assert_eq!(g.name, "Counter-Strike 2");
        assert_eq!(g.action, GameAction::AutoRecord);

        cfg.rules = vec![GameRule { name: "".into(), matcher: "hades".into(), action: GameAction::Ignore }];
        assert_eq!(detect_in(&procs[1..], &[], &cfg, vec![]), None);
    }

    #[test]
    fn excluded_apps_are_never_games() {
        let mut hades = p("wine64-preloader", &["Z:\\a\\Hades.exe"]);
        hades.pid = 7;
        let mut two = p("wine64-preloader", &["Z:\\b\\Hades II.exe"]);
        two.pid = 8;
        let procs = [hades, two];
        let seen = |cfg: &Games, procs: &[Proc]| {
            let mut ctx = Context::default();
            running_games(&Snapshot { procs, windows: &[] }, cfg, &mut ctx).into_iter().map(|g| g.name).collect::<Vec<_>>()
        };
        let mut cfg = Games::default();
        assert_eq!(seen(&cfg, &procs), ["Hades", "Hades II"]);
        // By name or by program, and only that very one.
        for e in ["hades", " Hades.exe "] {
            cfg.excluded = vec![e.into()];
            assert_eq!(seen(&cfg, &procs), ["Hades II"], "{e}");
            assert_eq!(detect_in(&procs[..1], &[], &cfg, vec![]), None);
        }
        // Even one with a rule of its own.
        cfg.rules = vec![GameRule { name: "My game".into(), matcher: "hades.exe".into(), action: GameAction::AutoRecord }];
        cfg.excluded = vec!["My game".into()];
        assert!(!seen(&cfg, &procs).contains(&"My game".to_string()));
        assert!(!cfg.excludes("") && !Games { excluded: vec!["".into()], ..Games::default() }.excludes(""));
    }

    /// Excluding the game that is running ends it: the watcher that takes
    /// over says there is none, though it never saw one itself.
    #[test]
    fn the_next_watcher_lets_go_of_an_excluded_game() {
        use crate::engine::EngineMsg;
        // This very test is the game.
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let rule = GameRule { name: "Not a game".into(), matcher: me, action: GameAction::BufferOnly };
        let mut watch = Watch { games: Games { rules: vec![rule], detect_launchers: false, ..Games::default() }, detect_games: true, fast: true, blocked: Vec::new(), audio_games: false };
        for (excluded, want) in [(None, Some("Not a game")), (Some("not a game"), None)] {
            watch.games.excluded = excluded.map(str::to_string).into_iter().collect();
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            run(watch.clone(), tx, stop.clone());
            let until = Instant::now() + Duration::from_secs(10);
            let said = loop {
                match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(EngineMsg::Game(g)) => break g.map(|g| g.name),
                    Ok(_) => {}
                    Err(e) => panic!("nothing said with {excluded:?}: {e}"),
                }
            };
            stop.store(true, Ordering::Relaxed);
            assert_eq!(said.as_deref(), want);
        }
    }

    #[test]
    fn window_class_rule() {
        let mut cfg = Games::default();
        cfg.rules.push(GameRule { name: "Minecraft".into(), matcher: "minecraft".into(), action: GameAction::BufferOnly });
        let w = WindowInfo { class: "Minecraft* 1.21".into(), focused: true, ..Default::default() };
        assert_eq!(detect_in(&[], &[w], &cfg, vec![]).unwrap().name, "Minecraft");
    }

    #[test]
    fn steam_environment_names_native_games() {
        let mut game = p("hl2_linux", &["/steam/hl2_linux"]);
        game.steam_app = Some(440);
        let mut ctx = Context::default();
        ctx.steam_names.insert(440, Some("Team Fortress 2".into()));
        let g = detect(&Snapshot { procs: &[game], windows: &[] }, &Games::default(), &mut ctx).unwrap();
        assert_eq!(g.name, "Team Fortress 2");
        // Steam itself carries no game id and is never the game.
        let mut steam = p("steam", &["/usr/bin/steam"]);
        steam.steam_app = Some(440);
        assert_eq!(detect(&Snapshot { procs: &[steam], windows: &[] }, &Games::default(), &mut ctx), None);
    }

    #[test]
    fn flatpak_games_by_desktop_entry_and_known_list() {
        let entry = parse_desktop("[Desktop Entry]\nType=Application\nName=Sober\nExec=/usr/bin/flatpak run --branch=stable --command=sober org.vinegarhq.Sober\nCategories=Game;\nX-Flatpak=org.vinegarhq.Sober\n").unwrap();
        assert_eq!(entry.flatpak.as_deref(), Some("org.vinegarhq.Sober"));
        assert!(entry.is_game);
        let mut sober = p("sober", &["/app/bin/sober"]);
        sober.sandbox = Some(Sandbox::Flatpak("org.vinegarhq.Sober".into()));
        assert_eq!(detect_in(std::slice::from_ref(&sober), &[], &Games::default(), vec![entry]).unwrap().name, "Sober");
        // Without its desktop entry, the known-games list still names it.
        assert_eq!(detect_in(&[sober], &[], &Games::default(), vec![]).unwrap().name, "Roblox");
    }

    #[test]
    fn launchers_are_not_games() {
        let steam = parse_desktop("[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam %U\nCategories=Network;FileTransfer;Game;\n").unwrap();
        let lutris = parse_desktop("[Desktop Entry]\nType=Application\nName=Lutris\nExec=lutris %U\nCategories=Game;\n").unwrap();
        let procs = [p("steam", &["/usr/bin/steam"]), p("lutris", &["/usr/bin/python3", "/usr/bin/lutris"])];
        assert_eq!(detect_in(&procs, &[], &Games::default(), vec![steam, lutris]), None);
    }

    #[test]
    fn native_game_by_desktop_entry_and_window() {
        let e = parse_desktop("[Desktop Entry]\nType=Application\nName=SuperTuxKart\nExec=env FOO=1 supertuxkart\nCategories=Game;ArcadeGame;\nStartupWMClass=supertuxkart\n").unwrap();
        assert_eq!(e.exec.as_deref(), Some("supertuxkart"));
        let g = detect_in(&[p("supertuxkart", &["/usr/bin/supertuxkart"])], &[], &Games::default(), vec![e.clone()]).unwrap();
        assert_eq!(g.name, "SuperTuxKart");
        // A window alone (process hidden by a sandbox) is enough too.
        let w = WindowInfo { class: "supertuxkart".into(), ..Default::default() };
        assert_eq!(detect_in(&[], &[w], &Games::default(), vec![e]).unwrap().name, "SuperTuxKart");
    }

    #[test]
    fn the_focused_game_wins() {
        let mut a = p("x", &["Z:\\a\\Hades.exe"]);
        a.pid = 10;
        let mut b = p("y", &["Z:\\b\\Celeste.exe"]);
        b.pid = 20;
        let w = WindowInfo { class: "celeste.exe".into(), pid: Some(20), focused: true, ..Default::default() };
        assert_eq!(detect_in(&[a.clone(), b.clone()], &[w], &Games::default(), vec![]).unwrap().name, "Celeste");
        let w = WindowInfo { class: "hades.exe".into(), pid: Some(10), focused: true, ..Default::default() };
        assert_eq!(detect_in(&[a, b], &[w], &Games::default(), vec![]).unwrap().name, "Hades");
    }

    #[test]
    fn sandboxes_from_cgroups() {
        assert_eq!(sandbox_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.vinegarhq.Sober-12345.scope"), Some(Sandbox::Flatpak("org.vinegarhq.Sober".into())));
        assert_eq!(sandbox_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.steam.steam-abcd.scope"), Some(Sandbox::Snap("steam".into())));
        assert_eq!(sandbox_from_cgroup("0::/user.slice/user-1000.slice/session-2.scope"), None);
    }

    #[test]
    fn game_in_front_follows_focus() {
        let cfg = Games::default();
        let wine = Proc { pid: 20, comm: "celeste.exe".into(), args: vec!["Z:\\games\\Celeste.exe".into()], ..Default::default() };
        let mut ctx = Context::default();
        let game_win = WindowInfo { class: "celeste.exe".into(), pid: Some(20), focused: true, ..Default::default() };
        let (g, front) = detect_in_front(&Snapshot { procs: std::slice::from_ref(&wine), windows: std::slice::from_ref(&game_win) }, &cfg, &mut ctx);
        assert!(g.is_some());
        assert_eq!(front, Some(true));
        let other = WindowInfo { class: "org.kde.dolphin".into(), focused: true, ..Default::default() };
        let back = WindowInfo { focused: false, ..game_win.clone() };
        assert_eq!(detect_in_front(&Snapshot { procs: std::slice::from_ref(&wine), windows: &[back.clone(), other] }, &cfg, &mut ctx).1, Some(false));
        // Fullscreen on another monitor still counts as in front.
        let full = WindowInfo { fullscreen: true, ..back.clone() };
        let other = WindowInfo { class: "kitty".into(), focused: true, ..Default::default() };
        assert_eq!(detect_in_front(&Snapshot { procs: std::slice::from_ref(&wine), windows: &[full, other] }, &cfg, &mut ctx).1, Some(true));
        // No focus information at all.
        assert_eq!(detect_in_front(&Snapshot { procs: &[wine], windows: &[back] }, &cfg, &mut ctx).1, None);
    }

    #[test]
    fn blocked_apps_in_front() {
        let blocked = vec!["keepassxc".to_string(), "signal".to_string()];
        let kp = WindowInfo { class: "org.keepassxc.KeePassXC".into(), focused: true, ..Default::default() };
        assert_eq!(blocked_app(&blocked, &[], std::slice::from_ref(&kp)), Some("keepassxc".into()));
        let behind = WindowInfo { focused: false, ..kp.clone() };
        let game = WindowInfo { class: "cs2".into(), focused: true, ..Default::default() };
        assert_eq!(blocked_app(&blocked, &[], &[behind.clone(), game]), None, "a blocked app behind the game is fine");
        // By process, through the window's pid (X11).
        let sig = Proc { pid: 5, comm: "signal-desktop".into(), ..Default::default() };
        let w = WindowInfo { class: "Electron".into(), pid: Some(5), focused: true, ..Default::default() };
        assert_eq!(blocked_app(&blocked, std::slice::from_ref(&sig), &[w]), Some("signal".into()));
        // No focus information: running at all is enough.
        assert_eq!(blocked_app(&blocked, &[sig], &[]), Some("signal".into()));
        assert_eq!(blocked_app(&blocked, &[], &[behind]), Some("keepassxc".into()));
        assert_eq!(blocked_app(&[], &[], &[kp]), None);
    }

    #[test]
    fn stat_parsing_handles_spaces_in_names() {
        let stat = "1234 (Web Content) S 1200 1234 1200 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 30 0 98765 1000000 2000 18446744073709551615";
        assert_eq!(parse_stat(stat), Some((1200, 98765)));
    }

    #[test]
    fn scans_own_processes() {
        let procs = read_procs();
        let me = std::process::id();
        assert!(procs.iter().any(|p| p.pid == me), "the test process is listed");
    }
}
