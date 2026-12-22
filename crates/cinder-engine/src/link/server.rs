//! Loopback-only HTTP server behind a cloudflared quick tunnel. Every request is treated as hostile.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Item {
    pub video: PathBuf,
    /// The clip `video` was made from (or is): once it is deleted, so is the link.
    pub source: PathBuf,
    pub thumb: Option<PathBuf>,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub duration: f64,
}

#[derive(Clone, Copy)]
struct Limits {
    head_deadline: Duration,
    write_timeout: Duration,
    max_conns: usize,
}

const LIMITS: Limits = Limits {
    head_deadline: Duration::from_secs(10),
    write_timeout: Duration::from_secs(30),
    max_conns: 64,
};
const MAX_HEAD: usize = 8 * 1024;
const CHUNK: usize = 64 * 1024;
/// Cap on request bytes discarded before closing, so that unread input does not turn the close into a reset.
const MAX_DRAIN: usize = 64 * 1024;
const DRAIN_TIME: Duration = Duration::from_millis(500);
const CSP: &str = "default-src 'none'; media-src 'self'; img-src 'self'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

#[derive(Default)]
struct State {
    items: HashMap<String, Item>,
    base: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Handles to live sockets, so that drop can end transfers that are blocked in a read or write.
    /// With the token each one asked for, so that revoking it can too.
    conns: Mutex<HashMap<u64, (TcpStream, Option<String>)>>,
    stop: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn conns(&self) -> MutexGuard<'_, HashMap<u64, (TcpStream, Option<String>)>> {
        self.conns.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Frees the connection's slot however the handler ends.
struct Slot(Arc<Shared>, u64);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.conns().remove(&self.1);
    }
}

pub struct Server {
    port: u16,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start() -> io::Result<Server> {
        Self::with_limits(LIMITS)
    }

