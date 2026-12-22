//! The Library: a SQLite index of everything Cinder has captured, with the
//! metadata people add (titles, games, tags, notes, folders, stars), plus
//! thumbnails, safe deletion and a few formatting helpers.
//!
//! The files on disk stay the source of truth. Each refresh scans the
//! capture folders, adds new files, forgets missing ones and keeps metadata
//! for the rest. Video details (length, size, tracks) are probed once.

use cinder_core::Config;
use cinder_core::cleanup::{self, MediaKind, StoredItem};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryItem {
    pub path: PathBuf,
    pub name: String,
    pub kind: MediaKind,
    pub bytes: u64,
    pub modified: SystemTime,
    pub starred: bool,
    pub title: String,
    pub game: String,
    pub tags: Vec<String>,
    pub notes: String,
    pub folder: Option<String>,
    /// Filled in once the file has been probed.
    pub duration: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub audio_tracks: u32,
}

impl LibraryItem {
    /// The name to show: the title if one was given, else the file name
    /// without the date, time and kind Cinder put in it (those show apart,
    /// under the name), else the game, else the kind of capture.
    pub fn display_title(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.clone();
        }
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or(&self.name);
        let name = readable_stem(stem);
        if !name.is_empty() {
            return name;
        }
        if !self.game.trim().is_empty() {
            return self.game.clone();
        }
        match self.kind {
            MediaKind::Session => "Recording",
            MediaKind::Screenshot => "Screenshot",
            _ => "Clip",
        }
        .into()
    }

    /// When the capture was made, for the line under its name.
    pub fn when(&self) -> String {
        when(self.modified, SystemTime::now())
    }

    pub fn is_video(&self) -> bool {
        matches!(self.kind, MediaKind::Clip | MediaKind::Session)
    }

    /// Every word of `q` is found in the title, file name, game, folder
    /// (the Library folder or the one on disk), tags or notes.
    pub fn matches_search(&self, q: &str) -> bool {
        let q = q.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        if words.is_empty() {
            return true;
        }
        let disk_folder = self.path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("");
        let mut hay = [self.name.as_str(), self.title.as_str(), self.game.as_str(), self.notes.as_str(), self.folder.as_deref().unwrap_or(""), disk_folder].join("\n");
        for t in &self.tags {
            hay.push('\n');
            hay.push_str(t);
        }
        let hay = hay.to_lowercase();
        words.iter().all(|w| hay.contains(w))
    }
}

/// Add `tag` to a comma separated list, or take it off if it is there.
pub fn toggle_tag(tags: &str, tag: &str) -> String {
    let tag = tag.replace(',', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let mut all = split_tags(tags);
    let n = all.len();
    all.retain(|t| !t.eq_ignore_ascii_case(&tag));
    if all.len() == n && !tag.is_empty() {
        all.push(tag);
    }
    all.join(", ")
}

/// Every tag in use, the most used first.
pub fn known_tags(items: &[LibraryItem]) -> Vec<String> {
    let mut count: BTreeMap<String, (usize, &str)> = BTreeMap::new();
    for t in items.iter().flat_map(|i| &i.tags) {
        count.entry(t.to_lowercase()).or_insert((0, t)).0 += 1;
    }
    let mut all: Vec<(usize, &str)> = count.into_values().collect();
    all.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    all.into_iter().map(|(_, t)| t.to_string()).collect()
}

/// What people say about a capture, edited in its popup.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub title: String,
    pub game: String,
    pub tags: String,
    pub notes: String,
}

impl Meta {
    pub fn of(item: &LibraryItem) -> Self {
        Self { title: item.title.clone(), game: item.game.clone(), tags: item.tags.join(", "), notes: item.notes.clone() }
    }
}

pub fn split_tags(s: &str) -> Vec<String> {
    let mut out: Vec<String> = s.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    out.dedup();
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    pub clips: (u64, usize),
    pub sessions: (u64, usize),
    pub screenshots: (u64, usize),
}

impl Totals {
    pub fn of(items: &[LibraryItem]) -> Self {
        let mut t = Totals::default();
        for i in items {
            let slot = match i.kind {
                MediaKind::Clip => &mut t.clips,
                MediaKind::Session => &mut t.sessions,
                MediaKind::Screenshot => &mut t.screenshots,
                MediaKind::BufferTemp => continue,
            };
            slot.0 += i.bytes;
            slot.1 += 1;
        }
        t
    }

    pub fn total_bytes(&self) -> u64 {
        self.clips.0 + self.sessions.0 + self.screenshots.0
    }
}

const VIDEO_EXT: [&str; 4] = ["mkv", "mp4", "mov", "webm"];
const IMAGE_EXT: [&str; 3] = ["png", "webp", "jpg"];

fn kind_str(k: MediaKind) -> &'static str {
    match k {
        MediaKind::Clip => "clip",
        MediaKind::Session => "session",
        MediaKind::Screenshot => "screenshot",
        MediaKind::BufferTemp => "temp",
    }
}

fn kind_from(s: &str) -> MediaKind {
    match s {
        "session" => MediaKind::Session,
        "screenshot" => MediaKind::Screenshot,
        "temp" => MediaKind::BufferTemp,
        _ => MediaKind::Clip,
    }
}

// ---- database -------------------------------------------------------------------

pub fn db_path() -> PathBuf {
    Config::data_dir().join("library.db")
}

const SCHEMA_VERSION: i32 = 3;

pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(3))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS media(
                path TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                modified INTEGER NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                game TEXT NOT NULL DEFAULT '',
                tags TEXT NOT NULL DEFAULT '',
                notes TEXT NOT NULL DEFAULT '',
                folder TEXT,
                starred INTEGER NOT NULL DEFAULT 0,
                duration REAL,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                audio_tracks INTEGER NOT NULL DEFAULT 0,
                added INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS media_modified ON media(modified DESC);
            CREATE TABLE IF NOT EXISTS folders(name TEXT PRIMARY KEY, created INTEGER NOT NULL);",
        )?;
        // Carry stars over from the 1.0 stars.json.
        for p in load_legacy_stars() {
            conn.execute("UPDATE media SET starred = 1 WHERE path = ?1", params![p.to_string_lossy()])?;
        }
        conn.pragma_update(None, "user_version", 1)?;
    }
    if version < 2 {
        // 2.0 pre-release: a `markers` column. The feature is gone, but the
        // column stays so databases at either version agree; it is unused.
        conn.execute_batch("ALTER TABLE media ADD COLUMN markers TEXT NOT NULL DEFAULT '';")?;
        conn.pragma_update(None, "user_version", 2)?;
    }
    if version < 3 {
        // Folders get a colour (an index into the swatches, -1 for "by
        // name") and an optional emoji.
        conn.execute_batch("ALTER TABLE folders ADD COLUMN color INTEGER NOT NULL DEFAULT -1; ALTER TABLE folders ADD COLUMN emoji TEXT NOT NULL DEFAULT '';")?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(conn)
}

fn secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

struct FileEntry {
    path: PathBuf,
    kind: MediaKind,
    bytes: u64,
    modified: SystemTime,
}

/// Files in `dir` and, one level down, in its folders (per-game folders),
/// leaving out hidden folders and the `skip` folders (other capture roots
/// that happen to sit inside this one).
fn scan_dir(dir: &Path, kind: MediaKind, exts: &[&str], skip: &[&Path], out: &mut Vec<FileEntry>) {
    scan_level(dir, kind, exts, skip, 1, out);
}

fn scan_level(dir: &Path, kind: MediaKind, exts: &[&str], skip: &[&Path], depth: u32, out: &mut Vec<FileEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if depth > 0 && !hidden && entry.file_type().is_ok_and(|t| t.is_dir()) && !skip.iter().any(|s| *s == path) {
            scan_level(&path, kind, exts, skip, depth - 1, out);
            continue;
        }
        let ok_ext = path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e.to_ascii_lowercase().as_str()));
        let Ok(meta) = entry.metadata() else { continue };
        if !ok_ext || !meta.is_file() || path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        out.push(FileEntry { kind, bytes: meta.len(), modified: meta.modified().unwrap_or(UNIX_EPOCH), path });
    }
}

/// Scan the capture folders, bring the index up to date and return every
/// item, newest first.
pub fn sync(conn: &mut Connection, config: &Config) -> rusqlite::Result<Vec<LibraryItem>> {
    let s = &config.storage;
    let mut files = Vec::new();
    let roots = [s.clips_dir.as_path(), s.sessions_dir.as_path(), s.screenshots_dir.as_path(), s.projects_dir.as_path()];
    let others = |me: &Path| -> Vec<&Path> { roots.iter().copied().filter(|r| *r != me).collect() };
    scan_dir(&s.clips_dir, MediaKind::Clip, &VIDEO_EXT, &others(&s.clips_dir), &mut files);
    if s.sessions_dir != s.clips_dir {
        scan_dir(&s.sessions_dir, MediaKind::Session, &VIDEO_EXT, &others(&s.sessions_dir), &mut files);
    }
    // Screenshots aren't filed per game; their own folder only.
    scan_level(&s.screenshots_dir, MediaKind::Screenshot, &IMAGE_EXT, &[], 0, &mut files);

    let tx = conn.transaction()?;
    {
        let now = secs(SystemTime::now());
        let mut upsert = tx.prepare(
            "INSERT INTO media(path, kind, bytes, modified, added) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET kind = excluded.kind,
                 duration = CASE WHEN media.bytes != excluded.bytes OR media.modified != excluded.modified THEN NULL ELSE media.duration END,
                 bytes = excluded.bytes, modified = excluded.modified",
        )?;
        for f in &files {
            upsert.execute(params![f.path.to_string_lossy(), kind_str(f.kind), f.bytes as i64, secs(f.modified), now])?;
        }
        // Forget files that are gone.
        let present: BTreeSet<String> = files.iter().map(|f| f.path.to_string_lossy().into_owned()).collect();
        let known: Vec<String> = tx.prepare("SELECT path FROM media")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let mut del = tx.prepare("DELETE FROM media WHERE path = ?1")?;
        for p in known.iter().filter(|p| !present.contains(*p)) {
            del.execute(params![p])?;
        }
    }
    tx.commit()?;
    items(conn)
}

pub fn items(conn: &Connection) -> rusqlite::Result<Vec<LibraryItem>> {
    let mut stmt = conn.prepare(
        "SELECT path, kind, bytes, modified, starred, title, game, tags, notes, folder, duration, width, height, audio_tracks
         FROM media ORDER BY modified DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        let path = PathBuf::from(r.get::<_, String>(0)?);
        let tags: String = r.get(7)?;
        Ok(LibraryItem {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            kind: kind_from(&r.get::<_, String>(1)?),
            bytes: r.get::<_, i64>(2)? as u64,
            modified: UNIX_EPOCH + Duration::from_secs(r.get::<_, i64>(3)?.max(0) as u64),
            starred: r.get::<_, i64>(4)? != 0,
            title: r.get(5)?,
            game: r.get(6)?,
            tags: split_tags(&tags),
            notes: r.get(8)?,
            folder: r.get(9)?,
            duration: r.get(10)?,
            width: r.get::<_, i64>(11)? as u32,
            height: r.get::<_, i64>(12)? as u32,
            audio_tracks: r.get::<_, i64>(13)? as u32,
            path,
        })
    })?;
    rows.collect()
}

pub fn set_meta(conn: &Connection, path: &Path, m: &Meta) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE media SET title = ?2, game = ?3, tags = ?4, notes = ?5 WHERE path = ?1",
        params![path.to_string_lossy(), m.title.trim(), m.game.trim(), split_tags(&m.tags).join(", "), m.notes],
    )?;
    Ok(())
}

pub fn set_starred(conn: &Connection, path: &Path, starred: bool) -> rusqlite::Result<()> {
    conn.execute("UPDATE media SET starred = ?2 WHERE path = ?1", params![path.to_string_lossy(), starred as i64])?;
    Ok(())
}

