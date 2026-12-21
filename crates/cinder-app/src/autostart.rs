//! Starting with the desktop session: a standard XDG autostart entry
//! (`~/.config/autostart/dev.cinder.Capture.desktop`), which every Linux
//! desktop reads at login. It runs this very binary (or the Flatpak), and
//! Cinder's own "Start hidden in the tray" setting decides whether the
//! window shows.

use cinder_core::brand::{APP_DISPLAY_NAME, APP_RDNN};
use std::path::PathBuf;

fn entry_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join(format!("{APP_RDNN}.desktop")))
}

/// What the entry runs: the Flatpak when running as one, else this binary.
fn command() -> String {
    if let Ok(id) = std::env::var("FLATPAK_ID") {
        return format!("flatpak run {id}");
    }
    let exe = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()).map(|p| p.display().to_string()).unwrap_or_else(|| "cinder".into());
    // Quoted, in case the path has spaces.
    format!("\"{}\"", exe.replace('"', "\\\""))
}

fn contents() -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={APP_DISPLAY_NAME}\nComment=Keep the replay buffer running from login\nExec={}\nIcon=cinder\nTerminal=false\nX-GNOME-Autostart-enabled=true\nX-KDE-autostart-after=panel\n",
        command()
    )
}

/// Make the entry match `enabled` (writing it again when the binary moved).
pub fn apply(enabled: bool) -> Result<(), String> {
    let Some(path) = entry_path() else { return Err("no home folder".into()) };
    if enabled {
        let want = contents();
        if std::fs::read_to_string(&path).ok().as_deref() == Some(want.as_str()) {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, want).map_err(|e| e.to_string())
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_runs_this_binary() {
        let c = contents();
        assert!(c.starts_with("[Desktop Entry]\n"));
        assert!(c.contains("\nExec=\""), "{c}");
        assert!(c.contains("Type=Application"));
    }
}