    fn with_limits(limits: Limits) -> io::Result<Server> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let accept = thread::Builder::new().name("link-server".into()).spawn(move || accept_loop(listener, s, port, limits))?;
        Ok(Server {
            port,
            shared,
            accept: Some(accept),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns the item's token. Sharing the same video path again keeps the token and updates the item.
    pub fn share(&self, item: Item) -> io::Result<String> {
        let mut state = self.shared.state();
        let existing = state.items.iter().find(|(_, i)| i.video == item.video).map(|(t, _)| t.clone());
        let token = match existing {
            Some(t) => t,
            None => new_token()?,
        };
        state.items.insert(token.clone(), item);
        Ok(token)
    }

    /// The file behind `token` was renamed.
    pub fn renamed(&self, token: &str, from: &std::path::Path, to: &std::path::Path, title: Option<String>) {
        if let Some(item) = self.shared.state().items.get_mut(token) {
            for path in [&mut item.video, &mut item.source] {
                if path == from {
                    *path = to.to_path_buf();
                }
            }
            if let Some(t) = title {
                item.title = t;
            }
        }
    }

    /// Takes the token offline at once: transfers under way are cut off too.
    pub fn revoke(&self, token: &str) {
        self.shared.state().items.remove(token);
        for (conn, _) in self.shared.conns().values().filter(|(_, t)| t.as_deref() == Some(token)) {
            let _ = conn.shutdown(Shutdown::Both);
        }
    }

    /// Sets the public origin used for absolute URLs in the page.
    pub fn set_base(&self, base: Option<String>) {
        self.shared.state().base = base.map(|b| b.trim_end_matches('/').to_owned());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for (conn, _) in self.shared.conns().values() {
            let _ = conn.shutdown(Shutdown::Both);
        }
        // Wake the blocking accept. If that fails, leave the thread behind rather than hang in join.
        let woken = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)), Duration::from_secs(1)).is_ok();
        if let Some(t) = self.accept.take()
            && (woken || t.is_finished())
        {
            let _ = t.join();
        }
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, port: u16, limits: Limits) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    for (id, stream) in (0u64..).zip(listener.incoming()) {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let mut stream = match stream {
            Ok(s) => s,
            Err(e) => {
                // Typically out of file descriptors: back off instead of spinning.
                tracing::debug!("link server accept failed: {e}");
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        workers.retain(|w| !w.is_finished());
        if shared.conns().len() >= limits.max_conns {
            refuse(&mut stream);
            continue;
        }
        let Ok(handle) = stream.try_clone() else { continue };
        shared.conns().insert(id, (handle, None));
        let slot = Slot(shared.clone(), id);
        let worker = thread::Builder::new().name("link-conn".into()).spawn(move || {
            if let Err(e) = serve(&mut stream, &slot.0, slot.1, port, limits) {
                // Players routinely abandon transfers, so this is not worth more than debug.
                tracing::debug!("link server connection ended: {e}");
            }
            drop(slot);
        });
        match worker {
            Ok(w) => workers.push(w),
            Err(e) => tracing::warn!("link server could not start a thread: {e}"),
        }
    }
    // Drop has already shut these sockets down, but one may have been registered just after.
    for (conn, _) in shared.conns().values() {
        let _ = conn.shutdown(Shutdown::Both);
    }
    for w in workers {
        let _ = w.join();
    }
}

/// Runs on the accept thread, so it must never block.
fn refuse(stream: &mut TcpStream) {
    if stream.set_nonblocking(true).is_ok() {
        let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\nRetry-After: 5\r\n\r\n");
        let _ = stream.shutdown(Shutdown::Write);
        let _ = stream.read(&mut [0; MAX_HEAD]);
    }
}

fn serve(stream: &mut TcpStream, shared: &Shared, id: u64, port: u16, limits: Limits) -> io::Result<()> {
    stream.set_write_timeout(Some(limits.write_timeout))?;
    let deadline = Instant::now() + limits.head_deadline;
    let Some(head) = read_head(stream, deadline)? else {
        respond(stream, "431 Request Header Fields Too Large", &[], b"", false)?;
        return close(stream);
    };
    handle(stream, shared, id, port, &head)?;
    close(stream)
}

/// Reads up to the blank line. `None` means the head is too large.
fn read_head(stream: &mut TcpStream, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
    let mut head = Vec::new();
    let mut buf = [0; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let from = head.len().saturating_sub(3);
        head.extend_from_slice(&buf[..n]);
        if let Some(end) = head[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            head.truncate(from + end);
            return Ok((head.len() + 4 <= MAX_HEAD).then_some(head));
        }
        if head.len() >= MAX_HEAD {
            return Ok(None);
        }
    }
}

fn close(stream: &mut TcpStream) -> io::Result<()> {
    stream.shutdown(Shutdown::Write)?;
    let deadline = Instant::now() + DRAIN_TIME;
    let mut buf = [0; 1024];
    let mut drained = 0;
    while drained < MAX_DRAIN {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
    Ok(())
}

fn write_head(stream: &mut TcpStream, status: &str, extra: &[(&str, &str)], len: u64) -> io::Result<()> {
    let mut out = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n");
    for (name, value) in extra {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())
}

fn respond(stream: &mut TcpStream, status: &str, extra: &[(&str, &str)], body: &[u8], head_only: bool) -> io::Result<()> {
    write_head(stream, status, extra, body.len() as u64)?;
    if head_only { Ok(()) } else { stream.write_all(body) }
}

fn not_found(stream: &mut TcpStream, head_only: bool) -> io::Result<()> {
    respond(
        stream,
        "404 Not Found",
        &[("Content-Type", "text/plain; charset=utf-8"), ("Cache-Control", "no-store")],
        b"Not found\n",
        head_only,
    )
}

fn handle(stream: &mut TcpStream, shared: &Shared, id: u64, port: u16, head: &[u8]) -> io::Result<()> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let mut request = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) = (request.next(), request.next(), request.next(), request.next()) else {
        return respond(stream, "400 Bad Request", &[], b"", false);
    };
    if !version.starts_with("HTTP/1.") {
        return respond(stream, "400 Bad Request", &[], b"", false);
    }
    let head_only = method == "HEAD";
    if method != "GET" && !head_only {
        return respond(stream, "405 Method Not Allowed", &[("Allow", "GET, HEAD")], b"", false);
    }
    // Range is only defined for GET. More than one Range header counts as a multi-range request, which is ignored.
    let mut ranges = lines
        .filter_map(|l| l.split_once(':'))
        .filter(|(n, _)| n.eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.trim());
    let range = match (ranges.next(), ranges.next()) {
        (Some(r), None) if !head_only => Some(r),
        _ => None,
    };

    // Players and crawlers may append a query string; it carries no meaning here.
    let path = target.split('?').next().unwrap_or_default();
    let Some((route, token)) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
        return not_found(stream, head_only);
    };
    let token = if route == "v" { token.strip_suffix(".mp4").unwrap_or(token) } else { token };
    // Noted before the look-up, so a revoke in between is never missed.
    if let Some((_, of)) = shared.conns().get_mut(&id) {
        *of = Some(token.to_owned());
    }
    let (item, base) = {
        let state = shared.state();
        (state.items.get(token).cloned(), state.base.clone())
    };
    let Some(item) = item.filter(|i| i.source.is_file()) else { return not_found(stream, head_only) };

    match route {
        "c" => {
            if !item.video.is_file() {
                return not_found(stream, head_only);
            }
            let base = base.unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
            let headers = [
                ("Content-Type", "text/html; charset=utf-8"),
                ("Cache-Control", "no-store"),
                ("Content-Security-Policy", CSP),
                ("Accept-Ranges", "none"),
            ];
            respond(stream, "200 OK", &headers, page(&item, token, &base).as_bytes(), head_only)
        }
        "v" => send_file(stream, &item.video, "video/mp4", range, head_only),
        "t" => match &item.thumb {
            Some(thumb) => send_file(stream, thumb, thumb_type(thumb), range, head_only),
            None => not_found(stream, head_only),
        },
        _ => not_found(stream, head_only),
    }
}

