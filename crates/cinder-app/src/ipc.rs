//! Control socket: lets `cinder-ctl` and compositor keybinds drive the app.

use crate::app::Message;
use cinder_core::ipc::{socket_path, Action};
use iced::futures::{SinkExt, Stream};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// If another instance is already listening, ask it to show its window and
/// return true (the caller should exit).
pub fn hand_off_to_running_instance() -> bool {
    use std::io::Write;
    match std::os::unix::net::UnixStream::connect(socket_path()) {
        Ok(mut s) => {
            let _ = writeln!(s, "{}", Action::Show.name());
            true
        }
        Err(_) => false,
    }
}

pub fn cleanup() {
    let _ = std::fs::remove_file(socket_path());
}

pub fn worker() -> impl Stream<Item = Message> {
    iced::stream::channel(32, async |mut output| {
        let path = socket_path();
        // A leftover socket from a crash: nobody is listening (checked in main), remove it.
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(l) => {
                let _ = output.send(Message::IpcReady(Ok(path.clone()))).await;
                l
            }
            Err(e) => {
                let _ = output.send(Message::IpcReady(Err(format!("{}: {e}", path.display())))).await;
                return;
            }
        };
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let reply = match Action::parse(&line) {
                    Some(action) => {
                        let _ = output.send(Message::Run(action)).await;
                        "ok\n".to_string()
                    }
                    None => format!("error: unknown action `{}`\n", line.trim()),
                };
                let _ = write.write_all(reply.as_bytes()).await;
            }
        }
    })
}
