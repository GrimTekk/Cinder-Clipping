//! Cached stills are named after a clip's path, size and time, so trashing,
//! renaming, trimming or editing a clip strands the old ones. This removes them.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// What a sweep removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Swept {
    pub files: usize,
    pub bytes: u64,
}

/// A file name the thumbnail cache writes.
struct Ours<'a> {
    key: &'a str,
    /// A picture still being written, or left behind by a crash mid-write.
    part: bool,
}

/// Digits as `format!` prints a number: no sign, no leading zeros.
fn number(s: &str) -> Option<u32> {
    s.parse::<u32>().ok().filter(|n| n.to_string() == s)
}

/// Strict on purpose: whatever this accepts may be deleted.
///
/// `{key}.png`, `{key}-{height}.jpg`, what older versions made
/// (`{key}-{height}.png`, `{key}.strip{count}.jpg`), and the part files `{key}.{n}.part` and `{key}-{height}.{n}.part`.
fn parse(name: &str) -> Option<Ours<'_>> {
    let (key, rest) = name.split_at_checked(16)?;
    if !key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    // The usual height is never spelled out, and no still is zero pixels high.
    let (sized, rest) = match rest.strip_prefix('-') {
        Some(r) => {
            let (height, tail) = r.split_at(r.find('.')?);
            number(height).filter(|&h| h != 0 && h != crate::library::THUMB_H)?;
            (true, tail)
        }
        None => (false, rest),
    };
    let rest = rest.strip_prefix('.')?;
    let part = match rest.strip_suffix(".part") {
        Some(n) => {
            number(n)?;
            true
        }
        None => {
            // Strips are only ever made at the usual height.
            let strip = || rest.strip_prefix("strip").and_then(|r| r.strip_suffix(".jpg")).and_then(number).is_some_and(|c| c != 0);
            let known = rest == "png" || if sized { rest == "jpg" } else { strip() };
            if !known {
                return None;
            }
            false
        }
    };
    Some(Ours { key, part })
}

/// The clip key in a cache file's name, if the name is one of ours.
pub fn key_of(name: &str) -> Option<&str> {
    parse(name).map(|o| o.key)
}

