//! Desktop notifications through `org.freedesktop.Notifications`, which
//! every desktop and notification daemon (KDE, GNOME, mako, dunst, swaync…)
//! implements. A saved capture's shows a still of it; clicking it (or Play)
//! plays the capture in Cinder, and a clip's can be copied for Discord
//! straight from there.

use crate::app::Message;
use ashpd::zbus;
use iced::futures::{SinkExt, Stream, StreamExt};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// How long a notification's buttons are listened for. Most desktops keep
/// notifications in a list, where the buttons still work.
const LISTEN: Duration = Duration::from_secs(600);

/// The longest a notification waits for its picture.
const STILL_WAIT: Duration = Duration::from_millis(1500);

/// What a notification is about, which decides its picture and buttons.
#[derive(Debug, Clone)]
pub enum About {
    /// Just news: no buttons.
    Nothing,
    /// A recording or session: Play, Show in folder.
    Recording(PathBuf),
    /// A clip: also Copy for Discord, under this many bytes.
    Clip { path: PathBuf, limit: u64 },
}

impl About {
    fn path(&self) -> Option<&Path> {
        match self {
            About::Nothing => None,
            About::Recording(p) | About::Clip { path: p, .. } => Some(p),
        }
    }

    /// Pairs of (key, label), as `Notify` takes them. Some desktops show only
    /// the first two or three, so the most useful come first. "default" is a
    /// click on the notification itself.
    fn actions(&self) -> Vec<&'static str> {
        match self {
            About::Nothing => vec![],
            About::Recording(_) => vec!["default", "Play", "play", "Play", "reveal", "Show in folder"],
            About::Clip { .. } => vec!["default", "Play", "play", "Play", "discord", "Copy for Discord", "reveal", "Show in folder"],
        }
    }
}

/// Show a notification and return at once. Failures are logged, never
/// shown: a desktop without a notification daemon just doesn't get them.
pub fn send(title: String, body: String, about: About) {
    spawn(title, body, about, None);
}

fn spawn(title: String, body: String, about: About, instead: Option<Pending>) {
    cinder_engine::dbus::spawn_detached(async move {
        if let Err(e) = show(&title, &body, about, instead).await {
            tracing::info!("desktop notification not shown: {e}");
        }
    });
}

/// The number of a notification on its way to the screen.
type Pending = tokio::sync::oneshot::Receiver<u32>;

/// "Saving" notifications of files still being saved.
static SAVING: Mutex<Vec<(PathBuf, Pending)>> = Mutex::new(Vec::new());

/// Say at once that a clip is being saved. [`send_for`] then says how it
/// went, in the same notification.
pub fn saving(path: PathBuf) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        saving.retain(|(p, _)| *p != path);
        saving.push((path, rx));
    }
    cinder_engine::dbus::spawn_detached(async move {
        let shown = async {
            let conn = connection().await?;
            let proxy = zbus::Proxy::new(&conn, DEST, PATH, DEST).await?;
            notify(&proxy, 0, "Saving clip…", "", vec![], None, 8000).await
        };
        match shown.await {
            Ok(id) => _ = tx.send(id),
            Err(e) => tracing::info!("desktop notification not shown: {e}"),
        }
    });
}

/// [`send`], in the place of the one that said `path` was being saved.
pub fn send_for(path: &Path, title: String, body: String, about: About) {
    let instead = {
        let mut saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        saving.iter().position(|(p, _)| p == path).map(|i| saving.remove(i).1)
    };
    spawn(title, body, about, instead);
}

/// Where button presses that need the app go, while it runs.
static TO_APP: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Message>>> = Mutex::new(None);

/// Hands presses of notification buttons to the app.
pub fn worker() -> impl Stream<Item = Message> {
    iced::stream::channel(4, async |mut out| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *TO_APP.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        while let Some(m) = rx.recv().await {
            if out.send(m).await.is_err() {
                break;
            }
        }
    })
}

fn tell_app(m: Message) {
    if let Some(tx) = TO_APP.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(m);
    }
}

async fn connection() -> zbus::Result<zbus::Connection> {
    static CONN: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();
    CONN.get_or_try_init(zbus::Connection::session).await.cloned()
}

