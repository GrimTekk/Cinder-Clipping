//! Desktop notifications through `org.freedesktop.Notifications`, which
//! every desktop and notification daemon (KDE, GNOME, mako, dunst, swaync…)
//! implements. Clicking one opens the capture; its "Show in folder" button
//! reveals it in the file manager.

use ashpd::zbus;
use iced::futures::StreamExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

const DEST: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// How long a notification's buttons are listened for.
const LISTEN: Duration = Duration::from_secs(120);

/// Show a notification and return at once. With `path`, clicking it opens
/// the file and "Show in folder" reveals it. Failures are logged, never
/// shown: a desktop without a notification daemon just doesn't get them.
pub fn send(title: String, body: String, path: Option<PathBuf>) {
    cinder_engine::dbus::spawn_detached(async move {
        if let Err(e) = show(&title, &body, path).await {
            tracing::info!("desktop notification not shown: {e}");
        }
    });
}

async fn connection() -> zbus::Result<zbus::Connection> {
    static CONN: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();
    CONN.get_or_try_init(zbus::Connection::session).await.cloned()
}

#[allow(deprecated)] // zvariant's Value is still what Notify's hints take.
async fn show(title: &str, body: &str, path: Option<PathBuf>) -> zbus::Result<()> {
    let conn = connection().await?;
    let proxy = zbus::Proxy::new(&conn, DEST, PATH, DEST).await?;
    let mut invoked = proxy.receive_signal("ActionInvoked").await?;
    let actions: Vec<&str> = if path.is_some() { vec!["default", "Open", "reveal", "Show in folder"] } else { Vec::new() };
    let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    hints.insert("desktop-entry", cinder_core::brand::APP_RDNN.into());
    hints.insert("urgency", zbus::zvariant::Value::U8(1));
    let id: u32 = proxy
        .call("Notify", &(cinder_core::brand::APP_DISPLAY_NAME, 0u32, "cinder", title, body, actions, hints, 6000i32))
        .await?;
    let Some(path) = path else { return Ok(()) };
    let wait = async {
        while let Some(msg) = invoked.next().await {
            let Ok((nid, key)) = msg.body().deserialize::<(u32, String)>() else { continue };
            if nid != id {
                continue;
            }
            match key.as_str() {
                "reveal" => crate::library::reveal(&path),
                _ => crate::library::open_path(&path),
            }
            break;
        }
    };
    let _ = tokio::time::timeout(LISTEN, wait).await;
    Ok(())
}