/// Delete stills in `dir` whose clip isn't in `live`, and abandoned part
/// files. Anything changed less than `min_age` ago is left, since it may be
/// being made right now for a clip the Library hasn't listed yet.
pub fn sweep(dir: &Path, live: &HashSet<String>, min_age: Duration, now: SystemTime) -> std::io::Result<Swept> {
    let mut swept = Swept::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(swept),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(ours) = name.to_str().and_then(parse) else { continue };
        if !ours.part && live.contains(ours.key) {
            continue;
        }
        // Neither call follows symlinks, so links and folders fail `is_file`.
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        // A time in the future counts as young.
        let old = meta.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age >= min_age);
        if !old {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => {
                swept.files += 1;
                swept.bytes += meta.len();
            }
            Err(e) => tracing::debug!("could not remove {}: {e}", entry.path().display()),
        }
    }
    Ok(swept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const LIVE: &str = "00112233445566aa";
    const GONE: &str = "ffeeddccbbaa9988";
    const HOUR: Duration = Duration::from_secs(3600);

    /// A folder of its own, removed even when a test fails.
    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("cinder-sweep-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set_time(path: &Path, to: SystemTime) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(to).unwrap();
    }

    fn make(dir: &Path, name: &str, len: usize, modified: SystemTime) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; len]).unwrap();
        set_time(&path, modified);
        path
    }

    fn live() -> HashSet<String> {
        HashSet::from([LIVE.to_string()])
    }

    fn names(key: &str) -> [String; 4] {
        [format!("{key}.png"), format!("{key}-720.png"), format!("{key}.strip6.jpg"), format!("{key}.strip24.jpg")]
    }

    #[test]
    fn removes_orphans_and_keeps_live() {
        let t = Temp::new("orphans");
        let now = SystemTime::now();
        let old = now - 2 * HOUR;
        let kept: Vec<_> = names(LIVE).iter().map(|n| make(&t.0, n, 3, old)).collect();
        let gone: Vec<_> = names(GONE).iter().enumerate().map(|(i, n)| make(&t.0, n, 10 << i, old)).collect();
        assert_eq!(sweep(&t.0, &live(), HOUR, now).unwrap(), Swept { files: 4, bytes: 150 });
        assert!(kept.iter().all(|p| p.exists()));
        assert!(gone.iter().all(|p| !p.exists()));
    }

    #[test]
    fn keeps_young_and_future_files() {
        let t = Temp::new("young");
        let now = SystemTime::now();
        let young = make(&t.0, &format!("{GONE}.png"), 1, now - HOUR / 2);
        let part = make(&t.0, &format!("{GONE}.0.part"), 1, now);
        let future = make(&t.0, &format!("{GONE}-720.png"), 1, now + 2 * HOUR);
        assert_eq!(sweep(&t.0, &live(), HOUR, now).unwrap(), Swept::default());
        assert!(young.exists() && part.exists() && future.exists());
        // Exactly old enough counts.
        set_time(&young, now - HOUR);
        assert_eq!(sweep(&t.0, &live(), HOUR, now).unwrap(), Swept { files: 1, bytes: 1 });
        assert!(!young.exists());
    }

    #[test]
    fn removes_old_part_files_even_for_live_clips() {
        let t = Temp::new("part");
        let now = SystemTime::now();
        let a = make(&t.0, &format!("{LIVE}.0.part"), 5, now - 2 * HOUR);
        let b = make(&t.0, &format!("{LIVE}-720.17.part"), 7, now - 2 * HOUR);
        assert_eq!(sweep(&t.0, &live(), HOUR, now).unwrap(), Swept { files: 2, bytes: 12 });
        assert!(!a.exists() && !b.exists());
    }

    #[test]
    fn leaves_foreign_names_folders_and_links() {
        let t = Temp::new("foreign");
        let outside = Temp::new("outside");
        let now = SystemTime::now();
        let old = now - 2 * HOUR;
        let mut kept: Vec<_> = ["notes.txt", "holiday.png", ".png"].iter().map(|n| make(&t.0, n, 1, old)).collect();
        kept.push(make(&t.0, &format!("{GONE}.png.bak"), 1, old));
        let folder = t.0.join(format!("{GONE}.png"));
        std::fs::create_dir(&folder).unwrap();
        kept.push(make(&folder, &format!("{GONE}-720.png"), 1, old));
        let sub = t.0.join("sub");
        std::fs::create_dir(&sub).unwrap();
        kept.push(make(&sub, &format!("{GONE}.png"), 1, old));
        #[cfg(unix)]
        {
            let target = make(&outside.0, &format!("{GONE}.png"), 1, old);
            let link = t.0.join(format!("{GONE}.strip6.jpg"));
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let folder_link = t.0.join(format!("{GONE}-360.png"));
            std::os::unix::fs::symlink(&outside.0, &folder_link).unwrap();
            kept.extend([target, link, folder_link]);
        }
        // `now` is pushed on so that the links and folders are old too.
        assert_eq!(sweep(&t.0, &live(), HOUR, now + 2 * HOUR).unwrap(), Swept::default());
        assert!(kept.iter().all(|p| p.symlink_metadata().is_ok()));
        assert!(folder.is_dir() && sub.is_dir());
    }

    #[test]
    fn missing_folder_is_fine() {
        let t = Temp::new("missing");
        assert_eq!(sweep(&t.0.join("thumbs"), &live(), HOUR, SystemTime::now()).unwrap(), Swept::default());
    }

    #[test]
    fn knows_its_own_names() {
        for name in names(GONE).into_iter().chain([format!("{GONE}-432.jpg"), format!("{GONE}.0.part"), format!("{GONE}-144.3.part")]) {
            assert_eq!(key_of(&name), Some(GONE), "{name}");
        }
        for tail in ["", ".", ".jpg", ".PNG", ".png.bak", "-.png", "-0.png", "-216.png", "-0720.png", "-+72.png", "-720", "-720.strip6.jpg", ".strip.jpg", ".strip0.jpg", ".strip06.jpg", ".strip6.png", ".part", ".x.part", ".01.part", ".png.part", "0.png"] {
            assert_eq!(key_of(&format!("{GONE}{tail}")), None, "{tail}");
        }
        for name in ["", "abc.png", "FFEEDDCCBBAA9988.png", "ffeeddccbbaa998.png", "ffeeddccbbaa998g.png", "ffeeddccbbaa998é.png"] {
            assert_eq!(key_of(name), None, "{name}");
        }
    }
}
