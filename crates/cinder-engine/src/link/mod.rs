//! Public links to clips. A small web server that only this PC can reach
//! ([`server`]) is put on the internet by `cloudflared`'s free quick tunnel
//! ([`tunnel`]). Links work while Cinder runs, or until they are stopped:
//! nothing is uploaded, and the tunnel exists only while a link does.
//!
//! `cloudflared` is the user's to install; Cinder never downloads it.

mod server;
mod tunnel;

use crate::media::{share, thumbs};
use server::{Item, Server};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tunnel::Tunnel;

/// What is happening while a link is made.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    /// Making a version browsers can play, 0..1.
    Video(f32),
    /// Opening the tunnel.
    Tunnel,
}

/// What to share, and how it is named.
#[derive(Debug, Clone)]
pub struct Request {
    pub clip: PathBuf,
    pub title: String,
    /// The audio tracks to keep, mixed; `None` for all of them.
    pub audio: Option<Vec<usize>>,
}

struct Live {
    server: Server,
    tunnel: Tunnel,
    /// Token of each clip shared.
    links: HashMap<PathBuf, String>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
/// Held while a tunnel is being opened, so two links share one.
static OPENING: Mutex<()> = Mutex::new(());
static LOST: Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>> = Mutex::new(None);
/// Set once Cinder is quitting: no tunnel may open after that.
static CLOSED: AtomicBool = AtomicBool::new(false);

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The installed `cloudflared`, if there is one.
pub fn cloudflared() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("cloudflared")).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Told each time the tunnel closes by itself, which ends every link.
pub fn on_lost() -> tokio::sync::mpsc::UnboundedReceiver<()> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    *LOST.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    rx
}

/// This process's own folder of copies.
fn copies() -> PathBuf {
    all_copies().join(std::process::id().to_string())
}

fn all_copies() -> PathBuf {
    cinder_core::Config::cache_dir().join("links")
}

/// Put a clip on a public link and return its address. Blocking.
pub fn create(req: &Request, cancel: &AtomicBool, mut stage: impl FnMut(Stage)) -> Result<String, String> {
    let program = cloudflared().ok_or("cloudflared isn't installed.")?;
    let (video, thumb, info) = playable(req, cancel, |p| stage(Stage::Video(p)))?;
    stage(Stage::Tunnel);
    let _opening = OPENING.lock().unwrap_or_else(|e| e.into_inner());
    if live().is_none() {
        let server = Server::start().map_err(|e| format!("The local server couldn't start: {e}"))?;
        let tunnel = Tunnel::open(&program, server.port(), cancel, tunnel_ended)?;
        server.set_base(Some(tunnel.url.clone()));
        *live() = Some(Live { server, tunnel, links: HashMap::new() });
    }
    let mut guard = live();
    let l = guard.as_mut().ok_or("The tunnel closed again. Try once more.")?;
    // Checked under the lock `close_all` and `tunnel_ended` take.
    if CLOSED.load(Ordering::SeqCst) || cancel.load(Ordering::Relaxed) || l.tunnel.ended() {
        let unused = if l.links.is_empty() || l.tunnel.ended() { guard.take() } else { None };
        drop(guard);
        drop(unused);
        return Err(if cancel.load(Ordering::Relaxed) { "Cancelled".into() } else { "The tunnel closed again. Try once more.".to_string() });
    }
    let item = Item { video, thumb, title: req.title.clone(), width: info.width, height: info.height, duration: info.duration, source: req.clip.clone() };
    // The same clip shared again (say with other tracks) replaces its link.
    if let Some(old) = l.links.remove(&req.clip) {
        l.server.revoke(&old);
    }
    let token = l.server.share(item).map_err(|e| e.to_string())?;
    let url = format!("{}/c/{token}", l.tunnel.url);
    l.links.insert(req.clip.clone(), token);
    Ok(url)
}

/// A shared clip's file was renamed. Its link stays the same.
pub fn renamed(from: &Path, to: &Path, title: Option<String>) {
    if let Some(l) = live().as_mut()
        && let Some(token) = l.links.remove(from)
    {
        l.server.renamed(&token, from, to, title);
        l.links.insert(to.to_path_buf(), token);
    }
}

/// Whether this address, made by [`create`], still works.
pub fn is_live(url: &str) -> bool {
    live().as_ref().is_some_and(|l| !l.tunnel.ended() && l.links.values().any(|t| url == format!("{}/c/{t}", l.tunnel.url)))
}

/// Stop one link, by its address: a newer link to the same clip stays. The
/// tunnel closes with the last one.
pub fn stop(url: &str) {
    let mut guard = live();
    let Some(l) = guard.as_mut() else { return };
    let prefix = format!("{}/c/", l.tunnel.url);
    if let Some(token) = url.strip_prefix(prefix.as_str()) {
        l.links.retain(|_, t| t != token);
        l.server.revoke(token);
    }
    let unused = if l.links.is_empty() { guard.take() } else { None };
    drop(guard);
    // Ends transfers and the tunnel; not under the lock, as it takes a moment.
    drop(unused);
}

/// Stop every link for good: Cinder is quitting.
pub fn close_all() {
    CLOSED.store(true, Ordering::SeqCst);
    let old = live().take();
    drop(old);
    let _ = std::fs::remove_dir_all(copies());
}

