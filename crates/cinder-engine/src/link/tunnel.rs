//! `cloudflared`'s quick tunnel: a random https://….trycloudflare.com
//! address, free and without an account, that leads to a port on this PC.

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long opening may take before giving up.
const OPEN_WITHIN: Duration = Duration::from_secs(45);
/// How long to wait for the new address to exist for everyone.
const PUBLISHED_WITHIN: Duration = Duration::from_secs(30);

pub struct Tunnel {
    pub url: String,
    pub id: u64,
    child: Arc<Mutex<Child>>,
    ended: Arc<AtomicBool>,
}

/// What `cloudflared` said that matters.
enum Said {
    Url(String),
    Connected,
    Ended(String),
}

impl Tunnel {
    /// Open a tunnel to `port`. `on_end` runs if it later closes by itself.
    pub fn open(program: &Path, port: u16, cancel: &AtomicBool, on_end: fn(u64)) -> Result<Tunnel, String> {
        let t = Self::open_unchecked(program, port, cancel, on_end)?;
        wait_until_published(t.url.trim_start_matches("https://"), cancel);
        if t.ended() {
            return Err("cloudflared stopped right after starting. Try again.".into());
        }
        Ok(t)
    }

    /// [`Self::open`] without waiting for the address to be published.
    pub fn open_unchecked(program: &Path, port: u16, cancel: &AtomicBool, on_end: fn(u64)) -> Result<Tunnel, String> {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        let mut cmd = Command::new(program);
        // HTTP/2 rather than QUIC: some networks block UDP. The user's own
        // tunnel settings would send visitors elsewhere, so an empty config
        // file, and none of its environment variables.
        cmd.args(["tunnel", "--no-autoupdate", "--config", "/dev/null", "--protocol", "http2", "--url", &format!("http://127.0.0.1:{port}")]);
        for (name, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("TUNNEL_")) {
            cmd.env_remove(name);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let (tx, rx) = channel();
        let (started_tx, started_rx) = channel();
        let ended = Arc::new(AtomicBool::new(false));
        let ended2 = ended.clone();
        // This thread starts it and stays until it ends: the kernel ends
        // `cloudflared` when the thread that started it is gone, so even a
        // crash of Cinder leaves no tunnel open.
        std::thread::Builder::new()
            .name("cinder-tunnel".into())
            .spawn(move || {
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => return drop(started_tx.send(Err(format!("cloudflared couldn't start: {e}")))),
                };
                let log = child.stderr.take().expect("piped");
                let child = Arc::new(Mutex::new(child));
                let _ = started_tx.send(Ok(child.clone()));
                let mut last_error = String::new();
                for line in BufReader::new(log).split(b'\n') {
                    let Ok(line) = line else { break };
                    let line = String::from_utf8_lossy(&line);
                    tracing::debug!("cloudflared: {line}");
                    if let Some(url) = find_url(&line) {
                        let _ = tx.send(Said::Url(url));
                    } else if line.contains("Registered tunnel connection") {
                        let _ = tx.send(Said::Connected);
                    } else if line.contains(" ERR ") || line.contains("failed to") || line.contains("status_code") {
                        last_error = line.into_owned();
                    }
                }
                // Its output closed, so it is ending.
                let _ = child.lock().unwrap_or_else(|e| e.into_inner()).wait();
                ended2.store(true, Ordering::SeqCst);
                let _ = tx.send(Said::Ended(explain(&last_error)));
                on_end(id);
            })
            .map_err(|e| e.to_string())?;
        let child = started_rx.recv().map_err(|_| "cloudflared couldn't start.")??;
        let mut t = Tunnel { url: String::new(), id, child, ended };

        // From here on an early return drops `t`, which ends the process.
        let deadline = Instant::now() + OPEN_WITHIN;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Said::Url(url)) if t.url.is_empty() => t.url = url,
                Ok(Said::Connected) if !t.url.is_empty() => return Ok(t),
                Ok(Said::Ended(why)) => return Err(why),
                Err(RecvTimeoutError::Disconnected) => return Err(explain("")),
                _ => {}
            }
            if Instant::now() > deadline {
                return Err("Cloudflare took too long to answer. Check your internet connection and try again.".into());
            }
        }
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn pid(&self) -> u32 {
        self.child.lock().unwrap().id()
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Not a polite SIGTERM: it would keep serving for up to 30 seconds.
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The quick tunnel's address in a line of output. The log also names
/// Cloudflare's own hosts, which are not it.
fn find_url(line: &str) -> Option<String> {
    let rest = &line[line.find("https://")? + 8..];
    let host = &rest[..rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.')).unwrap_or(rest.len())];
    let name = host.strip_suffix(".trycloudflare.com")?;
    let theirs = ["api", "www", "dash", "developers", "blog"];
    (!name.is_empty() && !name.contains('.') && !theirs.contains(&name)).then(|| format!("https://{host}"))
}

/// `cloudflared`'s last complaint in words that say what to do.
fn explain(error: &str) -> String {
    let e = error.to_ascii_lowercase();
    if e.contains("429") || e.contains("too many requests") {
        "Cloudflare is limiting new links from your network right now. Try again in a few minutes.".into()
    } else if e.contains("dial tcp") || e.contains("no such host") || e.contains("network is unreachable") || e.contains("timeout") {
        "Cloudflare can't be reached. Check your internet connection and try again.".into()
    } else if error.is_empty() {
        "cloudflared stopped before the link was ready. Try again.".into()
    } else {
        // "2026-01-01T00:00:00Z ERR message": the message.
        format!("cloudflared stopped: {}", error.split_once(" ERR ").map_or(error, |(_, m)| m).trim())
    }
}

/// Wait until the new name can be looked up. Asked of Cloudflare's resolver
/// directly: a lookup through the system that comes too early is remembered
/// as "no such site" by the router, for this PC and everyone behind it.
/// Gives up quietly, as the link starts working by itself soon after.
fn wait_until_published(host: &str, cancel: &AtomicBool) {
    let deadline = Instant::now() + PUBLISHED_WITHIN;
    let mut silent = 0;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        match resolves(host) {
            Ok(true) => return,
            Ok(false) => silent = 0,
            // Networks that block other resolvers never answer.
            Err(_) => silent += 1,
        }
        if silent >= 3 {
            tracing::info!("can't ask 1.1.1.1 whether {host} is published yet; carrying on");
            return;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

fn resolves(host: &str) -> std::io::Result<bool> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((Ipv4Addr::new(1, 1, 1, 1), 53))?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.send(&dns_query(host))?;
    let mut buf = [0u8; 512];
    let n = socket.recv(&mut buf)?;
    Ok(dns_found(&buf[..n]))
}

const DNS_ID: [u8; 2] = [0xc1, 0x4d];

/// One question: the IPv4 address of `host`.
fn dns_query(host: &str) -> Vec<u8> {
    let mut q = vec![DNS_ID[0], DNS_ID[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in host.split('.') {
        q.push(label.len().min(63) as u8);
        q.extend(label.bytes().take(63));
    }
    q.extend([0, 0, 1, 0, 1]);
    q
}

/// Whether the answer has any records: no error code, and a count above 0.
fn dns_found(a: &[u8]) -> bool {
    a.len() >= 12 && a[..2] == DNS_ID && a[3] & 0x0f == 0 && (a[6], a[7]) != (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_tunnel_address_only() {
        assert_eq!(find_url("INF |  https://calm-blue-otter-ridge.trycloudflare.com   |").as_deref(), Some("https://calm-blue-otter-ridge.trycloudflare.com"));
        for other in [
            "ERR Post \"https://api.trycloudflare.com/tunnel\": dial tcp: lookup failed",
            "INF see https://developers.cloudflare.com/cloudflare-one/",
            "INF Requesting new quick Tunnel on trycloudflare.com...",
            "https://a.trycloudflare.com.evil.example/",
            "https://.trycloudflare.com",
        ] {
            assert_eq!(find_url(other), None, "{other}");
        }
    }

    #[test]
    fn failures_say_what_to_do() {
        assert!(explain("2026 ERR Error unmarshaling QuickTunnel response: status_code=\"429 Too Many Requests\"").contains("few minutes"));
        assert!(explain("failed to request quick Tunnel: Post: dial tcp: lookup api.trycloudflare.com: no such host").contains("internet connection"));
        assert_eq!(explain("2026-01-01T00:00:00Z ERR odd thing"), "cloudflared stopped: odd thing");
    }

    #[test]
    fn dns_messages() {
        let q = dns_query("ab.com");
        assert_eq!(&q[12..], b"\x02ab\x03com\0\0\x01\0\x01");
        let mut a = q.clone();
        a[2] = 0x81;
        assert!(!dns_found(&a), "no records");
        a[7] = 1;
        assert!(dns_found(&a));
        a[3] = 3;
        assert!(!dns_found(&a), "no such name");
        assert!(!dns_found(&[]));
    }

    #[test]
    fn a_program_that_fails_is_an_error_not_a_hang() {
        let t = Instant::now();
        assert!(Tunnel::open_unchecked(Path::new("/bin/false"), 1, &AtomicBool::new(false), |_| ()).is_err());
        assert!(Tunnel::open_unchecked(Path::new("/no/such/program"), 1, &AtomicBool::new(false), |_| ()).is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
