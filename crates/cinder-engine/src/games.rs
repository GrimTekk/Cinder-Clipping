//! Game detection.
//!
//! Every two seconds the process list is scanned for:
//! 1. your own rules (process name or Hyprland window class),
//! 2. Steam games (`SteamLaunch AppId=N`, named from the app manifest),
//! 3. Windows games under Wine / Proton / Lutris / Heroic (`*.exe`).
//!
//! On Hyprland the active window class is read from its IPC socket so rules
//! can match native games by window class too.

use cinder_core::config::{GameAction, Games};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGame {
    pub name: String,
    pub action: GameAction,
    /// Lower-case process name, used for audio isolation.
    pub process: String,
}

/// Wine/Proton helper executables that are never "the game".
const NOT_GAMES: [&str; 28] = [
    "steam.exe", "steamwebhelper.exe", "steamerrorreporter.exe", "explorer.exe", "services.exe", "winedevice.exe",
    "plugplay.exe", "svchost.exe", "rpcss.exe", "conhost.exe", "start.exe", "rundll32.exe", "tabtip.exe", "wineboot.exe",
    "winemenubuilder.exe", "epicgameslauncher.exe", "epicwebhelper.exe", "eosoverlayrenderer-win64-shipping.exe",
    "galaxyclient.exe", "galaxyclient helper.exe", "ubisoftconnect.exe", "upc.exe", "eadesktop.exe", "battle.net.exe",
    "crashpad_handler.exe", "unitycrashhandler64.exe", "crashreportclient.exe", "easyanticheat.exe",
];

/// One process as seen in /proc.
#[derive(Debug, Clone)]
pub struct Proc {
    pub comm: String,
    pub args: Vec<String>,
}

pub fn read_procs() -> Vec<Proc> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else { return out };
    for e in entries.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let dir = e.path();
        let Ok(raw) = std::fs::read(dir.join("cmdline")) else { continue };
        if raw.is_empty() {
            continue;
        }
        let args = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default().trim().to_owned();
        out.push(Proc { comm, args });
    }
    out
}

/// Steam app id if this is a Steam launch wrapper.
pub fn steam_app_id(p: &Proc) -> Option<u32> {
    if !p.args.iter().any(|a| a.ends_with("SteamLaunch") || a == "SteamLaunch") {
        return None;
    }
    p.args.iter().find_map(|a| a.strip_prefix("AppId=")).and_then(|id| id.parse().ok())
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
    if NOT_GAMES.contains(&lower.as_str()) || lower.contains("launcher") || lower.contains("setup") || lower.contains("install") {
        return None;
    }
    Some(file)
}

fn pretty_exe_name(file: &str) -> String {
    let stem = file.trim_end_matches(".exe").trim_end_matches(".EXE");
    let stem = stem.trim_end_matches("-Win64-Shipping").trim_end_matches("_x64").trim_end_matches("64");
    stem.replace(['_', '-'], " ").trim().to_owned()
}