pub fn set_game_if_empty(conn: &Connection, path: &Path, game: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE media SET game = ?2 WHERE path = ?1 AND game = ''", params![path.to_string_lossy(), game])?;
    Ok(())
}

pub fn set_folder(conn: &Connection, path: &Path, folder: Option<&str>) -> rusqlite::Result<()> {
    conn.execute("UPDATE media SET folder = ?2 WHERE path = ?1", params![path.to_string_lossy(), folder])?;
    Ok(())
}

pub fn set_probe(conn: &Connection, path: &Path, info: &cinder_engine::media::thumbs::MediaInfo) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE media SET duration = ?2, width = ?3, height = ?4, audio_tracks = ?5 WHERE path = ?1",
        params![path.to_string_lossy(), info.duration, info.width as i64, info.height as i64, info.audio_tracks as i64],
    )?;
    Ok(())
}

pub fn folders(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT name FROM folders ORDER BY name COLLATE NOCASE")?.query_map([], |r| r.get(0))?.collect()
}

/// How a folder looks: a swatch (by index) and an emoji, both optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderLook {
    pub color: Option<usize>,
    pub emoji: String,
}

pub fn folder_looks(conn: &Connection) -> rusqlite::Result<std::collections::HashMap<String, FolderLook>> {
    conn.prepare("SELECT name, color, emoji FROM folders")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, FolderLook { color: usize::try_from(r.get::<_, i64>(1)?).ok(), emoji: r.get(2)? })))?
        .collect()
}

pub fn set_folder_look(conn: &Connection, name: &str, look: &FolderLook) -> rusqlite::Result<()> {
    conn.execute("UPDATE folders SET color = ?2, emoji = ?3 WHERE name = ?1", params![name, look.color.map(|c| c as i64).unwrap_or(-1), look.emoji.trim()])?;
    Ok(())
}

pub fn add_folder(conn: &Connection, name: &str) -> rusqlite::Result<()> {
    let name = name.trim();
    if !name.is_empty() {
        conn.execute("INSERT OR IGNORE INTO folders(name, created) VALUES(?1, ?2)", params![name, secs(SystemTime::now())])?;
    }
    Ok(())
}

/// Rename a folder, taking its captures along. Renaming onto a folder that
/// exists merges the two.
pub fn rename_folder(conn: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    let new = new.trim();
    if new.is_empty() || new == old {
        return Ok(());
    }
    add_folder(conn, new)?;
    // The look goes with the name.
    conn.execute("UPDATE folders SET color = (SELECT color FROM folders WHERE name = ?1), emoji = (SELECT emoji FROM folders WHERE name = ?1) WHERE name = ?2", params![old, new])?;
    conn.execute("UPDATE media SET folder = ?2 WHERE folder = ?1", params![old, new])?;
    conn.execute("DELETE FROM folders WHERE name = ?1", params![old])?;
    Ok(())
}

pub fn delete_folder(conn: &Connection, name: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE media SET folder = NULL WHERE folder = ?1", params![name])?;
    conn.execute("DELETE FROM folders WHERE name = ?1", params![name])?;
    Ok(())
}

