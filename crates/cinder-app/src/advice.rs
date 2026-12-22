//! What to do about an error, in words: the system's own messages say what
//! failed but not how to get past it.

/// A likely way out of `error`, if it is one we know.
fn hint(error: &str) -> Option<&'static str> {
    let e = error.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    // (First: "could not start ffmpeg: No such file or directory" is not about
    // the user's files.)
    Some(if has(&["could not start ffmpeg"]) {
        "Exports, conversions and copies to share need it."
    } else if has(&["no space left", "disk quota", "os error 28", "os error 122"]) {
        "The disk is full. Free some space, or pick another folder in Settings › Storage."
    } else if has(&["read-only file system", "os error 30"]) {
        "That drive can only be read. Pick another folder in Settings › Storage."
    } else if has(&["permission denied", "operation not permitted", "os error 13"]) {
        "Cinder isn't allowed to. If this is about a folder, check its permissions, or pick another in Settings › Storage."
    } else if has(&["no such file or directory", "os error 2)"]) {
        "The file or its folder is gone. Was it moved, or is its drive unplugged?"
    } else if has(&["input/output error", "os error 5)", "stale file handle", "transport endpoint"]) {
        "The drive isn't answering. Check that it is connected, then try again."
    } else if has(&["database is locked", "database table is locked"]) {
        "Another copy of Cinder may be running. Close it and try again."
    } else if has(&["database disk image is malformed", "file is not a database"]) {
        "The Library's database is damaged; your clips are safe. To start a new one, without your favourites and folders, quit Cinder and rename library.db in ~/.local/share/cinder."
    } else if has(&["unknown encoder", "encoder not found"]) {
        "Your ffmpeg can't make this format. Pick another codec, or install a full ffmpeg."
    } else if has(&["invalid data found", "moov atom not found", "end of file"]) {
        "The file looks damaged or unfinished."
    } else if has(&["cannot allocate memory", "out of memory"]) {
        "There isn't enough free memory. Close something, or lower the resolution, then try again."
    } else {
        return None;
    })
}

/// An error's title and text as shown: the engine's "Could not do this: why"
/// becomes a title and a reason, "(os error 28)" goes, and advice is added
/// where there is any.
pub fn explain(title: &str, body: &str) -> (String, String) {
    let (title, body) = match body.split_once(": ") {
        Some((what, why)) if title == VAGUE && what.starts_with("Could not") && what.len() < 60 => (what, why),
        _ => (title, body),
    };
    let mut text = String::new();
    let mut rest = body;
    while let Some((before, after)) = rest.split_once(" (os error ") {
        text.push_str(before);
        rest = after.split_once(')').map_or("", |(_, r)| r);
    }
    text.push_str(rest);
    let text = text.trim().to_string();
    match hint(body) {
        Some(h) if text.is_empty() => (title.into(), h.into()),
        Some(h) => (title.into(), format!("{text}\n{h}")),
        None => (title.into(), text),
    }
}

/// The title of errors that come without one.
pub const VAGUE: &str = "Something went wrong";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_failed_and_what_to_do() {
        let full = std::io::Error::from_raw_os_error(28);
        let (t, b) = explain(VAGUE, &format!("Could not save the clip: {full}"));
        assert_eq!(t, "Could not save the clip");
        assert!(b.starts_with("No space left on device\nThe disk is full."), "{b}");
        let gone = std::io::Error::from_raw_os_error(2);
        let (t, b) = explain("Could not move to trash", &format!("a.mkv: {gone}\nb.mkv: {gone}"));
        assert_eq!(t, "Could not move to trash");
        assert!(b.starts_with("a.mkv: No such file or directory\nb.mkv: No such file or directory\nThe file or its folder is gone."), "{b}");
        // Messages already in plain words stay as they are.
        assert_eq!(explain(VAGUE, "The replay buffer is off or still empty."), (VAGUE.into(), "The replay buffer is off or still empty.".into()));
        let (_, b) = explain("Export failed", &format!("could not start ffmpeg: {gone}. Install the ffmpeg package."));
        assert_eq!(b, "could not start ffmpeg: No such file or directory. Install the ffmpeg package.\nExports, conversions and copies to share need it.");
        // Not every number is that error.
        assert!(hint("failed (os error 25)").is_none());
    }
}
