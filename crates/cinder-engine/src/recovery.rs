//! Getting back what was being written when Cinder or the computer went
//! down.
//!
//! Every file being written (a recording, or a clip on its way to disk) has
//! a small note in `<data dir>/recovery/`, written before the first byte
//! and removed once the file is finished. Files are written as `.part`
//! (see `media::mux`), in forms that stay readable up to the last thing
//! written: Matroska or fragmented MP4, flushed every half second.
//!
//! At the next start, a note still there means its file was never finished.
//! Its `.part` is stream-copied into a proper file at the intended name
//! (which rebuilds the length and the seek index), the `.part` and the note
//! are removed, and the UI is told so it can add the capture to the Library.
//! Nothing is re-encoded, so a long session takes about as long as copying
//! the file.

use crate::media::mux;
use crate::protocol::Event;
use cinder_core::config::{Config, Container};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::UnboundedSender;

/// What was being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Clip,
    Recording,
    Session,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Clip => "clip",
            Kind::Recording => "recording",
            Kind::Session => "session",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "clip" => Kind::Clip,
            "recording" => Kind::Recording,
            "session" => Kind::Session,
            _ => return None,
        })
    }
}

fn journal_dir() -> PathBuf {
    Config::data_dir().join("recovery")
}

/// A file being written. Dropping it without [`Ticket::done`] leaves the
/// note, so the file is recovered at the next start.
#[derive(Debug)]
pub struct Ticket {
    note: PathBuf,
}

impl Ticket {
    /// Note that `path` (the finished name; it is written as its `.part`)
    /// is being written. Failure to write the note is logged, never fatal:
    /// the capture matters more than its insurance.
    pub fn begin(path: &Path, container: Container, kind: Kind, game: Option<&str>) -> Ticket {
        Self::begin_in(&journal_dir(), path, container, kind, game)
    }

    fn begin_in(dir: &Path, path: &Path, container: Container, kind: Kind, game: Option<&str>) -> Ticket {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let note = dir.join(format!("{}-{}-{}.json", std::process::id(), started, SEQ.fetch_add(1, Ordering::Relaxed)));
        let body = serde_json::json!({
            "path": path.to_string_lossy(),
            "container": if container == Container::Mp4 { "mp4" } else { "mkv" },
            "kind": kind.as_str(),
            "game": game,
            "started": started,
        });
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(dir)?;
            let tmp = note.with_extension("tmp");
            std::fs::write(&tmp, body.to_string())?;
            std::fs::File::open(&tmp)?.sync_all()?;
            std::fs::rename(&tmp, &note)
        };
        if let Err(e) = write() {
            tracing::warn!("could not write the recovery note for {}: {e}", path.display());
        }
        Ticket { note }
    }

    /// The file is finished (or deliberately thrown away): forget it.
    pub fn done(self) {
        let _ = std::fs::remove_file(&self.note);
    }
}

/// One unfinished file found at start.
#[derive(Debug, Clone, PartialEq)]
pub struct Unfinished {
    pub note: PathBuf,
    pub path: PathBuf,
    pub container: Container,
    pub kind: Kind,
    pub game: Option<String>,
    pub started: SystemTime,
}

fn read_notes(dir: &Path) -> Vec<Unfinished> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let note = e.path();
        if note.extension().is_some_and(|x| x == "tmp") {
            // A note that was never completed: its file never got a byte.
            let _ = std::fs::remove_file(&note);
            continue;
        }
        if note.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let parsed = std::fs::read_to_string(&note).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| {
            Some(Unfinished {
                note: note.clone(),
                path: PathBuf::from(v.get("path")?.as_str()?),
                container: if v.get("container")?.as_str()? == "mp4" { Container::Mp4 } else { Container::Mkv },
                kind: Kind::parse(v.get("kind")?.as_str()?)?,
                game: v.get("game").and_then(|g| g.as_str()).map(str::to_string),
                started: UNIX_EPOCH + Duration::from_secs(v.get("started")?.as_u64()?),
            })
        });
        match parsed {
            Some(u) => out.push(u),
            None => {
                tracing::warn!("unreadable recovery note {}; removing it", note.display());
                let _ = std::fs::remove_file(&note);
            }
        }
    }
    out.sort_by_key(|u| u.started);
    out
}