/// `Notify`. `replaces` is the notification to update, or 0 for a new one.
#[allow(deprecated)] // zvariant's Value is still what Notify's hints take.
async fn notify(proxy: &zbus::Proxy<'_>, replaces: u32, title: &str, body: &str, actions: Vec<&str>, still: Option<&str>, timeout_ms: i32) -> zbus::Result<u32> {
    let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    hints.insert("desktop-entry", cinder_core::brand::APP_RDNN.into());
    hints.insert("urgency", zbus::zvariant::Value::U8(1));
    if let Some(uri) = still {
        hints.insert("image-path", uri.into());
    }
    proxy.call("Notify", &(cinder_core::brand::APP_DISPLAY_NAME, replaces, "cinder", title, body, actions, hints, timeout_ms)).await
}

/// The capture's still as a `file://` address. Never worth missing the
/// notification for: without one in time, it goes without.
async fn still_of(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    let make = tokio::task::spawn_blocking(move || crate::library::thumbnail_file(&path));
    let file = tokio::time::timeout(STILL_WAIT, make).await.ok()?.ok()??;
    Some(crate::library::file_uri(&file))
}

async fn show(title: &str, body: &str, about: About, instead: Option<Pending>) -> zbus::Result<()> {
    let conn = connection().await?;
    let proxy = zbus::Proxy::new(&conn, DEST, PATH, DEST).await?;
    let mut invoked = proxy.receive_signal("ActionInvoked").await?;
    let still = match about.path() {
        Some(p) => still_of(p).await,
        None => None,
    };
    let instead = match instead {
        Some(p) => tokio::time::timeout(Duration::from_secs(1), p).await.ok().and_then(Result::ok).unwrap_or(0),
        None => 0,
    };
    let id = notify(&proxy, instead, title, body, about.actions(), still.as_deref(), 8000).await?;
    let Some(path) = about.path().map(Path::to_path_buf) else { return Ok(()) };
    let wait = async {
        while let Some(msg) = invoked.next().await {
            if let Ok((nid, key)) = msg.body().deserialize::<(u32, String)>()
                && nid == id
            {
                return Some(key);
            }
        }
        None
    };
    let Ok(Some(key)) = tokio::time::timeout(LISTEN, wait).await else { return Ok(()) };
    match (key.as_str(), about) {
        ("reveal", _) => {
            let _ = tokio::task::spawn_blocking(move || crate::library::reveal(&path)).await;
        }
        ("discord", About::Clip { path, limit }) => copy_for_discord(&proxy, id, path, limit, still.as_deref()).await?,
        ("default" | "play", _) => tell_app(Message::PlayFromNotification(path)),
        (other, _) => tracing::debug!("unknown notification button {other}"),
    }
    Ok(())
}