/// Remove copies left by a Cinder that crashed, not those of one running.
pub fn clean_up() {
    for e in std::fs::read_dir(all_copies()).into_iter().flatten().flatten() {
        if !Path::new("/proc").join(e.file_name()).exists() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The tunnel `id` closed by itself (crashed, or was killed).
fn tunnel_ended(id: u64) {
    let mut guard = live();
    if guard.as_ref().is_none_or(|l| l.tunnel.id != id) {
        return;
    }
    let old = guard.take();
    drop(guard);
    let had_links = old.as_ref().is_some_and(|l| !l.links.is_empty());
    drop(old);
    if had_links && let Some(tx) = LOST.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(());
    }
}

/// The clip as browsers and Discord can play it (itself if it already is,
/// else a full-quality copy), and a still for the preview.
fn playable(req: &Request, cancel: &AtomicBool, progress: impl FnMut(f32)) -> Result<(PathBuf, Option<PathBuf>, thumbs::MediaInfo), String> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(&req.clip).map_err(|_| "The clip was moved or deleted.")?;
    let info = thumbs::info(&req.clip).map_err(|e| format!("The clip can't be read: {e}"))?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&req.clip, meta.len(), meta.modified().ok(), &req.audio).hash(&mut h);
    let base = copies().join(format!("{:016x}", h.finish()));
    std::fs::create_dir_all(copies()).map_err(|e| format!("{}: {e}", copies().display()))?;
    let video = if req.audio.is_none() && share::plays_in_browsers(&req.clip, &info) {
        req.clip.clone()
    } else {
        let out = base.with_extension("mp4");
        if !out.exists() {
            share::web_copy(&req.clip, &out, &info, req.audio.as_deref(), cancel, progress)?;
        }
        out
    };
    let thumb = base.with_extension("jpg");
    let made = thumb.exists() || still(&req.clip, &thumb).inspect_err(|e| tracing::info!("no still for the link: {e}")).is_ok();
    Ok((video, made.then_some(thumb), info))
}

fn still(clip: &Path, to: &Path) -> Result<(), String> {
    let t = thumbs::poster(clip, 720).map_err(|e| e.to_string())?;
    let img = image::RgbaImage::from_raw(t.width, t.height, t.rgba).ok_or("bad size")?;
    image::DynamicImage::ImageRgba8(img).to_rgb8().save_with_format(to, image::ImageFormat::Jpeg).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// The whole path with a stand-in `cloudflared` (a script that prints
    /// what the real one does): link made, served, stopped, tunnel gone;
    /// and a tunnel that dies ends the links and says so.
    #[test]
    fn links_live_and_die_with_their_tunnel() {
        let dir = std::env::temp_dir().join(format!("cinder-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let clip = dir.join("clip.mkv");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=1", "-f", "lavfi", "-i", "sine=d=1", "-f", "lavfi", "-i", "sine=d=1"])
            .args(["-map", "0", "-map", "1", "-map", "2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let fake = dir.join("bin/cloudflared");
        std::fs::write(&fake, "#!/bin/sh\necho \"$@\" > \"$0.args\"\necho 'INF Requesting new quick Tunnel on trycloudflare.com...' >&2\necho 'INF |  https://made-up-words-here.trycloudflare.com  |' >&2\necho 'INF Registered tunnel connection connIndex=0' >&2\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut lost = on_lost();

        // `create` with the pieces that depend on the machine put in by hand.
        let open = || {
            let server = Server::start().unwrap();
            let port = server.port();
            let tunnel = Tunnel::open_unchecked(&fake, port, &AtomicBool::new(false), tunnel_ended).unwrap();
            assert_eq!(tunnel.url, "https://made-up-words-here.trycloudflare.com");
            let pid = tunnel.pid();
            let out = dir.join("copy.mp4");
            let info = thumbs::info(&clip).unwrap();
            assert!(!share::plays_in_browsers(&clip, &info));
            share::web_copy(&clip, &out, &info, None, &AtomicBool::new(false), |_| {}).unwrap();
            assert!(share::plays_in_browsers(&out, &thumbs::info(&out).unwrap()));
            let token = server.share(Item { video: out, thumb: None, title: "x".into(), width: 1, height: 1, duration: 1.0, source: clip.clone() }).unwrap();
            *live() = Some(Live { server, tunnel, links: HashMap::from([(clip.clone(), token.clone())]) });
            (port, token, pid)
        };
        let url = |token: &str| format!("https://made-up-words-here.trycloudflare.com/c/{token}");
        let get = |port: u16, token: &str| {
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
            write!(s, "GET /v/{token}.mp4 HTTP/1.1\r\nHost: x\r\n\r\n").ok()?;
            let mut got = Vec::new();
            s.read_to_end(&mut got).ok()?;
            Some(String::from_utf8_lossy(got.get(..12)?).into_owned())
        };
        let running = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "));

        let (port, token, pid) = open();
        assert!(std::fs::read_to_string(dir.join("bin/cloudflared.args")).unwrap().contains(&format!("--url http://127.0.0.1:{port}")));
        assert_eq!(get(port, &token).unwrap(), "HTTP/1.1 200");
        assert!(running(pid) && is_live(&url(&token)));
        stop(&url("an-older-link"));
        assert!(running(pid) && is_live(&url(&token)), "only the link named is stopped");
        stop(&url(&token));
        assert!(!is_live(&url(&token)));
        assert!(!running(pid), "the tunnel closes with the last link");
        assert_eq!(get(port, &token), None);
        assert!(lost.try_recv().is_err(), "stopping is not losing");

        let (port, token, pid) = open();
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        assert_eq!(lost.blocking_recv(), Some(()));
        assert!(live().is_none());
        assert_eq!(get(port, &token), None);

        // Deleting the clip takes its link's copy offline too.
        let (port, token, _) = open();
        std::fs::remove_file(&clip).unwrap();
        assert_eq!(get(port, &token).unwrap(), "HTTP/1.1 404");
        stop(&url(&token));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