/// A new file made from `from` (a trim or a chat copy): index it, and give it
/// `from`'s title, game, tags, notes, folder and star.
pub fn carry_over(conn: &mut Connection, config: &Config, from: &Path, to: &Path) -> Result<(), String> {
    sync(conn, config).map_err(|e| e.to_string())?;
    if from == to {
        return Ok(());
    }
    conn.execute(
        "UPDATE media SET (title, game, tags, notes, folder, starred) = (SELECT title, game, tags, notes, folder, starred FROM media WHERE path = ?1) WHERE path = ?2 AND EXISTS (SELECT 1 FROM media WHERE path = ?1)",
        params![from.to_string_lossy(), to.to_string_lossy()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Rename a file on disk and keep its metadata.
pub fn rename_file(conn: &Connection, path: &Path, new_stem: &str) -> Result<PathBuf, String> {
    let stem = cinder_core::template::sanitize(new_stem.trim());
    if stem.is_empty() {
        return Err("The name can't be empty.".into());
    }
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let target = path.with_file_name(if ext.is_empty() { stem } else { format!("{stem}.{ext}") });
    if target == path {
        return Ok(target);
    }
    if target.exists() {
        return Err("A file with that name already exists.".into());
    }
    // Noted first and settled last, so the file and its title, tags and
    // folder only ever move together.
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM media WHERE path = ?1", params![target.to_string_lossy()]).map_err(|e| e.to_string())?;
    tx.execute("UPDATE media SET path = ?2 WHERE path = ?1", params![path.to_string_lossy(), target.to_string_lossy()]).map_err(|e| e.to_string())?;
    std::fs::rename(path, &target).map_err(|e| e.to_string())?;
    if let Err(e) = tx.commit() {
        let _ = std::fs::rename(&target, path);
        return Err(e.to_string());
    }
    // Its keystroke overlay keys go with it.
    let keys = cinder_core::overlay::sidecar(path);
    if keys.exists() {
        let _ = std::fs::rename(&keys, cinder_core::overlay::sidecar(&target));
    }
    Ok(target)
}

// ---- thumbnails ---------------------------------------------------------------------

/// Height of cached thumbnails, in pixels.
pub const THUMB_H: u32 = 216;

/// Height of the large still Home shows for the newest clip.
pub const POSTER_H: u32 = 720;

fn thumb_cache_path(item: &LibraryItem, height: u32) -> PathBuf {
    thumb_cache_file(&item.path, item.bytes, item.modified, height)
}

fn thumb_cache_file(path: &Path, bytes: u64, modified: SystemTime, height: u32) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    bytes.hash(&mut h);
    secs(modified).hash(&mut h);
    let name = if height == THUMB_H { format!("{:016x}.png", h.finish()) } else { format!("{:016x}-{height}.png", h.finish()) };
    Config::cache_dir().join("thumbs").join(name)
}

/// RGBA thumbnail for an item, from the cache or freshly made.
pub fn thumbnail(item: &LibraryItem) -> Option<(u32, u32, Vec<u8>)> {
    still(item, THUMB_H)
}

/// A still of `height` pixels (or the source's own, if smaller), cached.
pub fn still(item: &LibraryItem, height: u32) -> Option<(u32, u32, Vec<u8>)> {
    let height = if item.height > 0 { height.min(item.height) } else { height };
    let cache = thumb_cache_path(item, height);
    if let Ok(img) = image::open(&cache) {
        let img = img.to_rgba8();
        return Some((img.width(), img.height(), img.into_raw()));
    }
    let (w, h, rgba) = if item.is_video() {
        let t = cinder_engine::media::thumbs::poster(&item.path, height).ok()?;
        (t.width, t.height, t.rgba)
    } else {
        let img = image::open(&item.path).ok()?;
        let img = img.resize(height * 4, height, image::imageops::FilterType::Triangle).to_rgba8();
        (img.width(), img.height(), img.into_raw())
    };
    if let Some(buf) = image::RgbaImage::from_raw(w, h, rgba.clone()) {
        let _ = save_png(&buf, &cache);
    }
    Some((w, h, rgba))
}

/// Written aside and renamed, so nobody (this app or a notification daemon)
/// reads a half-written picture.
fn save_png(img: &image::RgbaImage, to: &Path) -> Option<()> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    std::fs::create_dir_all(to.parent()?).ok()?;
    let part = to.with_extension(format!("{}.part", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let done = img.save_with_format(&part, image::ImageFormat::Png).is_ok() && std::fs::rename(&part, to).is_ok();
    if !done {
        let _ = std::fs::remove_file(&part);
    }
    done.then_some(())
}

/// A video's thumbnail as a picture file, for the save notification. The
/// clip isn't in the Library yet then, but the Library finds this one in
/// the cache afterwards instead of making its own.
pub fn thumbnail_file(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    let cache = thumb_cache_file(path, meta.len(), meta.modified().ok()?, THUMB_H);
    if !cache.exists() {
        let t = cinder_engine::media::thumbs::poster(path, THUMB_H).ok()?;
        save_png(&image::RgbaImage::from_raw(t.width, t.height, t.rgba)?, &cache)?;
    }
    Some(cache)
}

/// A path as a `file://` address.
pub fn file_uri(path: &Path) -> String {
    format!("file://{}", percent_encode(&path.to_string_lossy()))
}

/// Stills for scrubbing a clip's card: about one a second (keyframes come
/// every second), 6 to 24 of them.
pub fn filmstrip_count(item: &LibraryItem) -> usize {
    item.duration.map_or(20, |d| d.round().clamp(6.0, 24.0) as usize)
}

/// Columns in a cached filmstrip sheet.
const STRIP_COLS: u32 = 6;

fn filmstrip_cache_path(item: &LibraryItem, count: usize) -> PathBuf {
    thumb_cache_path(item, THUMB_H).with_extension(format!("strip{count}.jpg"))
}

/// A clip's scrubbing stills, `(width, height, one RGBA buffer per still)`,
/// from the cache (one JPEG sheet, a few hundred KB) or freshly made.
pub fn filmstrip(item: &LibraryItem) -> Option<(u32, u32, Vec<Vec<u8>>)> {
    let count = filmstrip_count(item);
    let cache = filmstrip_cache_path(item, count);
    if let Ok(img) = image::open(&cache) {
        let sheet = img.to_rgba8();
        let rows = (count as u32).div_ceil(STRIP_COLS);
        let (w, h) = (sheet.width() / STRIP_COLS, sheet.height() / rows.max(1));
        if w > 0 && h > 0 {
            let frames = (0..count as u32).map(|i| image::imageops::crop_imm(&sheet, (i % STRIP_COLS) * w, (i / STRIP_COLS) * h, w, h).to_image().into_raw()).collect();
            return Some((w, h, frames));
        }
    }
    let stills = cinder_engine::media::thumbs::filmstrip(&item.path, count, THUMB_H).ok().filter(|s| !s.is_empty())?;
    let (w, h) = (stills[0].width, stills[0].height);
    let rows = (stills.len() as u32).div_ceil(STRIP_COLS);
    let mut sheet = image::RgbImage::new(w * STRIP_COLS, h * rows);
    for (i, s) in stills.iter().enumerate() {
        if let Some(img) = image::RgbaImage::from_raw(s.width, s.height, s.rgba.clone()) {
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            image::imageops::replace(&mut sheet, &rgb, ((i as u32 % STRIP_COLS) * w) as i64, ((i as u32 / STRIP_COLS) * h) as i64);
        }
    }
    if let Some(dir) = cache.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // In memory first, then in one go under its name: a crash or a full
    // disk leaves no half of a sheet to be shown later.
    let mut jpeg = Vec::new();
    let part = thumb_cache_path(item, THUMB_H).with_extension(format!("{count}.part"));
    if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82).encode_image(&sheet).is_ok()
        && (std::fs::write(&part, &jpeg).is_err() || std::fs::rename(&part, &cache).is_err())
    {
        let _ = std::fs::remove_file(&part);
    }
    Some((w, h, stills.into_iter().map(|s| s.rgba).collect()))
}

/// Once per run, in the background: delete pictures of captures that are
/// gone, and unfinished copies a crash left among the clips.
pub fn sweep_leftovers(config: &Config, items: &[LibraryItem]) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let s = &config.storage;
    // A folder that isn't there may be on a drive that is only unplugged:
    // its captures will want their pictures again.
    if !s.clips_dir.is_dir() {
        return;
    }
    ONCE.call_once(|| {
        let live: std::collections::HashSet<String> =
            items.iter().filter_map(|i| Some(crate::cache_sweep::key_of(&file_name(&thumb_cache_path(i, THUMB_H)))?.to_string())).collect();
        let clips = [s.clips_dir.clone(), s.sessions_dir.clone()];
        std::thread::spawn(move || {
            const DAY: Duration = Duration::from_secs(24 * 3600);
            match crate::cache_sweep::sweep(&Config::cache_dir().join("thumbs"), &live, DAY, SystemTime::now()) {
                Ok(s) if s.files > 0 => tracing::info!("deleted {} pictures of captures that are gone ({})", s.files, human_bytes(s.bytes)),
                Ok(_) => {}
                Err(e) => tracing::warn!("could not tidy the picture cache: {e}"),
            }
            for dir in clips {
                cinder_engine::media::share::sweep_unfinished(&dir, DAY);
            }
        });
    });
}

/// Make a clip's scrubbing stills ahead of time, if not cached yet.
pub fn prepare_filmstrip(item: &LibraryItem) {
    if !filmstrip_cache_path(item, filmstrip_count(item)).exists() {
        let _ = filmstrip(item);
    }
}

fn legacy_stars_path() -> PathBuf {
    Config::config_dir().join("stars.json")
}

fn load_legacy_stars() -> BTreeSet<PathBuf> {
    std::fs::read_to_string(legacy_stars_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// What an automatic cleanup did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CleanupReport {
    /// Names of the files removed.
    pub removed: Vec<String>,
    /// The storage limit can't be met without deleting starred captures
    /// (which never happens).
    pub shortfall: Option<cleanup::Shortfall>,
}

pub fn run_cleanup(config: &Config, items: &[LibraryItem]) -> CleanupReport {
    let stored: Vec<StoredItem> = items
        .iter()
        .enumerate()
        .map(|(i, it)| StoredItem { id: i as u64, kind: it.kind, bytes: it.bytes, created: it.modified, starred: it.starred })
        .collect();
    let rules = &config.storage.cleanup;
    let mut removed = Vec::new();
    let plan = cleanup::plan(&stored, rules, SystemTime::now());
    for (id, _reason) in plan.delete {
        let item = &items[id as usize];
        // Belt and braces: a starred capture is never removed.
        if item.starred {
            continue;
        }
        let res = if rules.use_trash { move_to_trash(&item.path).map(|_| ()) } else { std::fs::remove_file(&item.path) };
        match res {
            Ok(()) => removed.push(item.name.clone()),
            Err(e) => tracing::warn!("cleanup could not remove {}: {e}", item.path.display()),
        }
    }
    CleanupReport { removed, shortfall: plan.shortfall }
}

/// A file moved to the trash, with what's needed to put it back.
#[derive(Debug, Clone, PartialEq)]
pub struct Trashed {
    pub original: PathBuf,
    pub file: PathBuf,
    pub info: PathBuf,
    /// An edit was saved over it (see [`restore_replaced`]).
    pub replaced: bool,
}

/// Put `new` in the place of `path`, which goes to the trash.
pub fn replace_file(path: &Path, new: &Path) -> Result<Trashed, String> {
    let mut t = move_to_trash(path).map_err(|e| format!("The original could not be moved to the trash, so it was left alone: {e}"))?;
    if let Err(e) = std::fs::rename(new, path) {
        let _ = restore_from_trash(&t);
        return Err(format!("The edit could not take its place, so the original is back: {e}"));
    }
    t.replaced = true;
    Ok(t)
}

/// Put a trashed file back where it was. Fails rather than overwrite a new
/// file of the same name, unless that is the edit that replaced it: that
/// moves to `keep`, or to the trash, and back if this comes to nothing.
pub fn restore_replaced(t: &Trashed, keep: Option<&Path>) -> std::io::Result<()> {
    if !t.replaced || !t.original.exists() {
        return restore_from_trash(t);
    }
    if !t.file.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "the original is no longer in the trash"));
    }
    use cinder_core::overlay::sidecar;
    match keep {
        Some(to) => {
            std::fs::rename(&t.original, to)?;
            let _ = std::fs::rename(sidecar(&t.original), sidecar(to));
            restore_from_trash(t).inspect_err(|_| {
                // What a failed copy left is not the original.
                if t.file.exists() && std::fs::rename(to, &t.original).is_ok() {
                    let _ = std::fs::rename(sidecar(to), sidecar(&t.original));
                }
            })
        }
        None => {
            let edit = move_to_trash(&t.original)?;
            restore_from_trash(t).inspect_err(|_| {
                if t.file.exists() {
                    let _ = std::fs::remove_file(&t.original);
                    let _ = restore_from_trash(&edit);
                }
            })
        }
    }
}

