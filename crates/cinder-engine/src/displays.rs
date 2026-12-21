//! Names for screens, as the system knows them: the monitor's own model
//! name from its EDID and the connector it is plugged into, kept short
//! ("OMEN 27q · DP-2").

use std::path::Path;

/// A connected monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    /// Connector, shortened ("DP-2", "HDMI-1").
    pub connector: String,
    /// Model name from the EDID, with the maker spelled out when the name
    /// starts with its code ("PHL 246E9Q" → "Philips 246E9Q").
    pub model: Option<String>,
    /// Native resolution.
    pub size: Option<(u32, u32)>,
}

impl Display {
    /// "OMEN 27q · DP-2", or "DP-2 · 2560×1440" without a model name.
    pub fn label(&self) -> String {
        match (&self.model, self.size) {
            (Some(m), _) => format!("{} · {}", shorten(m, 22), self.connector),
            (None, Some((w, h))) => format!("{} · {w}×{h}", self.connector),
            (None, None) => self.connector.clone(),
        }
    }
}

/// Every connected monitor, from `/sys/class/drm`.
pub fn connected() -> Vec<Display> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return out };
    let mut paths: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some((_, conn)) = name.split_once('-') else { continue };
        if !name.starts_with("card") || conn.starts_with("Writeback") {
            continue;
        }
        if std::fs::read_to_string(p.join("status")).map(|s| s.trim() != "connected").unwrap_or(true) {
            continue;
        }
        out.push(read(&p, conn));
    }
    out
}

fn read(dir: &Path, conn: &str) -> Display {
    let edid = std::fs::read(dir.join("edid")).unwrap_or_default();
    let size = std::fs::read_to_string(dir.join("modes"))
        .ok()
        .and_then(|m| m.lines().next().and_then(|l| l.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()?))));
    Display { connector: short_connector(conn), model: edid_model(&edid), size }
}

/// "HDMI-A-1" → "HDMI-1", "eDP-1" → "Built-in"; others as they are.
pub fn short_connector(c: &str) -> String {
    if c.starts_with("eDP") || c.starts_with("LVDS") || c.starts_with("DSI") {
        return "Built-in".into();
    }
    c.replace("HDMI-A-", "HDMI-").replace("HDMI-B-", "HDMI-")
}

/// The monitor name from an EDID's descriptors, with the maker added when
/// the name is only its three-letter code plus a model number.
pub fn edid_model(edid: &[u8]) -> Option<String> {
    if edid.len() < 128 {
        return None;
    }
    let maker = {
        let m = ((edid[8] as u16) << 8) | edid[9] as u16;
        [10u16, 5, 0].iter().map(|s| (((m >> s) & 31) as u8 + 64) as char).collect::<String>()
    };
    let name = [54usize, 72, 90, 108].iter().find_map(|&i| {
        let d = &edid[i..i + 18];
        (d[0] == 0 && d[1] == 0 && d[3] == 0xFC).then(|| String::from_utf8_lossy(&d[5..]).split('\n').next().unwrap_or("").trim().to_string())
    })?;
    if name.is_empty() {
        return None;
    }
    let full = maker_name(&maker);
    // "PHL 246E9Q": the code stands for the maker.
    if let Some(rest) = name.strip_prefix(&maker)
        && let Some(full) = full
    {
        return Some(format!("{full}{rest}"));
    }
    Some(name)
}

fn maker_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "PHL" => "Philips",
        "GSM" => "LG",
        "SAM" | "SEC" => "Samsung",
        "DEL" => "Dell",
        "ACR" => "Acer",
        "AUS" => "ASUS",
        "BNQ" => "BenQ",
        "AOC" => "AOC",
        "HWP" | "HPN" => "HP",
        "LEN" => "Lenovo",
        "MSI" => "MSI",
        "GBT" => "Gigabyte",
        "VSC" => "ViewSonic",
        "IVM" => "iiyama",
        "SNY" => "Sony",
        "GGL" => "Google",
        "APP" => "Apple",
        _ => return None,
    })
}

/// Cut a name at a word boundary to fit `max` characters.
pub fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    for w in s.split_whitespace() {
        if out.chars().count() + w.chars().count() + 1 > max.saturating_sub(1) {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out = s.chars().take(max - 1).collect();
    }
    out.push('…');
    out
}

/// The label of the shared screen, given the stream's size (logical
/// pixels, so scaled screens are matched at common scales). With one
/// monitor it is that one; with several, the one whose native size fits.
pub fn shared_label(stream: Option<(i32, i32)>) -> Option<String> {
    pick(&connected(), stream).map(|d| d.label())
}

pub fn pick(all: &[Display], stream: Option<(i32, i32)>) -> Option<Display> {
    if all.len() == 1 {
        return all.first().cloned();
    }
    let (w, h) = stream?;
    let fits = |d: &&Display| {
        d.size.is_some_and(|(nw, nh)| [1.0, 1.25, 1.5, 1.75, 2.0, 3.0].iter().any(|s: &f64| ((w as f64 * s) - nw as f64).abs() < 2.0 && ((h as f64 * s) - nh as f64).abs() < 2.0))
    };
    let hits: Vec<&Display> = all.iter().filter(fits).collect();
    (hits.len() == 1).then(|| hits[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edid(maker: &str, name: &str) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        let b: Vec<u16> = maker.bytes().map(|c| (c - 64) as u16).collect();
        let m = (b[0] << 10) | (b[1] << 5) | b[2];
        e[8] = (m >> 8) as u8;
        e[9] = m as u8;
        e[72 + 3] = 0xFC;
        let mut n = name.as_bytes().to_vec();
        n.push(b'\n');
        e[72 + 5..72 + 5 + n.len()].copy_from_slice(&n);
        e
    }

    #[test]
    fn names_monitors_like_the_system_does_but_short() {
        assert_eq!(edid_model(&edid("PHL", "PHL 246E9Q")).as_deref(), Some("Philips 246E9Q"));
        assert_eq!(edid_model(&edid("HPN", "OMEN 27q")).as_deref(), Some("OMEN 27q"));
        assert_eq!(short_connector("HDMI-A-1"), "HDMI-1");
        assert_eq!(short_connector("eDP-1"), "Built-in");
        let d = Display { connector: "DP-2".into(), model: Some("Samsung Odyssey G5 Curved Gaming Monitor".into()), size: Some((2560, 1440)) };
        assert_eq!(d.label(), "Samsung Odyssey G5… · DP-2");
    }

    #[test]
    fn picks_the_shared_screen_by_size() {
        let a = Display { connector: "DP-2".into(), model: None, size: Some((2560, 1440)) };
        let b = Display { connector: "HDMI-1".into(), model: None, size: Some((1920, 1080)) };
        let all = [a.clone(), b.clone()];
        assert_eq!(pick(&all, Some((1920, 1080))), Some(b));
        assert_eq!(pick(&all, Some((1707, 960))), Some(a), "2560×1440 at 150%");
        assert_eq!(pick(&all, None), None);
        assert_eq!(pick(&all[..1], None).map(|d| d.connector), Some("DP-2".into()));
    }
}