fn thumb_type(path: &std::path::Path) -> &'static str {
    match path.extension() {
        Some(e) if e.eq_ignore_ascii_case("png") => "image/png",
        _ => "image/jpeg",
    }
}

#[derive(Debug, PartialEq)]
enum Span {
    Full,
    /// Inclusive first and last byte.
    Part(u64, u64),
    Unsatisfiable,
}

fn parse_range(value: &str, len: u64) -> Span {
    // Digits only: `u64::from_str` would also accept a leading plus sign. Overflow saturates.
    fn num(s: &str) -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().unwrap_or(u64::MAX))
    }
    let Some((a, b)) = value.strip_prefix("bytes=").and_then(|v| v.trim().split_once('-')) else {
        return Span::Full;
    };
    if a.is_empty() {
        return match num(b) {
            None => Span::Full,
            Some(n) if n == 0 || len == 0 => Span::Unsatisfiable,
            Some(n) => Span::Part(len.saturating_sub(n), len - 1),
        };
    }
    let Some(start) = num(a) else { return Span::Full };
    let end = match num(b) {
        Some(end) if end >= start => end,
        None if b.is_empty() => u64::MAX,
        _ => return Span::Full,
    };
    if start >= len { Span::Unsatisfiable } else { Span::Part(start, end.min(len - 1)) }
}

