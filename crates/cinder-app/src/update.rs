//! Asks GitHub whether a newer Cinder has been released (see
//! `cinder_core::update` for the parsing and version rules). Uses `curl`,
//! which every desktop Linux has, so Cinder carries no HTTP stack for one
//! request a day. Nothing about the user is sent: just the version, in the
//! user agent GitHub asks API clients for.

use cinder_core::update::{self, Release};

/// What the last check found.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Failed(String),
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The newest release, if it is newer than this build. Blocking.
pub fn check() -> Result<Option<Release>, String> {
    let out = std::process::Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--location", "--max-time", "10"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--header", &format!("User-Agent: Cinder-Capture/{VERSION}")])
        .arg(update::latest_release_api())
        .output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "curl is not installed".to_owned() } else { format!("could not run curl: {e}") })?;
    if !out.status.success() {
        // 22 is curl's "HTTP error". GitHub answers 404 when the repository
        // has no published release yet, or isn't public.
        if out.status.code() == Some(22) && String::from_utf8_lossy(&out.stderr).contains("404") {
            return Err(format!("no release is published at github.com/{} yet (or the repository isn't public)", update::REPO));
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("curl: ").to_owned();
        return Err(if err.is_empty() { "no answer from GitHub".into() } else { err });
    }
    let release = update::parse_latest(&String::from_utf8_lossy(&out.stdout))?;
    Ok(update::is_newer(&release.version, VERSION).then_some(release))
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}
