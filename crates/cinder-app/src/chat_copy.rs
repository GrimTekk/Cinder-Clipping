//! "Copy for Discord": the clip itself when a chat app plays it as it is,
//! else a copy made to fit the size limit. These copies live in the cache,
//! not the Library: they are made for one paste, reused if the clip is
//! copied again, and thrown away after a day.

use cinder_core::Config;
use cinder_engine::media::share::{self, Quality};
use cinder_engine::media::thumbs::{self, MediaInfo};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

/// Copies kept, and for how long.
const KEEP: usize = 3;
const KEEP_FOR: Duration = Duration::from_secs(24 * 3600);

/// A file ready to paste into a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub path: PathBuf,
    /// The clip is so long that the copy looks bad.
    pub poor: bool,
}

/// One copy at a time: pressing the button twice makes one copy and the
/// second press finds it.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn root() -> PathBuf {
    Config::cache_dir().join("share")
}

/// Where the copy of `src` for this limit goes. The folder is named after
/// the exact file and limit, so an edited clip gets a new copy; the file
/// keeps the clip's name, which is what people see in the chat.
fn cached_path(root: &Path, src: &Path, limit: u64, tracks: Option<&[usize]>) -> Result<PathBuf, String> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(src).map_err(|_| "The clip was moved or deleted.".to_string())?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (src, meta.len(), meta.modified().ok(), limit, tracks).hash(&mut h);
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    Ok(root.join(format!("{:016x}", h.finish())).join(format!("{stem}.mp4")))
}

/// Throw old copies away now and every hour, whether or not new ones are
/// made: they are large.
pub fn keep_tidy() {
    let tidy = || loop {
        prune(&root(), KEEP, KEEP_FOR);
        std::thread::sleep(Duration::from_secs(3600));
    };
    if let Err(e) = std::thread::Builder::new().name("cinder-tidy".into()).spawn(tidy) {
        tracing::warn!("old copies for Discord stay until the next one: {e}");
    }
}

/// What there is for a chat without making anything: the clip itself if it
/// fits, or a copy made earlier.
pub fn already(src: &Path, info: &MediaInfo, limit: u64, tracks: Option<&[usize]>) -> Option<Ready> {
    if tracks.is_none() && share::fits_already(src, info, limit) {
        return Some(Ready { path: src.to_path_buf(), poor: false });
    }
    let out = cached_path(&root(), src, limit, tracks).ok()?;
    let poor = share::plan(info.duration, info.height, info.fps, limit).quality == Quality::Poor;
    out.exists().then_some(Ready { path: out, poor })
}

/// Get `src` ready for a chat with this size limit. Blocking: a copy takes
/// from about a second to minutes. `making` is called first if one is needed.
pub fn prepare(src: &Path, limit: u64, making: impl FnOnce()) -> Result<Ready, String> {
    prepare_in(&root(), src, limit, None, &AtomicBool::new(false), making, |_| {})
}

/// [`prepare`] with only these audio `tracks`, if given. `progress` hears
/// how far a copy is (0..1); setting `cancel` stops it.
pub fn prepare_watched(src: &Path, limit: u64, tracks: Option<&[usize]>, cancel: &AtomicBool, progress: impl FnMut(f32)) -> Result<Ready, String> {
    prepare_in(&root(), src, limit, tracks, cancel, || {}, progress)
}

fn prepare_in(root: &Path, src: &Path, limit: u64, tracks: Option<&[usize]>, cancel: &AtomicBool, making: impl FnOnce(), progress: impl FnMut(f32)) -> Result<Ready, String> {
    let out = cached_path(root, src, limit, tracks)?;
    let info = thumbs::info(src).map_err(|e| format!("The clip can't be read: {e}"))?;
    if tracks.is_none() && share::fits_already(src, &info, limit) {
        return Ok(Ready { path: src.to_path_buf(), poor: false });
    }
    let poor = share::plan(info.duration, info.height, info.fps, limit).quality == Quality::Poor;
    if !out.exists() {
        making();
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        // The copy waited for may have been this very one.
        if out.exists() {
            return Ok(Ready { path: out, poor });
        }
        prune(root, KEEP - 1, KEEP_FOR);
        let dir = out.parent().expect("has a folder");
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if let Err(e) = share::make(src, &out, &info, limit, tracks, cancel, progress) {
            let _ = std::fs::remove_dir_all(dir);
            return Err(e);
        }
    }
    Ok(Ready { path: out, poor })
}

/// Drop all but the newest `keep` copies, and any older than `max_age`.
fn prune(root: &Path, keep: usize, max_age: Duration) {
    let Ok(dir) = std::fs::read_dir(root) else { return };
    let mut copies: Vec<(SystemTime, PathBuf)> = dir.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    copies.sort_by(|a, b| b.cmp(a));
    for (i, (at, path)) in copies.into_iter().enumerate() {
        if i >= keep || at.elapsed().is_ok_and(|age| age > max_age) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cinder-chat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn over_the_limit_makes_one_copy_and_reuses_it() {
        let dir = temp("fit");
        let clip = dir.join("Boss fight.mkv");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=3", "-f", "lavfi", "-i", "sine=d=3", "-c:v", "libx264", "-qp", "4", "-c:a", "aac"])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let limit = 300 * 1024;
        assert!(std::fs::metadata(&clip).unwrap().len() > limit);
        let cache = dir.join("cache");
        let mut made = 0;
        let a = prepare_in(&cache, &clip, limit, None, &AtomicBool::new(false), || made += 1, |_| {}).unwrap();
        let b = prepare_in(&cache, &clip, limit, None, &AtomicBool::new(false), || made += 1, |_| {}).unwrap();
        assert_eq!((made, &a), (1, &b));
        assert_eq!(a.path.file_name().unwrap(), "Boss fight.mp4");
        assert!(std::fs::metadata(&a.path).unwrap().len() <= limit);
        assert_eq!(std::fs::read_dir(a.path.parent().unwrap()).unwrap().count(), 1, "nothing half-written left");
        // The copy itself is fine to paste as it is.
        let c = prepare_in(&cache, &a.path, limit, None, &AtomicBool::new(false), || made += 1, |_| {}).unwrap();
        assert_eq!((made, c.path), (1, a.path));
        // A clip that's gone says so.
        assert!(prepare_in(&cache, &dir.join("gone.mkv"), limit, None, &AtomicBool::new(false), || (), |_| {}).unwrap_err().contains("moved or deleted"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        let dir = temp("fail");
        let clip = dir.join("broken.mkv");
        std::fs::write(&clip, b"not a video").unwrap();
        let cache = dir.join("cache");
        assert!(prepare_in(&cache, &clip, 1024, None, &AtomicBool::new(false), || (), |_| {}).is_err());
        assert!(!cache.exists() || std::fs::read_dir(&cache).unwrap().count() == 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_copies_are_dropped() {
        let dir = temp("prune");
        for n in 0..4 {
            std::fs::create_dir(dir.join(n.to_string())).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        prune(&dir, 2, KEEP_FOR);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["2", "3"]);
        prune(&dir, 2, Duration::ZERO);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