/// Put a trashed file back where it was. Never over another file.
pub fn restore_from_trash(t: &Trashed) -> std::io::Result<()> {
    if t.original.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} exists again", t.original.display())));
    }
    if let Some(dir) = t.original.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::rename(&t.file, &t.original).is_err() {
        std::fs::copy(&t.file, &t.original)?;
        std::fs::remove_file(&t.file)?;
    }
    let _ = std::fs::rename(cinder_core::overlay::sidecar(&t.file), cinder_core::overlay::sidecar(&t.original));
    let _ = std::fs::remove_file(&t.info);
    Ok(())
}

/// Move a file to the freedesktop trash (`~/.local/share/Trash`).
pub fn move_to_trash(path: &Path) -> std::io::Result<Trashed> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| std::io::Error::other("no home directory"))?;
    move_to_trash_in(path, &data.join("Trash"))
}

fn move_to_trash_in(path: &Path, trash: &Path) -> std::io::Result<Trashed> {
    let files = trash.join("files");
    let info = trash.join("info");
    std::fs::create_dir_all(&files)?;
    std::fs::create_dir_all(&info)?;
    let name = path.file_name().ok_or_else(|| std::io::Error::other("no file name"))?.to_string_lossy().into_owned();
    let abs = std::fs::canonicalize(path)?;
    let when = chrono_like_now();
    // Making the note claims the name, as the trash's rules say: two moves
    // at once (or another program's) can never land on the same one.
    let mut target = name.clone();
    let mut n = 1;
    let mut note = loop {
        if !files.join(&target).exists() {
            match std::fs::File::create_new(info.join(format!("{target}.trashinfo"))) {
                Ok(f) => break f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        n += 1;
        target = format!("{n}.{name}");
    };
    let done = Trashed { original: abs.clone(), file: files.join(&target), info: info.join(format!("{target}.trashinfo")), replaced: false };
    std::io::Write::write_all(&mut note, format!("[Trash Info]\nPath={}\nDeletionDate={when}\n", percent_encode(&abs.to_string_lossy())).as_bytes())?;
    if std::fs::rename(path, files.join(&target)).is_err() {
        // Different filesystem: fall back to copy + delete.
        if let Err(e) = std::fs::copy(path, &done.file).and_then(|_| std::fs::remove_file(path)) {
            // Still where it was: no half of it stays in the trash.
            if path.exists() {
                let _ = std::fs::remove_file(&done.file);
                let _ = std::fs::remove_file(&done.info);
            }
            return Err(e);
        }
    }
    // The file's overlay keys travel with it, and come back with it.
    let keys = cinder_core::overlay::sidecar(path);
    if keys.exists() && std::fs::rename(&keys, cinder_core::overlay::sidecar(&files.join(&target))).is_err() {
        let _ = std::fs::remove_file(&keys);
    }
    Ok(done)
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn chrono_like_now() -> String {
    // Local time without pulling chrono into the UI crate's public surface.
    let out = std::process::Command::new("date").arg("+%Y-%m-%dT%H:%M:%S").output();
    out.ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_owned()).unwrap_or_default()
}

pub fn human_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{b} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// How long ago `t` was, for its first day; after that the date and time.
fn when(t: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(t).unwrap_or_default().as_secs();
    let n = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => n(secs / 3600, "hour"),
        _ => {
            let (t, now): (chrono::DateTime<chrono::Local>, chrono::DateTime<chrono::Local>) = (t.into(), now.into());
            let this_year = t.format("%Y").to_string() == now.format("%Y").to_string();
            t.format(if this_year { "%-d %b, %H:%M" } else { "%-d %b %Y" }).to_string()
        }
    }
}

/// Open a file with the desktop's default app, or reveal its folder.
/// A free path next to `path`: same stem, optional " (suffix)", new extension,
/// and " 2", " 3"... if that name is taken. Never overwrites anything.
/// A path's file name for messages.
pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn sibling_path(path: &Path, suffix: Option<&str>, ext: &str) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new("."));
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let base = match suffix {
        Some(s) => format!("{stem} ({s})"),
        None => stem,
    };
    let mut candidate = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base} {n}.{ext}"));
        n += 1;
    }
    candidate
}

