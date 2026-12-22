//! Public links to clips, on the UI side: what each clip's link is doing,
//! and what the user is told. The work is in [`cinder_engine::link`].

use crate::app::{Cinder, Message, ToastKind};
use crate::library;
use cinder_engine::link::{self, Stage};
use iced::futures::{SinkExt, Stream};
use iced::{Subscription, Task};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// One clip's link.
#[derive(Debug, Clone)]
pub enum LinkUi {
    Working {
        /// Tells this attempt's messages from a cancelled one's.
        id: u64,
        stage: Stage,
        cancel: Arc<AtomicBool>,
    },
    /// Anyone with this address can watch.
    Live(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum LinkMsg {
    /// Make a link to a clip, with only these audio tracks if given.
    Make(PathBuf, Option<Vec<usize>>),
    Progress(PathBuf, u64, Stage),
    Done(PathBuf, u64, Result<String, String>),
    Cancel(PathBuf),
    Copy(PathBuf),
    Stop(PathBuf),
    /// The tunnel closed by itself: every link is dead.
    Lost,
    /// Look again whether cloudflared is installed.
    Recheck,
    CopyInstallCommand,
}

fn msg(m: LinkMsg) -> Message {
    Message::Link(m)
}

pub fn subscription() -> Subscription<Message> {
    fn lost() -> impl Stream<Item = Message> {
        iced::stream::channel(1, async |mut out| {
            let mut rx = link::on_lost();
            while rx.recv().await.is_some() {
                if out.send(msg(LinkMsg::Lost)).await.is_err() {
                    break;
                }
            }
        })
    }
    Subscription::run(lost)
}

/// How to install cloudflared here: a command for distributions that
/// package it, else Cloudflare's own instructions.
pub fn install_command() -> Option<&'static str> {
    static COMMAND: std::sync::LazyLock<Option<&'static str>> = std::sync::LazyLock::new(|| command_for(&std::fs::read_to_string("/etc/os-release").unwrap_or_default()));
    *COMMAND
}

pub const INSTALL_PAGE: &str = "https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/";

fn command_for(os_release: &str) -> Option<&'static str> {
    let is = |name: &str| {
        os_release
            .lines()
            .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
            .any(|v| v.trim_matches(['"', '\'']).split_whitespace().any(|w| w == name))
    };
    if is("arch") {
        Some("sudo pacman -S cloudflared")
    } else if is("nixos") {
        Some("nix profile install nixpkgs#cloudflared")
    } else {
        None
    }
}

pub fn update(app: &mut Cinder, m: LinkMsg) -> Task<Message> {
    match m {
        LinkMsg::Make(clip, audio) => {
            if matches!(app.links.get(&clip), Some(LinkUi::Working { .. })) {
                return Task::none();
            }
            static IDS: AtomicU64 = AtomicU64::new(0);
            let id = IDS.fetch_add(1, Ordering::Relaxed);
            let cancel = Arc::new(AtomicBool::new(false));
            app.links.insert(clip.clone(), LinkUi::Working { id, stage: Stage::Video(0.0), cancel: cancel.clone() });
            let title = app.library.iter().find(|i| i.path == clip).map(|i| i.display_title()).unwrap_or_else(|| "Clip".into());
            let req = link::Request { clip: clip.clone(), title, audio };
            let (tx, rx) = tokio::sync::mpsc::channel::<Message>(8);
            let started = std::thread::Builder::new().name("cinder-link".into()).spawn(move || {
                let mut last = -1.0;
                let res = link::create(&req, &cancel, |s| {
                    if let Stage::Video(p) = s {
                        if p - last < 0.01 {
                            return;
                        }
                        last = p;
                    }
                    let _ = tx.try_send(msg(LinkMsg::Progress(req.clip.clone(), id, s)));
                });
                let _ = tx.blocking_send(msg(LinkMsg::Done(req.clip.clone(), id, res)));
            });
            if let Err(e) = started {
                return update(app, LinkMsg::Done(clip, id, Err(e.to_string())));
            }
            return Task::run(iced::futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) }), |m| m);
        }
        LinkMsg::Progress(clip, of, s) => {
            if let Some(LinkUi::Working { id, stage, .. }) = app.links.get_mut(&clip)
                && *id == of
            {
                *stage = s;
            }
        }
        LinkMsg::Done(clip, of, res) => {
            // Cancelled meanwhile: a link that was made anyway is not wanted.
            if !matches!(app.links.get(&clip), Some(LinkUi::Working { id, .. }) if *id == of) {
                return res.map_or_else(|_| Task::none(), stop_in_background);
            }
            // The tunnel may have closed between then and now.
            let res = res.and_then(|url| if link::is_live(&url) { Ok(url) } else { Err("The Cloudflare tunnel closed again. Try once more.".into()) });
            match res {
                Ok(url) => {
                    app.links.insert(clip.clone(), LinkUi::Live(url));
                    if app.window.is_some() {
                        return update(app, LinkMsg::Copy(clip));
                    }
                }
                Err(e) => {
                    tracing::warn!("public link: {e}");
                    app.toast(ToastKind::Error, "Could not make the link", &e, None);
                    app.links.insert(clip, LinkUi::Failed(e));
                }
            }
        }
        LinkMsg::Cancel(clip) => {
            if let Some(LinkUi::Working { cancel, .. }) = app.links.get(&clip) {
                cancel.store(true, Ordering::Relaxed);
                app.links.remove(&clip);
            }
        }
        LinkMsg::Copy(clip) => {
            if let Some(LinkUi::Live(url)) = app.links.get(&clip) {
                let url = url.clone();
                app.toast(ToastKind::Info, "Public link copied", "It works while Cinder is open.", None);
                return iced::clipboard::write(url);
            }
        }
        LinkMsg::Stop(clip) => {
            if let Some(url) = stopped(app, &clip) {
                app.toast(ToastKind::Info, "Link stopped", "The clip is no longer public.", None);
                return stop_in_background(url);
            }
        }
        LinkMsg::Lost => {
            let n = app.links.len();
            app.links.retain(|_, l| !matches!(l, LinkUi::Live(url) if !link::is_live(url)));
            if app.links.len() < n {
                let (title, body) = ("Public links stopped working", "The Cloudflare tunnel closed. Make a new link to share again.");
                if app.window.is_some() {
                    app.toast(ToastKind::Error, title, body, None);
                } else {
                    crate::notify::send(title.into(), body.into(), crate::notify::About::Nothing);
                }
            }
        }
        LinkMsg::Recheck => app.cloudflared = link::cloudflared().is_some(),
        LinkMsg::CopyInstallCommand => {
            if let Some(c) = install_command() {
                app.toast(ToastKind::Info, "Command copied", "Paste it into a terminal, then come back.", None);
                return iced::clipboard::write(c.to_string());
            }
        }
    }
    Task::none()
}