/// Copy the clip, making one that fits first if needed. The notification
/// tells how it goes, as there may be no window to show it in.
async fn copy_for_discord(proxy: &zbus::Proxy<'_>, id: u32, path: PathBuf, limit: u64, still: Option<&str>) -> zbus::Result<()> {
    let mb = limit / (1024 * 1024);
    let name = crate::library::file_name(&path);
    let (tx, making) = tokio::sync::oneshot::channel::<()>();
    let mut work = tokio::task::spawn_blocking(move || {
        let ready = crate::chat_copy::prepare(&path, limit, || {
            let _ = tx.send(());
        })?;
        if cinder_engine::screenshot::copy_file_to_clipboard(&ready.path) {
            Ok(ready)
        } else {
            Err("The clipboard didn't take the file. Open the clip in Cinder and drag it from its folder instead.".to_string())
        }
    });
    let mut id = id;
    // Either it needs a copy (say so, then wait), or it's done already.
    let done = tokio::select! {
        done = &mut work => done,
        Ok(()) = making => {
            id = notify(proxy, id, "Making a copy for Discord", &format!("{name}\nFitting it under {mb} MB. It's copied when ready."), vec![], still, 10_000).await?;
            work.await
        }
    };
    let (title, body) = match done.unwrap_or_else(|e| Err(format!("The copy stopped: {e}"))) {
        Ok(r) if r.poor => ("Copied for Discord", format!("Paste it with Ctrl V. This clip is long for {mb} MB, so it looks rough. Trim it for a sharper copy.")),
        Ok(_) => ("Copied for Discord", "Paste it with Ctrl V.".to_string()),
        Err(e) => {
            tracing::warn!("copy for Discord: {e}");
            ("Could not copy for Discord", e)
        }
    };
    notify(proxy, id, title, &body, vec![], still, 6000).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Shown = (u32, String, String, Vec<String>, Option<String>);

    /// A stand-in notification daemon.
    struct Daemon(Arc<Mutex<Vec<Shown>>>);

    #[zbus::interface(name = "org.freedesktop.Notifications", crate = "ashpd::zbus")]
    impl Daemon {
        #[allow(clippy::too_many_arguments)]
        fn notify(&self, _app: String, replaces: u32, _icon: String, title: String, body: String, actions: Vec<String>, hints: HashMap<String, zbus::OwnedVariant>, _timeout: i32) -> u32 {
            let still = hints.get("image-path").and_then(|v| String::try_from(v.clone()).ok());
            let mut shown = self.0.lock().unwrap();
            shown.push((replaces, title, body, actions, still));
            shown.len() as u32
        }
    }

    /// The whole exchange with a stand-in daemon on a bus of its own, no
    /// display (so the real clipboard is left alone) and an empty cache:
    ///
    /// env -u WAYLAND_DISPLAY -u DISPLAY XDG_CACHE_HOME=$(mktemp -d) CINDER_QA_CLIP=clip.mkv \\
    ///   dbus-run-session -- cargo test -p cinder-app qa_notification -- --ignored
    #[test]
    #[ignore = "needs its own D-Bus session and a clip"]
    fn qa_notification() {
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none(), "run it as described above");
        let clip = PathBuf::from(std::env::var("CINDER_QA_CLIP").expect("CINDER_QA_CLIP"));
        let shown = Arc::new(Mutex::new(Vec::<Shown>::new()));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let daemon = zbus::connection::Builder::session().name(DEST).serve_at(PATH, Daemon(shown.clone())).build().await.unwrap();
            let press = async |id: u32, key: &str| daemon.emit_signal(None::<&str>, PATH, DEST, "ActionInvoked", &(id, key)).await.unwrap();
            let wait = async |n: usize| {
                for _ in 0..600 {
                    if shown.lock().unwrap().len() >= n {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        return shown.lock().unwrap()[n - 1].clone();
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                panic!("notification {n} never came: {:?}", shown.lock().unwrap());
            };
            let (tx, mut app) = tokio::sync::mpsc::unbounded_channel();
            *TO_APP.lock().unwrap() = Some(tx);

            let t = std::time::Instant::now();
            send("Clip saved".into(), "x".into(), About::Clip { path: clip.clone(), limit: 1024 * 1024 });
            let first = wait(1).await;
            println!("shown after {:?}: {first:?}", t.elapsed());
            assert!(first.3.contains(&"Copy for Discord".to_string()));
            let still = PathBuf::from(first.4.unwrap().strip_prefix("file://").unwrap());
            assert!(image::open(&still).unwrap().height() > 100);

            // Someone else's notification is not ours.
            press(99, "play").await;
            press(1, "play").await;
            let Some(Message::PlayFromNotification(p)) = app.recv().await else { panic!("not Play") };
            assert_eq!(p, clip);

            // Said at once, then in the same place how it went.
            let t = std::time::Instant::now();
            saving(clip.clone());
            let first = wait(2).await;
            println!("\"saving\" within {:?}", t.elapsed());
            assert_eq!((first.0, first.1.as_str()), (0, "Saving clip…"));
            send_for(&clip, "Clip saved".into(), "x".into(), About::Clip { path: clip.clone(), limit: 1024 * 1024 });
            let saved = wait(3).await;
            assert_eq!((saved.0, saved.1.as_str()), (2, "Clip saved"));
            press(3, "discord").await;
            let making = wait(4).await;
            assert_eq!((making.0, making.1.as_str()), (3, "Making a copy for Discord"));
            // No display here, so the clipboard refuses, and it says so.
            let end = wait(5).await;
            println!("{end:?}");
            assert_eq!((end.0, end.1.as_str()), (4, "Could not copy for Discord"));
            let copies: Vec<_> = std::fs::read_dir(cinder_core::Config::cache_dir().join("share")).unwrap().collect();
            assert_eq!(copies.len(), 1);
        });
    }
}
