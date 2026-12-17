//! One long-lived runtime for every xdg-desktop-portal call in the process.
//!
//! `ashpd` keeps a single, process-wide D-Bus session connection, and that
//! connection's message reader runs as a task on whichever Tokio runtime
//! opened it first. In 1.x the screen-capture thread opened it on a private
//! runtime that stopped being driven as soon as the portal handshake
//! finished, so every later portal call (global shortcuts, the file
//! chooser, a second capture session) could wait forever on a reply nobody
//! read. Running all portal work here, on a runtime that lives as long as the
//! process, removes that whole class of hang.
//!
//! The first thing done on the connection is registering the app with the
//! host Registry portal, so desktops (GNOME, KDE) know which `.desktop` file
//! the screen-share and shortcut requests come from and can remember the
//! user's choices for it.

use std::future::Future;
use std::sync::OnceLock;

fn handle() -> &'static tokio::runtime::Handle {
    static HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();
    HANDLE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("cinder-dbus".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("D-Bus runtime");
                let _ = tx.send(rt.handle().clone());
                // Drive the runtime for the life of the process.
                rt.block_on(std::future::pending::<()>());
            })
            .expect("spawn D-Bus thread");
        rx.recv().expect("D-Bus runtime started")
    })
}

/// Run `fut` on the portal runtime and wait for it from a plain thread.
/// Never call this from inside an async task; use [`spawn`] there.
pub fn block_on<F>(fut: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    handle().spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.recv().expect("D-Bus runtime stopped")
}

/// Run `fut` on the portal runtime; await the result from any async context.
pub async fn spawn<F>(fut: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle().spawn(async move {
        let _ = tx.send(fut.await);
    });
    rx.await.expect("D-Bus runtime stopped")
}

/// Start `fut` on the portal runtime and return at once. Use for long-lived
/// portal sessions (e.g. global shortcuts) that report through channels.
pub fn spawn_detached<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    drop(handle().spawn(fut));
}

/// Register with the host Registry portal once, before any other portal
/// request on the shared connection (the portal requires that order). Older
/// portals without the Registry interface simply skip this.
pub async fn ensure_registered() {
    static DONE: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    DONE.get_or_init(|| async {
        match ashpd::AppID::try_from(cinder_core::brand::APP_RDNN) {
            Ok(id) => match ashpd::register_host_app(id).await {
                Ok(()) => tracing::info!("registered with the portal as {}", cinder_core::brand::APP_RDNN),
                Err(e) => tracing::info!("portal host registry unavailable ({e}); continuing without it"),
            },
            Err(e) => tracing::warn!("invalid app id {}: {e}", cinder_core::brand::APP_RDNN),
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn runs_futures_from_plain_threads_and_async() {
        assert_eq!(super::block_on(async { 2 + 2 }), 4);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(rt.block_on(super::spawn(async { "ok" })), "ok");
    }
}