fn send_file(stream: &mut TcpStream, path: &std::path::Path, mime: &str, range: Option<&str>, head_only: bool) -> io::Result<()> {
    // Checked before opening, since opening a FIFO would block.
    if !path.is_file() {
        return not_found(stream, head_only);
    }
    let Ok((mut file, len)) = File::open(path).and_then(|f| f.metadata().map(|m| (f, m.len()))) else {
        return not_found(stream, head_only);
    };
    let mut headers = vec![("Content-Type", mime), ("Accept-Ranges", "bytes"), ("Cache-Control", "private, max-age=3600")];
    let content_range;
    let (status, start, count) = match range.map_or(Span::Full, |r| parse_range(r, len)) {
        Span::Full => ("200 OK", 0, len),
        Span::Part(a, b) => {
            content_range = format!("bytes {a}-{b}/{len}");
            headers.push(("Content-Range", &content_range));
            ("206 Partial Content", a, b - a + 1)
        }
        Span::Unsatisfiable => {
            content_range = format!("bytes */{len}");
            headers.push(("Content-Range", &content_range));
            return respond(stream, "416 Range Not Satisfiable", &headers, b"", head_only);
        }
    };
    file.seek(SeekFrom::Start(start))?;
    write_head(stream, status, &headers, count)?;
    if head_only {
        return Ok(());
    }
    let mut left = file.take(count);
    let mut buf = vec![0; CHUNK];
    loop {
        match left.read(&mut buf)? {
            0 => break,
            n => stream.write_all(&buf[..n])?,
        }
    }
    // A file that shrank mid-transfer leaves the body short; closing tells the client.
    Ok(())
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn page(item: &Item, token: &str, base: &str) -> String {
    let title = escape(&item.title);
    let secs = if item.duration.is_finite() { item.duration.max(0.0).round() as u64 } else { 0 };
    let length = format!("{}:{:02}", secs / 60, secs % 60);
    let url = escape(&format!("{base}/c/{token}"));
    let video = escape(&format!("{base}/v/{token}.mp4"));
    let image = item.thumb.as_ref().map(|_| escape(&format!("{base}/t/{token}")));
    let (w, h) = (item.width.to_string(), item.height.to_string());

    let mut meta = String::new();
    let mut tag = |attr: &str, name: &str, content: &str| meta.push_str(&format!("<meta {attr}=\"{name}\" content=\"{content}\">\n"));
    tag("name", "theme-color", "#111111");
    tag("name", "robots", "noindex");
    tag("property", "og:site_name", "Cinder");
    tag("property", "og:type", "video.other");
    tag("property", "og:url", &url);
    tag("property", "og:title", &title);
    tag("property", "og:description", &length);
    if let Some(image) = &image {
        tag("property", "og:image", image);
    }
    tag("property", "og:video", &video);
    tag("property", "og:video:url", &video);
    if base.starts_with("https://") {
        tag("property", "og:video:secure_url", &video);
    }
    tag("property", "og:video:type", "video/mp4");
    tag("property", "og:video:width", &w);
    tag("property", "og:video:height", &h);
    tag("name", "twitter:card", "player");
    tag("name", "twitter:title", &title);
    if let Some(image) = &image {
        tag("name", "twitter:image", image);
    }
    tag("name", "twitter:player", &url);
    tag("name", "twitter:player:width", &w);
    tag("name", "twitter:player:height", &h);
    tag("name", "twitter:player:stream", &video);
    tag("name", "twitter:player:stream:content_type", "video/mp4");

    // The page's own elements use relative URLs so that `'self'` in the CSP matches however the page was reached.
    let poster = image.map(|_| format!(" poster=\"/t/{token}\"")).unwrap_or_default();
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
         <title>{title}</title>\n{meta}\
         <style>body{{margin:0;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:center;background:#111;color:#eee;font:16px system-ui,sans-serif}}\
         video{{max-width:100%;max-height:85vh}}h1{{font-size:1.1rem;font-weight:500;margin:12px;overflow-wrap:anywhere}}</style>\n</head>\n<body>\n\
         <video controls autoplay muted loop playsinline preload=\"metadata\"{poster} src=\"/v/{token}.mp4\"></video>\n<h1>{title}</h1>\n</body>\n</html>\n"
    )
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(base64url(&bytes))
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// Scratch directory removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Dir {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!("link-server-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
            std::fs::create_dir_all(&path).unwrap();
            Dir(path)
        }

        fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn item(video: PathBuf, thumb: Option<PathBuf>) -> Item {
        Item {
            source: video.clone(),
            video,
            thumb,
            title: "Clip".into(),
            width: 1920,
            height: 1080,
            duration: 65.4,
        }
    }

    fn setup(data: &[u8]) -> (Dir, Server, String) {
        let dir = Dir::new();
        let video = dir.file("secret-name.mp4", data);
        let server = Server::start().unwrap();
        let token = server.share(item(video, None)).unwrap();
        (dir, server, token)
    }

    fn connect(server: &Server) -> TcpStream {
        let s = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    }

    struct Reply {
        status: u16,
        head: String,
        body: Vec<u8>,
    }

    impl Reply {
        fn header(&self, name: &str) -> Option<&str> {
            self.head
                .lines()
                .filter_map(|l| l.split_once(": "))
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        }
    }

    fn read_reply(s: &mut TcpStream) -> Reply {
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let end = all.windows(4).position(|w| w == b"\r\n\r\n").expect("no response head");
        let head = String::from_utf8(all[..end].to_vec()).unwrap();
        Reply {
            status: head[9..12].parse().unwrap(),
            head,
            body: all[end + 4..].to_vec(),
        }
    }

    fn send(server: &Server, raw: &[u8]) -> Reply {
        let mut s = connect(server);
        s.write_all(raw).unwrap();
        read_reply(&mut s)
    }

    fn req(server: &Server, method: &str, path: &str, extra: &str) -> Reply {
        send(server, format!("{method} {path} HTTP/1.1\r\nHost: evil.example\r\n{extra}\r\n").as_bytes())
    }

    fn get(server: &Server, path: &str) -> Reply {
        req(server, "GET", path, "")
    }

    #[test]
    fn page_tags_and_escaping() {
        let dir = Dir::new();
        let server = Server::start().unwrap();
        let mut it = item(dir.file("secret-name.mp4", b"x"), Some(dir.file("secret-thumb.PNG", b"png")));
        it.title = "<script>\"a\" & 'b'</script>".into();
        let t = server.share(it.clone()).unwrap();

        let r = get(&server, &format!("/c/{t}"));
        assert_eq!(r.status, 200);
        assert_eq!(r.header("Cache-Control"), Some("no-store"));
        assert_eq!(r.header("Content-Security-Policy"), Some(CSP));
        assert_eq!(r.header("X-Content-Type-Options"), Some("nosniff"));
        assert_eq!(r.header("Referrer-Policy"), Some("no-referrer"));
        assert_eq!(r.header("Connection"), Some("close"));
        assert_eq!(r.header("Content-Length").unwrap().parse::<usize>().unwrap(), r.body.len());
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.contains("<title>&lt;script&gt;&quot;a&quot; &amp; &#39;b&#39;&lt;/script&gt;</title>"));
        assert!(!body.contains("<script") && !body.contains("secret") && !body.contains("evil.example"));
        let local = format!("http://127.0.0.1:{}", server.port());
        for wanted in [
            format!("<meta property=\"og:url\" content=\"{local}/c/{t}\">"),
            format!("<meta property=\"og:video\" content=\"{local}/v/{t}.mp4\">"),
            format!("<meta property=\"og:image\" content=\"{local}/t/{t}\">"),
            format!("<meta name=\"twitter:player:stream\" content=\"{local}/v/{t}.mp4\">"),
            format!("<meta name=\"twitter:player\" content=\"{local}/c/{t}\">"),
            format!("poster=\"/t/{t}\" src=\"/v/{t}.mp4\""),
            "<meta property=\"og:description\" content=\"1:05\">".into(),
            "<meta property=\"og:video:width\" content=\"1920\">".into(),
            "<meta name=\"twitter:card\" content=\"player\">".into(),
            "<video controls autoplay muted loop playsinline preload=\"metadata\"".into(),
        ] {
            assert!(body.contains(&wanted), "missing {wanted}");
        }
        assert!(!body.contains("secure_url"));

        server.set_base(Some("https://a-b-c.trycloudflare.com/".into()));
        it.thumb = None;
        assert_eq!(server.share(it).unwrap(), t);
        let body = String::from_utf8(get(&server, &format!("/c/{t}")).body).unwrap();
        assert!(body.contains(&format!("<meta property=\"og:video:secure_url\" content=\"https://a-b-c.trycloudflare.com/v/{t}.mp4\">")));
        assert!(!body.contains("og:image") && !body.contains("twitter:image") && !body.contains("poster") && !body.contains("127.0.0.1"));
        assert_eq!(get(&server, &format!("/t/{t}")).status, 404);
    }

    #[test]
    fn thumbnail_types() {
        let dir = Dir::new();
        let server = Server::start().unwrap();
        for (name, mime) in [("a.png", "image/png"), ("b.jpg", "image/jpeg")] {
            let t = server.share(item(dir.file(&format!("{name}.mp4"), b"v"), Some(dir.file(name, b"img")))).unwrap();
            let r = get(&server, &format!("/t/{t}"));
            assert_eq!((r.status, r.header("Content-Type"), r.body.as_slice()), (200, Some(mime), &b"img"[..]));
        }
    }

    #[test]
    fn range_parsing() {
        use Span::*;
        for (value, expected) in [
            ("bytes=0-0", Part(0, 0)),
            ("bytes=2-5", Part(2, 5)),
            ("bytes=2-", Part(2, 9)),
            ("bytes=-3", Part(7, 9)),
            ("bytes=-99", Part(0, 9)),
            ("bytes=5-999", Part(5, 9)),
            ("bytes=5-99999999999999999999999", Part(5, 9)),
            ("bytes=10-", Unsatisfiable),
            ("bytes=99999999999999999999999-", Unsatisfiable),
            ("bytes=-0", Unsatisfiable),
            ("bytes=5-2", Full),
            ("bytes=0-1,3-4", Full),
            ("bytes=+1-3", Full),
            ("bytes=-", Full),
            ("bytes=a-", Full),
            ("items=0-1", Full),
            ("", Full),
        ] {
            assert_eq!(parse_range(value, 10), expected, "{value}");
        }
        assert_eq!(parse_range("bytes=0-", 0), Unsatisfiable);
        assert_eq!(parse_range("bytes=-5", 0), Unsatisfiable);
    }

    #[test]
    fn video_ranges_and_head() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let (_dir, server, t) = setup(&data);
        let path = format!("/v/{t}.mp4");

        for p in [path.clone(), format!("/v/{t}")] {
            let r = get(&server, &p);
            assert_eq!((r.status, r.header("Content-Type")), (200, Some("video/mp4")));
            assert_eq!(r.header("Accept-Ranges"), Some("bytes"));
            assert_eq!(r.header("Cache-Control"), Some("private, max-age=3600"));
            assert_eq!(r.body, data);
        }
        for (range, a, b) in [
            ("bytes=10-19", 10, 19),
            ("bytes=199990-", 199_990, 199_999),
            ("bytes=-7", 199_993, 199_999),
            ("bytes=100000-999999", 100_000, 199_999),
        ] {
            let r = req(&server, "GET", &path, &format!("Range: {range}\r\n"));
            assert_eq!(r.status, 206, "{range}");
            assert_eq!(r.header("Content-Range"), Some(format!("bytes {a}-{b}/200000").as_str()));
            assert_eq!(r.header("Content-Length"), Some((b - a + 1).to_string().as_str()));
            assert_eq!(r.body, data[a..=b]);
        }
        let r = req(&server, "GET", &path, "Range: bytes=200000-\r\n");
        assert_eq!((r.status, r.header("Content-Range")), (416, Some("bytes */200000")));
        assert!(r.body.is_empty());
        for extra in ["Range: bytes=0-1,4-5\r\n", "Range: nonsense\r\n", "Range: bytes=0-1\r\nRange: bytes=4-5\r\n"] {
            assert_eq!(req(&server, "GET", &path, extra).status, 200, "{extra}");
        }

        let r = req(&server, "HEAD", &path, "Range: bytes=0-9\r\n");
        assert_eq!((r.status, r.header("Content-Length")), (200, Some("200000")));
        assert!(r.body.is_empty());
        let r = req(&server, "HEAD", &format!("/c/{t}"), "");
        assert_eq!(r.status, 200);
        assert!(r.body.is_empty() && r.header("Content-Length") != Some("0"));
    }

    #[test]
    fn empty_file() {
        let (_dir, server, t) = setup(b"");
        let r = get(&server, &format!("/v/{t}"));
        assert_eq!((r.status, r.header("Content-Length")), (200, Some("0")));
        let r = req(&server, "GET", &format!("/v/{t}"), "Range: bytes=0-\r\n");
        assert_eq!((r.status, r.header("Content-Range")), (416, Some("bytes */0")));
    }

    #[test]
    fn not_found_is_uniform() {
        let (dir, server, t) = setup(b"v");
        let gone = server.share(item(dir.0.join("missing.mp4"), None)).unwrap();
        let folder = server.share(item(dir.0.clone(), None)).unwrap();
        let revoked = server.share(item(dir.file("r.mp4", b"r"), None)).unwrap();
        server.revoke(&revoked);

        let reference = get(&server, "/");
        assert_eq!(reference.status, 404);
        let video = dir.0.join("secret-name.mp4");
        let mut paths = vec![
            "/v/nope".into(),
            "/c/".into(),
            "/v/../etc/passwd".into(),
            "/v/%2e%2e%2fetc%2fpasswd".into(),
            "/../../etc/passwd".into(),
            format!("/v{}", video.display()),
            format!("/v/{t}/"),
            format!("/v/{t}/../{t}"),
            format!("/c/{t}.mp4"),
            format!("/t/{t}"),
            format!("/x/{t}"),
            format!("http://127.0.0.1/v/{t}"),
        ];
        for token in [gone, folder, revoked] {
            paths.extend(["c", "v", "t"].map(|r| format!("/{r}/{token}")));
        }
        for path in paths {
            let r = get(&server, &path);
            assert_eq!((r.head, r.body), (reference.head.clone(), reference.body.clone()), "{path}");
        }
    }

    #[test]
    fn methods_and_malformed_requests() {
        let (_dir, server, t) = setup(b"v");
        for method in ["POST", "PUT", "DELETE", "OPTIONS", "get"] {
            let r = req(&server, method, &format!("/v/{t}"), "");
            assert_eq!((r.status, r.header("Allow")), (405, Some("GET, HEAD")), "{method}");
        }
        for raw in [
            &b"\r\n\r\n"[..],
            b"GET\r\n\r\n",
            b"GET / HTTP/1.1 extra\r\n\r\n",
            b"GET / FTP\r\n\r\n",
            b"\xff\xfe\x00 \xff HTTP/1.1\r\n\r\n",
        ] {
            assert!(matches!(send(&server, raw).status, 400 | 405), "{raw:?}");
        }
    }

    #[test]
    fn oversized_head() {
        let (_dir, server, t) = setup(b"v");
        let long = "a".repeat(MAX_HEAD);
        assert_eq!(req(&server, "GET", &format!("/v/{t}"), &format!("X: {long}\r\n")).status, 431);
        assert_eq!(send(&server, long.as_bytes()).status, 431);
        assert_eq!(get(&server, &format!("/v/{t}")).status, 200);
    }

    #[test]
    fn slow_head_hits_overall_deadline() {
        let server = Server::with_limits(Limits {
            head_deadline: Duration::from_millis(400),
            ..LIMITS
        })
        .unwrap();
        let mut s = connect(&server);
        let start = Instant::now();
        // Each byte arrives well within the deadline, so only an overall limit ends this.
        while s.write_all(b"G").is_ok() && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn connection_cap() {
        let server = Server::with_limits(Limits { max_conns: 2, ..LIMITS }).unwrap();
        let idle = [connect(&server), connect(&server)];
        assert_eq!(read_reply(&mut connect(&server)).status, 503);
        drop(idle);
        let start = Instant::now();
        while !server.shared.conns().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(2), "slots not freed");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(get(&server, "/").status, 404);
    }

    #[test]
    fn binds_loopback_only() {
        let server = Server::start().unwrap();
        // /proc/net/tcp lists local addresses as little-endian hex; state 0A is listening.
        let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
        let suffix = format!(":{:04X}", server.port());
        let listeners: Vec<&str> = table
            .lines()
            .skip(1)
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            .filter(|f| f[3] == "0A" && f[1].ends_with(&suffix))
            .map(|f| f[1])
            .collect();
        assert_eq!(listeners, [format!("0100007F{suffix}")]);
    }

    #[test]
    fn drop_is_prompt_with_transfer_in_progress() {
        let (dir, server, _) = setup(b"v");
        let big = dir.0.join("big.mp4");
        File::create(&big).unwrap().set_len(256 << 20).unwrap();
        let t = server.share(item(big, None)).unwrap();
        // One client stops reading mid-transfer, another never finishes its request.
        let mut slow = connect(&server);
        slow.write_all(format!("GET /v/{t} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
        slow.read_exact(&mut [0; 1024]).unwrap();
        let mut idle = connect(&server);
        idle.write_all(b"GET ").unwrap();
        thread::sleep(Duration::from_millis(100));

        let port = server.port();
        let start = Instant::now();
        drop(server);
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        // A program another test is just starting can hold the port a moment.
        let closed = (0..100).any(|_| TcpStream::connect(("127.0.0.1", port)).is_err() || {
            thread::sleep(Duration::from_millis(10));
            false
        });
        assert!(closed);
        let mut rest = Vec::new();
        let _ = slow.read_to_end(&mut rest);
        assert!(rest.len() < 256 << 20);
    }

    #[test]
    fn revoking_cuts_off_only_its_own_transfers() {
        let (dir, server, _) = setup(b"v");
        let start = |name: &str| {
            let big = dir.0.join(name);
            File::create(&big).unwrap().set_len(64 << 20).unwrap();
            let token = server.share(item(big, None)).unwrap();
            let mut client = connect(&server);
            client.write_all(format!("GET /v/{token} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
            client.read_exact(&mut [0; 1024]).unwrap();
            (token, client)
        };
        let (stopped, mut a) = start("a.mp4");
        let (_, mut b) = start("b.mp4");
        server.revoke(&stopped);
        let (mut got_a, mut got_b) = (Vec::new(), Vec::new());
        let _ = a.read_to_end(&mut got_a);
        assert!(got_a.len() < 60 << 20, "{}", got_a.len());
        b.read_to_end(&mut got_b).unwrap();
        assert!(got_b.len() > 63 << 20, "{}", got_b.len());
    }

    #[test]
    fn tokens_are_unique_and_reused() {
        let server = Server::start().unwrap();
        let tokens: std::collections::HashSet<String> = (0..100).map(|i| server.share(item(format!("/nowhere/{i}").into(), None)).unwrap()).collect();
        assert_eq!(tokens.len(), 100);
        assert!(
            tokens
                .iter()
                .all(|t| t.len() == 22 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        );
        let again = server.share(item("/nowhere/7".into(), None)).unwrap();
        assert!(tokens.contains(&again));
        server.revoke(&again);
        assert_ne!(server.share(item("/nowhere/7".into(), None)).unwrap(), again);
    }

    #[test]
    fn base64url_known_values() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }
}