/// Forget a clip's link; its address if it was public.
fn stopped(app: &mut Cinder, clip: &Path) -> Option<String> {
    match app.links.remove(clip) {
        Some(LinkUi::Live(url)) => Some(url),
        Some(LinkUi::Working { cancel, .. }) => {
            cancel.store(true, Ordering::Relaxed);
            None
        }
        _ => None,
    }
}

fn stop_in_background(url: String) -> Task<Message> {
    Task::future(async move {
        let _ = tokio::task::spawn_blocking(move || link::stop(&url)).await;
    })
    .discard()
}

/// The clip's file is gone or no longer what was shared: so is its link.
pub fn drop_link(app: &mut Cinder, clip: &Path) -> Task<Message> {
    stopped(app, clip).map_or_else(Task::none, stop_in_background)
}

/// Drop the links of clips that were deleted or moved.
pub fn drop_missing(app: &mut Cinder) -> Task<Message> {
    let gone: Vec<PathBuf> = app.links.keys().filter(|p| !p.exists()).cloned().collect();
    Task::batch(gone.iter().map(|p| drop_link(app, p)).collect::<Vec<_>>())
}

/// A clip is about to be renamed: its link goes on working under the new
/// name. (One still being made is cancelled: it is being read by its old
/// name.) Follow with [`renamed`] once the file has moved.
pub fn renaming(app: &mut Cinder, from: &Path, to: &Path) {
    match app.links.remove(from) {
        Some(l @ LinkUi::Live(_)) => _ = app.links.insert(to.to_path_buf(), l),
        Some(LinkUi::Working { cancel, .. }) => cancel.store(true, Ordering::Relaxed),
        _ => {}
    }
}

/// The rename went through, or failed, which ends the link (its `url`) so
/// it can't go on unseen.
pub fn renamed(from: &Path, url: Option<String>, result: &Result<PathBuf, String>) {
    match result {
        Ok(to) => {
            let title = library::readable_stem(&to.file_stem().unwrap_or_default().to_string_lossy());
            link::renamed(from, to, (!title.is_empty()).then_some(title));
        }
        Err(_) => {
            if let Some(url) = url {
                link::stop(&url);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_command_fits_the_distribution() {
        assert_eq!(command_for("NAME=\"Arch Linux\"\nID=arch\n"), Some("sudo pacman -S cloudflared"));
        assert_eq!(command_for("ID=cachyos\nID_LIKE=\"arch\"\n"), Some("sudo pacman -S cloudflared"));
        assert_eq!(command_for("ID=ubuntu\nID_LIKE=debian\n"), None, "not in Ubuntu's own packages");
        assert_eq!(command_for("NAME=archer\nID=fedora"), None);
        assert_eq!(command_for(""), None);
    }
}