/// Steam library folders (the main one plus any in libraryfolders.vdf).
fn steam_libraries() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    let mut roots = vec![home.join(".local/share/Steam"), home.join(".steam/steam"), home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam")];
    let mut libs = Vec::new();
    for r in roots.drain(..) {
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

fn steam_name(app_id: u32, libs: &[PathBuf], cache: &mut HashMap<u32, Option<String>>) -> Option<String> {
    cache
        .entry(app_id)
        .or_insert_with(|| {
            libs.iter().find_map(|lib| {
                let text = std::fs::read_to_string(lib.join(format!("appmanifest_{app_id}.acf"))).ok()?;
                vdf_values(&text, "name").into_iter().next()
            })
        })
        .clone()
}

/// Decide the current game from the process list and the focused window class.
pub fn detect(procs: &[Proc], active_class: Option<&str>, cfg: &Games, libs: &[PathBuf], cache: &mut HashMap<u32, Option<String>>) -> Option<DetectedGame> {
    // 1. User rules win, by process name/args or window class.
    for rule in &cfg.rules {
        let m = rule.matcher.trim().to_ascii_lowercase();
        if m.is_empty() {
            continue;
        }
        let proc_hit = procs.iter().find(|p| {
            p.comm.to_ascii_lowercase().contains(&m) || p.args.first().is_some_and(|a| a.to_ascii_lowercase().contains(&m))
        });
        let class_hit = active_class.is_some_and(|c| c.to_ascii_lowercase().contains(&m));
        if proc_hit.is_some() || class_hit {
            if rule.action == GameAction::Ignore {
                continue;
            }
            return Some(DetectedGame {
                name: rule.name.clone(),
                action: rule.action,
                process: proc_hit.map(|p| p.comm.to_ascii_lowercase()).unwrap_or_else(|| m.clone()),
            });
        }
    }
    if !cfg.detect_launchers {
        return None;
    }
    let ignored = |name: &str| {
        cfg.rules.iter().any(|r| r.action == GameAction::Ignore && !r.matcher.is_empty() && name.to_ascii_lowercase().contains(&r.matcher.to_ascii_lowercase()))
    };
    // 2. Steam.
    for p in procs {
        if let Some(id) = steam_app_id(p) {
            // Steam's own tools (Proton, runtimes) launch with low app ids too; skip
            // ones without a manifest name.
            if let Some(name) = steam_name(id, libs, cache) {
                if name.to_ascii_lowercase().contains("proton") || name.to_ascii_lowercase().contains("runtime") || ignored(&name) {
                    continue;
                }
                return Some(DetectedGame { name, action: cfg.default_action, process: p.comm.to_ascii_lowercase() });
            }
        }
    }
    // 3. Wine / Proton executables.
    for p in procs {
        if let Some(exe) = wine_exe(p) {
            let name = pretty_exe_name(&exe);
            if name.is_empty() || ignored(&name) {
                continue;
            }
            return Some(DetectedGame { name, action: cfg.default_action, process: exe.to_ascii_lowercase() });
        }
    }
    None
}

/// Hyprland: the class of the focused window, via `hyprctl -j activewindow`'s socket.
fn hyprland_active_class() -> Option<String> {
    use std::io::{Read, Write};
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let path = Path::new(&runtime).join("hypr").join(sig).join(".socket.sock");
    let mut s = std::os::unix::net::UnixStream::connect(path).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(300))).ok()?;
    s.write_all(b"activewindow").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    // Plain-text reply: lines like "\tclass: steam_app_1245620"
    out.lines().find_map(|l| l.trim().strip_prefix("class: ").map(str::to_owned))
}

/// Run detection every 2 s; sends a message only when the game changes.
pub fn run(cfg: Games, tx: Sender<crate::engine::EngineMsg>, stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("cinder-games".into())
        .spawn(move || {
            let libs = steam_libraries();
            let mut cache = HashMap::new();
            let mut current: Option<DetectedGame> = None;
            while !stop.load(Ordering::Relaxed) {
                let procs = read_procs();
                let class = hyprland_active_class();
                let found = detect(&procs, class.as_deref(), &cfg, &libs, &mut cache);
                if found != current {
                    current = found.clone();
                    if tx.send(crate::engine::EngineMsg::Game(found)).is_err() {
                        break;
                    }
                }
                for _ in 0..20 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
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
        Proc { comm: comm.into(), args: args.iter().map(|s| s.to_string()).collect() }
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
        let g = detect(&procs, None, &cfg, &[], &mut HashMap::new()).unwrap();
        assert_eq!(g.name, "Counter-Strike 2");
        assert_eq!(g.action, GameAction::AutoRecord);

        cfg.rules = vec![GameRule { name: "".into(), matcher: "hades".into(), action: GameAction::Ignore }];
        assert_eq!(detect(&procs[1..], None, &cfg, &[], &mut HashMap::new()), None);
    }

    #[test]
    fn window_class_rule() {
        let mut cfg = Games::default();
        cfg.rules.push(GameRule { name: "Minecraft".into(), matcher: "minecraft".into(), action: GameAction::BufferOnly });
        let g = detect(&[], Some("Minecraft* 1.21"), &cfg, &[], &mut HashMap::new()).unwrap();
        assert_eq!(g.name, "Minecraft");
    }
}