/// What became of one unfinished file.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Saved at `path`, this long.
    Recovered { path: PathBuf, duration: Duration, bytes: u64 },
    /// Nothing worth keeping (no complete second of video): removed.
    Empty,
    /// Its `.part` is gone (the file was finished, or deleted by hand).
    Missing,
    /// It couldn't be read; the `.part` is kept for the user to try.
    Failed(String),
}

/// Recover one file: stream-copy its `.part` into the finished name.
pub fn recover(u: &Unfinished) -> Outcome {
    let part = mux::part_path(&u.path);
    if !part.exists() {
        let _ = std::fs::remove_file(&u.note);
        return Outcome::Missing;
    }
    // Never write over a file that is already there.
    let mut path = u.path.clone();
    let mut n = 2;
    while path.exists() {
        let stem = u.path.file_stem().and_then(|s| s.to_str()).unwrap_or("capture");
        let ext = u.path.extension().and_then(|s| s.to_str()).unwrap_or("mkv");
        path = u.path.with_file_name(format!("{stem} (recovered {n}).{ext}"));
        n += 1;
    }
    let outcome = match mux::remux(&part, &path, u.container) {
        Ok(()) => {
            let secs = mux::duration_secs(&path).unwrap_or(0.0);
            if secs < 0.5 {
                let _ = std::fs::remove_file(&path);
                Outcome::Empty
            } else {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                Outcome::Recovered { path, duration: Duration::from_secs_f64(secs), bytes }
            }
        }
        // Too little was written to read even the header.
        Err(_) if std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0) < 64 * 1024 => Outcome::Empty,
        Err(e) => Outcome::Failed(e.to_string()),
    };
    if !matches!(outcome, Outcome::Failed(_)) {
        let _ = std::fs::remove_file(&part);
    }
    let _ = std::fs::remove_file(&u.note);
    outcome
}

/// Recover everything left unfinished, on a thread of its own (a long
/// session takes a while), telling the UI about each file.
pub fn recover_all_in_background(events: UnboundedSender<Event>) {
    let found = read_notes(&journal_dir());
    if found.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("cinder-recover".into())
        .spawn(move || {
            let _writing = mux::InFlight::start();
            for u in found {
                tracing::info!("recovering unfinished {} {}", u.kind.as_str(), u.path.display());
                let outcome = recover(&u);
                tracing::info!("recovery of {}: {outcome:?}", u.path.display());
                let event = match outcome {
                    Outcome::Recovered { path, duration, bytes } => Event::Recovered { path, duration, bytes, session: u.kind == Kind::Session, clip: u.kind == Kind::Clip, game: u.game.clone(), started: u.started },
                    Outcome::Failed(e) => Event::Error(format!(
                        "Cinder stopped while saving {}, and the file couldn't be repaired ({e}). The unfinished file is kept as {}.",
                        u.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                        mux::part_path(&u.path).display()
                    )),
                    Outcome::Empty | Outcome::Missing => continue,
                };
                let _ = events.send(event);
            }
        })
        .expect("spawn recovery thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_round_trip_and_finished_files_leave_none() {
        let dir = std::env::temp_dir().join(format!("cinder-recovery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = Ticket::begin_in(&dir, Path::new("/v/Apex session.mkv"), Container::Mkv, Kind::Session, Some("Apex"));
        let done = Ticket::begin_in(&dir, Path::new("/v/clip.mp4"), Container::Mp4, Kind::Clip, None);
        done.done();
        let found = read_notes(&dir);
        assert_eq!(found.len(), 1, "a finished file leaves no note");
        let u = &found[0];
        assert_eq!((u.path.as_path(), u.container, u.kind, u.game.as_deref()), (Path::new("/v/Apex session.mkv"), Container::Mkv, Kind::Session, Some("Apex")));
        // Its file is gone: the note is cleared.
        assert_eq!(recover(u), Outcome::Missing);
        assert!(read_notes(&dir).is_empty());
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