pub fn open_path(path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

pub fn reveal(path: &Path) {
    // Ask the file manager to select the file; fall back to opening the folder.
    let uri = file_uri(path);
    let ok = std::process::Command::new("dbus-send")
        .args([
            "--session",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("array:string:{uri}"),
            "string:",
        ])
        .status()
        .is_ok_and(|s| s.success());
    if !ok
        && let Some(dir) = path.parent() {
            open_path(dir);
        }
}

/// A file stem without the parts Cinder adds: dates, times, stamps, the
/// kind of capture and a " (2)" counter. "Java_2026-12-18_14-08-34_clip" and
/// "Java_261218-140834" both read "Java"; "Boss fight" stays as it is.
pub fn readable_stem(stem: &str) -> String {
    let stem = match stem.rfind(" (") {
        Some(i) if stem.ends_with(')') && stem[i + 2..stem.len() - 1].chars().all(|c| c.is_ascii_digit()) => &stem[..i],
        _ => stem,
    };
    let noise = |p: &str| {
        let digits = p.chars().filter(|c| c.is_ascii_digit()).count();
        let mostly_numbers = digits >= 4 && p.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | ':'));
        mostly_numbers || matches!(p.to_ascii_lowercase().as_str(), "clip" | "session" | "recording" | "screenshot" | "desktop" | "replay")
            || (p.ends_with('p') && p[..p.len() - 1].parse::<u32>().is_ok())
            || (p.ends_with("fps") && p[..p.len() - 3].parse::<u32>().is_ok())
    };
    stem.split(['_', ' ']).filter(|p| !p.is_empty() && !noise(p)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {

    #[test]
    fn renaming_a_folder_takes_its_captures_along() {
        let dir = std::env::temp_dir().join(format!("cinder-folder-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = open_db(&dir.join("library.db")).unwrap();
        add_folder(&db, "Java").unwrap();
        add_folder(&db, "Best of").unwrap();
        db.execute("INSERT INTO media(path, kind, bytes, modified, added, folder) VALUES('/v/a.mkv', 'clip', 1, 0, 0, 'Java')", []).unwrap();
        set_folder_look(&db, "Java", &FolderLook { color: Some(3), emoji: "⛏".into() }).unwrap();
        rename_folder(&db, "Java", "Minecraft").unwrap();
        assert_eq!(folder_looks(&db).unwrap().get("Minecraft"), Some(&FolderLook { color: Some(3), emoji: "⛏".into() }), "the look goes with the name");
        assert_eq!(folders(&db).unwrap(), vec!["Best of".to_string(), "Minecraft".to_string()]);
        let f: String = db.query_row("SELECT folder FROM media WHERE path = '/v/a.mkv'", [], |r| r.get(0)).unwrap();
        assert_eq!(f, "Minecraft");
        // Onto an existing folder: the two merge.
        rename_folder(&db, "Minecraft", "Best of").unwrap();
        assert_eq!(folders(&db).unwrap(), vec!["Best of".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlay_keys_follow_trash_and_back() {
        let dir = std::env::temp_dir().join(format!("cinder-keys-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("a.mkv");
        std::fs::write(&clip, b"x").unwrap();
        std::fs::write(cinder_core::overlay::sidecar(&clip), b"{}").unwrap();
        let t = move_to_trash_in(&clip, &dir.join("Trash")).unwrap();
        assert!(!cinder_core::overlay::sidecar(&clip).exists());
        restore_from_trash(&t).unwrap();
        assert!(cinder_core::overlay::sidecar(&clip).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_at_once_never_share_a_name_in_the_trash() {
        let dir = std::env::temp_dir().join(format!("cinder-trash-race-{}", std::process::id()));
        let trash = dir.join("Trash");
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for t in 0..8 {
                let (dir, trash, start) = (&dir, &trash, &start);
                s.spawn(move || {
                    let own = dir.join(t.to_string());
                    std::fs::create_dir_all(&own).unwrap();
                    start.wait();
                    for n in 0..20 {
                        std::fs::write(own.join("clip.mkv"), format!("{t} {n}")).unwrap();
                        let done = move_to_trash_in(&own.join("clip.mkv"), trash).unwrap();
                        assert_eq!(std::fs::read_to_string(&done.file).unwrap(), format!("{t} {n}"));
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(trash.join("files")).unwrap().count(), 160, "every file is there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_keeps_the_notes_or_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("cinder-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = open_db(&dir.join("library.db")).unwrap();
        let (a, b) = (dir.join("a.mkv"), dir.join("b.mkv"));
        std::fs::write(&a, "a").unwrap();
        let add = |p: &Path, title: &str| {
            db.execute("INSERT INTO media(path, kind, bytes, modified, added, title) VALUES(?1, 'clip', 1, 0, 0, ?2)", params![p.to_string_lossy(), title]).unwrap();
        };
        let title = |p: &Path| db.query_row("SELECT title FROM media WHERE path = ?1", params![p.to_string_lossy()], |r| r.get::<_, String>(0)).ok();
        add(&a, "Mine");
        // Left over from a file that is no longer there.
        add(&b, "Old");
        assert_eq!(rename_file(&db, &a, "b").unwrap(), b);
        assert!(!a.exists() && b.exists());
        assert_eq!((title(&a), title(&b)), (None, Some("Mine".into())));
        // Never over another file.
        std::fs::write(&a, "another").unwrap();
        assert!(rename_file(&db, &b, "a").is_err());
        // The file can't be moved: its notes stay with it.
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
        assert!(rename_file(&db, &b, "c").is_err());
        assert_eq!((title(&b), title(&dir.join("c.mkv"))), (Some("Mine".into()), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn trashed_files_can_be_put_back() {
        let dir = std::env::temp_dir().join(format!("cinder-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        let clip = dir.join("clips/a b.mkv");
        std::fs::write(&clip, b"x").unwrap();
        let t = move_to_trash_in(&clip, &dir.join("Trash")).unwrap();
        assert!(!clip.exists() && t.file.exists() && t.info.exists());
        assert!(std::fs::read_to_string(&t.info).unwrap().contains("a%20b.mkv"));
        // A second file of the same name gets its own trash entry.
        std::fs::write(&clip, b"y").unwrap();
        let t2 = move_to_trash_in(&clip, &dir.join("Trash")).unwrap();
        assert_ne!(t.file, t2.file);
        restore_from_trash(&t).unwrap();
        assert_eq!(std::fs::read(&clip).unwrap(), b"x");
        assert!(!t.info.exists());
        // Never over a file that's back in its place.
        assert!(restore_from_trash(&t2).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2_580_000), "2.6 MB");
        assert_eq!(human_bytes(200_000_000_000), "200.0 GB");
    }

    fn item(path: &str) -> LibraryItem {
        LibraryItem {
            path: PathBuf::from(path),
            name: Path::new(path).file_name().unwrap().to_string_lossy().into_owned(),
            kind: MediaKind::Clip,
            bytes: 1,
            modified: UNIX_EPOCH,
            starred: false,
            title: String::new(),
            game: "Apex Legends".into(),
            tags: vec!["clutch".into()],
            notes: String::new(),
            folder: None,
            duration: None,
            width: 0,
            height: 0,
            audio_tracks: 0,
        }
    }

    /// Scrubbing stills, made then read back from the cache:
    /// `CINDER_QA_CLIP=… cargo test --release filmstrip_cache -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn filmstrip_cache() {
        let Some(p) = std::env::var_os("CINDER_QA_CLIP") else { return };
        let mut it = item(p.to_str().unwrap());
        let meta = std::fs::metadata(&it.path).unwrap();
        (it.bytes, it.modified, it.kind) = (meta.len(), meta.modified().unwrap(), MediaKind::Clip);
        it.duration = Some(cinder_engine::media::thumbs::info(&it.path).unwrap().duration);
        let _ = std::fs::remove_file(filmstrip_cache_path(&it, filmstrip_count(&it)));
        let t = std::time::Instant::now();
        let (w, h, made) = filmstrip(&it).unwrap();
        let cold = t.elapsed();
        let t = std::time::Instant::now();
        let (w2, h2, cached) = filmstrip(&it).unwrap();
        let warm = t.elapsed();
        let kb = std::fs::metadata(filmstrip_cache_path(&it, filmstrip_count(&it))).unwrap().len() / 1024;
        eprintln!("{} stills {w}x{h}: made in {cold:?}, from cache in {warm:?} ({kb} KB)", made.len());
        assert_eq!((w, h, made.len()), (w2, h2, cached.len()));
    }

    #[test]
    fn search_and_titles() {
        let i = item("/v/Apex 2026-12-15.mkv");
        assert_eq!(i.display_title(), "Apex");
        assert_eq!(readable_stem("Java_2026-12-18_14-08-34_clip"), "Java");
        assert_eq!(readable_stem("Deep Rock_261218-140834 (2)"), "Deep Rock");
        assert_eq!(readable_stem("Boss fight"), "Boss fight");
        assert_eq!(readable_stem("Desktop_261218-140834"), "");
        // Nothing left: the game, else the kind.
        let mut d = item("/v/Desktop_261218-140834.mkv");
        assert_eq!(d.display_title(), "Apex Legends");
        d.game.clear();
        assert_eq!(d.display_title(), "Clip");
        assert!(i.matches_search("apex legends"));
        assert!(i.matches_search("CLUTCH"));
        assert!(!i.matches_search("valorant"));
        // Folders count, and every word must match somewhere.
        let mut f = item("/v/Deep Rock/Boss fight.mkv");
        f.folder = Some("Highlights".into());
        assert!(f.matches_search("highlights"));
        assert!(f.matches_search("deep rock boss"));
        assert!(!f.matches_search("boss valorant"));
        assert!(f.matches_search("   "));
        assert_eq!(split_tags(" a, b ,,a"), vec!["a", "b", "a"]);
    }

    #[test]
    fn database_round_trip() {
        let root = std::env::temp_dir().join(format!("cinder-db-{}", std::process::id()));
        let mut config = Config::default();
        config.storage.clips_dir = root.join("clips");
        config.storage.sessions_dir = root.join("sessions");
        config.storage.screenshots_dir = root.join("shots");
        std::fs::create_dir_all(&config.storage.clips_dir).unwrap();
        std::fs::create_dir_all(&config.storage.screenshots_dir).unwrap();
        let clip = config.storage.clips_dir.join("a.mkv");
        std::fs::write(&clip, b"x").unwrap();
        std::fs::write(config.storage.screenshots_dir.join("s.png"), b"x").unwrap();
        std::fs::write(config.storage.clips_dir.join("notes.txt"), b"x").unwrap();

        let mut db = open_db(&root.join("lib.db")).unwrap();
        let items = sync(&mut db, &config).unwrap();
        assert_eq!(items.len(), 2);

        set_meta(&db, &clip, &Meta { title: "Ace".into(), game: "Valorant".into(), tags: "ace, clutch".into(), notes: "n".into() }).unwrap();
        set_starred(&db, &clip, true).unwrap();
        add_folder(&db, "Best of").unwrap();
        set_folder(&db, &clip, Some("Best of")).unwrap();
        let renamed = rename_file(&db, &clip, "Ace round").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "Ace round.mkv");

        let items = sync(&mut db, &config).unwrap();
        let a = items.iter().find(|i| i.path == renamed).unwrap();
        assert_eq!((a.title.as_str(), a.game.as_str(), a.starred), ("Ace", "Valorant", true));
        assert_eq!(a.tags, vec!["ace", "clutch"]);
        assert_eq!(a.folder.as_deref(), Some("Best of"));
        assert_eq!(folders(&db).unwrap(), vec!["Best of"]);

        // A file that disappears is forgotten.
        std::fs::remove_file(&renamed).unwrap();
        assert_eq!(sync(&mut db, &config).unwrap().len(), 1);
        delete_folder(&db, "Best of").unwrap();
        assert!(folders(&db).unwrap().is_empty());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn game_folders_are_scanned() {
        let root = std::env::temp_dir().join(format!("cinder-db-games-{}", std::process::id()));
        let mut config = Config::default();
        config.storage.clips_dir = root.join("clips");
        // Sessions inside the clips folder must not show up as clips.
        config.storage.sessions_dir = root.join("clips").join("Sessions");
        config.storage.screenshots_dir = root.join("shots");
        let game = config.storage.clips_dir.join("Deep Rock");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&config.storage.sessions_dir).unwrap();
        std::fs::create_dir_all(config.storage.clips_dir.join(".hidden")).unwrap();
        let clip = game.join("a.mkv");
        std::fs::write(&clip, b"x").unwrap();
        std::fs::write(config.storage.clips_dir.join("top.mkv"), b"x").unwrap();
        std::fs::write(config.storage.clips_dir.join(".hidden/no.mkv"), b"x").unwrap();
        std::fs::write(config.storage.sessions_dir.join("s.mkv"), b"x").unwrap();

        let mut db = open_db(&root.join("lib.db")).unwrap();
        let items = sync(&mut db, &config).unwrap();
        let kinds: BTreeSet<(String, &str)> = items.iter().map(|i| (i.name.clone(), kind_str(i.kind))).collect();
        assert_eq!(kinds, BTreeSet::from([("a.mkv".into(), "clip"), ("top.mkv".into(), "clip"), ("s.mkv".into(), "session")]));

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn sibling_paths_never_collide() {
        let dir = std::env::temp_dir().join(format!("cinder-sib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Game 2026-12-15.mkv");
        std::fs::write(&src, b"x").unwrap();
        assert_eq!(sibling_path(&src, None, "mp4"), dir.join("Game 2026-12-15.mp4"));
        let trim = sibling_path(&src, Some("trim"), "mkv");
        assert_eq!(trim, dir.join("Game 2026-12-15 (trim).mkv"));
        std::fs::write(&trim, b"x").unwrap();
        assert_eq!(sibling_path(&src, Some("trim"), "mkv"), dir.join("Game 2026-12-15 (trim) 2.mkv"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn encodes_paths() {
        assert_eq!(percent_encode("/a b/ü.mkv"), "/a%20b/%C3%BC.mkv");
    }

    #[test]
    fn a_day_counts_back_and_then_there_is_a_date() {
        let now = SystemTime::now();
        let ago = |s: u64| when(now - Duration::from_secs(s), now);
        assert_eq!(ago(5), "Just now");
        assert_eq!(ago(12 * 60 + 30), "12 min ago");
        assert_eq!(ago(3700), "1 hour ago");
        assert_eq!(ago(23 * 3600 + 3000), "23 hours ago");
        assert!(!ago(86_400).contains("ago"));
        assert_eq!(when(now + Duration::from_secs(50), now), "Just now", "a clock that is off");
    }

    #[test]
    fn tags_go_on_and_off() {
        assert_eq!(toggle_tag("", " funny "), "funny");
        assert_eq!(toggle_tag("clutch, funny", "Funny"), "clutch");
        assert_eq!(toggle_tag("clutch", "one, two"), "clutch, one two", "a comma would make two of it");
        assert_eq!(toggle_tag("clutch", "  "), "clutch");
    }
}
