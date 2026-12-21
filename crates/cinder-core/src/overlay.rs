//! The keystroke overlay: which keys and mouse buttons were down during a
//! clip, and how to show them.
//!
//! While the overlay is on, Cinder notes key presses (Linux input codes) in
//! memory; when a clip or recording is saved, the ones inside it are written
//! next to it as `<file>.keys.json`, timed from the file's first frame. The
//! Editor draws them over the preview, and exports burn them in as an ASS
//! subtitle script, so nothing extra runs while you play.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One key or button going down or up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KeyEvent {
    /// Seconds from the file's first frame.
    pub t: f32,
    /// Linux input code (`KEY_*`, `BTN_*`).
    pub code: u16,
    pub down: bool,
}

/// The keys of one file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct KeyTrack {
    pub events: Vec<KeyEvent>,
}

/// Where a file's keys are kept.
pub fn sidecar(media: &Path) -> PathBuf {
    let mut name = media.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".keys.json");
    media.with_file_name(name)
}

impl KeyTrack {
    pub fn load(media: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(sidecar(media)).ok()?).ok()
    }

    pub fn save(&self, media: &Path) -> std::io::Result<()> {
        std::fs::write(sidecar(media), serde_json::to_string(self).unwrap_or_default())
    }

    /// The keys down at `t`, with left and right modifiers counted as one.
    pub fn down_at(&self, t: f32) -> Vec<u16> {
        let mut down: Vec<u16> = Vec::new();
        for e in self.events.iter().take_while(|e| e.t <= t) {
            let c = canonical(e.code);
            if e.down {
                if !down.contains(&c) {
                    down.push(c);
                }
            } else {
                down.retain(|x| *x != c);
            }
        }
        down
    }

    /// Key presses (not modifiers or mouse buttons alone) up to `t` within
    /// `window` seconds, newest first, each with the modifiers held then:
    /// (age in seconds, "Ctrl+C").
    pub fn recent(&self, t: f32, window: f32, max: usize) -> Vec<(f32, String)> {
        self.presses().into_iter().rev().filter(|(at, _)| *at <= t && t - *at <= window).take(max).map(|(at, s)| (t - at, s)).collect()
    }

    /// Every key press as a combo, oldest first.
    pub fn presses(&self) -> Vec<(f32, String)> {
        let mut held: Vec<u16> = Vec::new();
        let mut out = Vec::new();
        for e in &self.events {
            let c = canonical(e.code);
            if !e.down {
                held.retain(|x| *x != c);
                continue;
            }
            if is_modifier(c) {
                if !held.contains(&c) {
                    held.push(c);
                }
                continue;
            }
            if is_mouse(c) {
                continue;
            }
            let mut parts: Vec<String> = [KEY_LEFTCTRL, KEY_LEFTALT, KEY_LEFTSHIFT, KEY_LEFTMETA].iter().filter(|m| held.contains(m)).map(|m| label(*m)).collect();
            parts.push(label(c));
            out.push((e.t, parts.join("+")));
        }
        out
    }

    /// The events between `from` and `to` (seconds), re-timed from `from`,
    /// with keys already down at `from` pressed at 0.
    pub fn slice(&self, from: f32, to: f32) -> KeyTrack {
        let mut events: Vec<KeyEvent> = self.down_at(from).into_iter().map(|code| KeyEvent { t: 0.0, code, down: true }).collect();
        events.extend(self.events.iter().filter(|e| e.t > from && e.t <= to).map(|e| KeyEvent { t: e.t - from, ..*e }));
        KeyTrack { events }
    }
}

// ---- codes ------------------------------------------------------------------------------

pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_LEFTALT: u16 = 56;
pub const KEY_LEFTMETA: u16 = 125;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
pub const BTN_SIDE: u16 = 0x113;
pub const BTN_EXTRA: u16 = 0x114;

/// Right-hand modifiers count as the left ones.
pub fn canonical(code: u16) -> u16 {
    match code {
        97 => KEY_LEFTCTRL,
        54 => KEY_LEFTSHIFT,
        100 => KEY_LEFTALT,
        126 => KEY_LEFTMETA,
        c => c,
    }
}

pub fn is_modifier(code: u16) -> bool {
    matches!(canonical(code), KEY_LEFTCTRL | KEY_LEFTSHIFT | KEY_LEFTALT | KEY_LEFTMETA)
}

pub fn is_mouse(code: u16) -> bool {
    (BTN_LEFT..=0x117).contains(&code)
}

/// What a key is called on its cap.
pub fn label(code: u16) -> String {
    const ROWS: [(u16, &str); 4] = [(16, "QWERTYUIOP"), (30, "ASDFGHJKL"), (44, "ZXCVBNM"), (2, "1234567890")];
    for (start, keys) in ROWS {
        if code >= start && ((code - start) as usize) < keys.len() {
            return keys[(code - start) as usize..][..1].to_string();
        }
    }
    let s = match canonical(code) {
        1 => "Esc",
        14 => "⌫",
        15 => "Tab",
        28 => "Enter",
        KEY_LEFTCTRL => "Ctrl",
        KEY_LEFTSHIFT => "Shift",
        KEY_LEFTALT => "Alt",
        KEY_LEFTMETA => "Super",
        57 => "Space",
        58 => "Caps",
        103 => "↑",
        105 => "←",
        106 => "→",
        108 => "↓",
        41 => "`",
        12 => "-",
        13 => "=",
        BTN_LEFT => "LMB",
        BTN_RIGHT => "RMB",
        BTN_MIDDLE => "MMB",
        BTN_SIDE => "M4",
        BTN_EXTRA => "M5",
        c @ 59..=68 => return format!("F{}", c - 58),
        87 => "F11",
        88 => "F12",
        c => return format!("#{c}"),
    };
    s.to_string()
}

// ---- layout -----------------------------------------------------------------------------

/// What an overlay widget shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetKind {
    /// The left half of a keyboard, where games live.
    Keyboard,
    /// A mouse with its buttons.
    Mouse,
    /// The last few key presses as words ("Ctrl+C").
    History,
}

impl WidgetKind {
    pub const ALL: [WidgetKind; 3] = [WidgetKind::Keyboard, WidgetKind::Mouse, WidgetKind::History];

    pub fn label(self) -> &'static str {
        match self {
            WidgetKind::Keyboard => "Keyboard",
            WidgetKind::Mouse => "Mouse",
            WidgetKind::History => "Key history",
        }
    }

    /// Width over height.
    pub fn aspect(self) -> f32 {
        match self {
            WidgetKind::Keyboard => KB_W / KB_H,
            WidgetKind::Mouse => 0.62,
            WidgetKind::History => 5.0,
        }
    }

    /// The caps to draw, in the widget's own box (0..1 each way).
    pub fn caps(self) -> Vec<Cap> {
        match self {
            WidgetKind::Keyboard => keyboard(),
            WidgetKind::Mouse => mouse(),
            WidgetKind::History => Vec::new(),
        }
    }
}

/// One key or button, placed in its widget's box (fractions of it).
#[derive(Debug, Clone, PartialEq)]
pub struct Cap {
    pub code: u16,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

const KB_W: f32 = 7.25;
const KB_H: f32 = 5.4;

fn keyboard() -> Vec<Cap> {
    // (row, start x, [(code, width)]), in key units with a 0.1 gap.
    let rows: [(f32, &[(u16, f32)]); 5] = [
        (0.0, &[(1, 1.0), (2, 1.0), (3, 1.0), (4, 1.0), (5, 1.0), (6, 1.0)]),
        (0.0, &[(15, 1.5), (16, 1.0), (17, 1.0), (18, 1.0), (19, 1.0), (20, 1.0)]),
        (0.0, &[(58, 1.75), (30, 1.0), (31, 1.0), (32, 1.0), (33, 1.0), (34, 1.0)]),
        (0.0, &[(KEY_LEFTSHIFT, 2.25), (44, 1.0), (45, 1.0), (46, 1.0), (47, 1.0)]),
        (0.0, &[(KEY_LEFTCTRL, 1.25), (KEY_LEFTALT, 1.25), (57, 4.55)]),
    ];
    let mut out = Vec::new();
    for (r, (x0, keys)) in rows.iter().enumerate() {
        let mut x = *x0;
        for &(code, w) in keys.iter() {
            out.push(Cap { code, label: label(code), x: x / KB_W, y: r as f32 * 1.1 / KB_H, w: (w - 0.1) / KB_W, h: 1.0 / KB_H });
            x += w + 0.1;
        }
    }
    out
}

fn mouse() -> Vec<Cap> {
    let c = |code: u16, x: f32, y: f32, w: f32, h: f32| Cap { code, label: label(code), x, y, w, h };
    vec![
        c(BTN_LEFT, 0.0, 0.0, 0.47, 0.42),
        c(BTN_RIGHT, 0.53, 0.0, 0.47, 0.42),
        c(BTN_MIDDLE, 0.4, 0.08, 0.2, 0.22),
        c(BTN_EXTRA, 0.0, 0.48, 0.2, 0.14),
        c(BTN_SIDE, 0.0, 0.66, 0.2, 0.14),
    ]
}

/// One widget on the overlay: where it is and how big, as fractions of the
/// picture (so it fits any resolution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Widget {
    pub kind: WidgetKind,
    /// Top-left corner, 0..1 of the picture.
    pub x: f32,
    pub y: f32,
    /// Width, 0..1 of the picture's width (height follows the aspect).
    pub w: f32,
    pub opacity: f32,
}

impl Widget {
    /// The widget's box on a `fw`×`fh` picture: (x, y, w, h) in pixels.
    pub fn rect(&self, fw: f32, fh: f32) -> (f32, f32, f32, f32) {
        let w = self.w * fw;
        (self.x * fw, self.y * fh, w, w / self.kind.aspect())
    }

    /// Keep the whole widget on the picture.
    pub fn clamp(&mut self, aspect: f32) {
        self.w = self.w.clamp(0.04, 0.9);
        let h = self.w / self.kind.aspect() * aspect;
        self.x = self.x.clamp(0.0, (1.0 - self.w).max(0.0));
        self.y = self.y.clamp(0.0, (1.0 - h).max(0.0));
        self.opacity = self.opacity.clamp(0.2, 1.0);
    }
}

/// The overlay's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    /// Note keys while capturing, for the overlay.
    pub enabled: bool,
    /// At most one of each kind; a repeat in an older file is dropped.
    #[serde(deserialize_with = "one_of_each")]
    pub widgets: Vec<Widget>,
}

fn one_of_each<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Widget>, D::Error> {
    let mut all = <Vec<Widget>>::deserialize(d)?;
    let mut seen = Vec::new();
    all.retain(|w| {
        let first = !seen.contains(&w.kind);
        seen.push(w.kind);
        first
    });
    Ok(all)
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            enabled: false,
            widgets: vec![
                Widget { kind: WidgetKind::Keyboard, x: 0.02, y: 0.7, w: 0.17, opacity: 0.9 },
                Widget { kind: WidgetKind::Mouse, x: 0.2, y: 0.74, w: 0.045, opacity: 0.9 },
            ],
        }
    }
}

// ---- burning in -------------------------------------------------------------------------

/// One piece of the output where a file's keys show: the file's keys, the
/// source range used and where it lands in the output.
pub struct Placement<'a> {
    pub keys: &'a KeyTrack,
    pub src_in: f32,
    pub src_out: f32,
    pub at: f32,
    pub speed: f32,
}

/// An ASS subtitle script drawing the overlay on a `w`×`h` video, with the
/// given accent colour (0xRRGGBB).
pub fn to_ass(overlay: &Overlay, pieces: &[Placement<'_>], w: u32, h: u32, accent: u32) -> String {
    let mut s = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nWrapStyle: 2\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: K,Sans,20,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,0,0,5,0,0,0,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    let bgr = |rgb: u32| format!("&H{:02X}{:02X}{:02X}&", rgb & 0xFF, (rgb >> 8) & 0xFF, (rgb >> 16) & 0xFF);
    let alpha = |a: f32| format!("&H{:02X}&", ((1.0 - a.clamp(0.0, 1.0)) * 255.0) as u8);
    let (fw, fh) = (w as f32, h as f32);
    for p in pieces {
        let to_out = |t: f32| p.at + (t - p.src_in) / p.speed.max(0.01);
        let end = to_out(p.src_out);
        for wd in &overlay.widgets {
            let (bx, by, bw, bh) = wd.rect(fw, fh);
            let op = wd.opacity;
            match wd.kind {
                WidgetKind::History => {
                    let presses: Vec<(f32, String)> = p.keys.presses().into_iter().filter(|(t, _)| *t >= p.src_in && *t <= p.src_out).collect();
                    const SLOTS: usize = 5;
                    const LIFE: f32 = 2.5;
                    for (k, (t, combo)) in presses.iter().enumerate() {
                        let (start, gone) = (to_out(*t), to_out(*t + LIFE).min(end));
                        for j in 0..SLOTS {
                            let from = if j == 0 { start } else { presses.get(k + j).map(|(t2, _)| to_out(*t2)).unwrap_or(f32::MAX) };
                            let until = presses.get(k + j + 1).map(|(t2, _)| to_out(*t2)).unwrap_or(f32::MAX).min(gone);
                            if from >= until {
                                continue;
                            }
                            let slot_w = bw / SLOTS as f32;
                            let cx = bx + bw - slot_w * (j as f32 + 0.5);
                            let fs = (bh * 0.5).max(8.0);
                            let fade = op * (1.0 - j as f32 / SLOTS as f32 * 0.6);
                            s += &dialogue(1, from, until, &format!("{{\\an5\\pos({cx:.0},{:.0})\\fs{fs:.0}\\1c{}\\1a{}\\bord2\\3c&H000000&\\3a{}}}{}", by + bh / 2.0, bgr(0xFFFFFF), alpha(fade), alpha(fade * 0.6), escape(combo)));
                        }
                    }
                }
                kind => {
                    for cap in kind.caps() {
                        let (x, y, cw, ch) = (bx + cap.x * bw, by + cap.y * bh, cap.w * bw, cap.h * bh);
                        let shape = rounded(cw, ch, (ch.min(cw) * 0.22).max(1.0));
                        // When the key is down and up, within this piece.
                        let mut edges: Vec<(f32, bool)> = vec![(p.src_in, p.keys.down_at(p.src_in).contains(&cap.code))];
                        for e in p.keys.events.iter().filter(|e| canonical(e.code) == cap.code && e.t > p.src_in && e.t < p.src_out) {
                            edges.push((e.t, e.down));
                        }
                        for (i, (t, down)) in edges.iter().enumerate() {
                            let until = edges.get(i + 1).map(|e| e.0).unwrap_or(p.src_out);
                            let (a, b) = (to_out(*t), to_out(until));
                            if b - a < 0.005 {
                                continue;
                            }
                            let (col, a_bg) = if *down { (bgr(accent), alpha(op)) } else { (bgr(0x15151A), alpha(op * 0.6)) };
                            s += &dialogue(0, a, b, &format!("{{\\an7\\pos({x:.0},{y:.0})\\bord0\\shad0\\1c{col}\\1a{a_bg}\\p1}}{shape}{{\\p0}}"));
                        }
                        if kind == WidgetKind::Keyboard || cap.code == BTN_LEFT || cap.code == BTN_RIGHT {
                            let fs = (ch * if cap.label.chars().count() > 2 { 0.34 } else { 0.5 }).max(7.0);
                            s += &dialogue(1, p.at, end, &format!("{{\\an5\\pos({:.0},{:.0})\\fs{fs:.0}\\1a{}\\bord0}}{}", x + cw / 2.0, y + ch / 2.0, alpha(op), escape(&cap.label)));
                        }
                    }
                }
            }
        }
    }
    s
}

fn dialogue(layer: u8, a: f32, b: f32, text: &str) -> String {
    format!("Dialogue: {layer},{},{},K,,0,0,0,,{text}\n", ass_time(a), ass_time(b))
}

fn ass_time(t: f32) -> String {
    let cs = (t.max(0.0) * 100.0).round() as u64;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('{', "(").replace('}', ")")
}

/// An ASS drawing of a `w`×`h` rectangle with rounded corners.
fn rounded(w: f32, h: f32, r: f32) -> String {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.45;
    format!(
        "m {r:.1} 0 l {a:.1} 0 b {b:.1} 0 {w:.1} {k:.1} {w:.1} {r:.1} l {w:.1} {c:.1} b {w:.1} {d:.1} {b:.1} {h:.1} {a:.1} {h:.1} l {r:.1} {h:.1} b {k:.1} {h:.1} 0 {d:.1} 0 {c:.1} l 0 {r:.1} b 0 {k:.1} {k:.1} 0 {r:.1} 0",
        a = w - r,
        b = w - k,
        c = h - r,
        d = h - k,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_widget_of_each_kind() {
        let o: Overlay = serde_json::from_str(
            r#"{"enabled":true,"widgets":[{"kind":"keyboard","x":0,"y":0,"w":0.2,"opacity":1},{"kind":"keyboard","x":0.5,"y":0,"w":0.2,"opacity":1},{"kind":"mouse","x":0,"y":0.5,"w":0.05,"opacity":1}]}"#,
        )
        .unwrap();
        assert_eq!(o.widgets.iter().map(|w| w.kind).collect::<Vec<_>>(), vec![WidgetKind::Keyboard, WidgetKind::Mouse]);
    }

    fn track() -> KeyTrack {
        let e = |t, code, down| KeyEvent { t, code, down };
        KeyTrack { events: vec![e(0.5, 17, true), e(1.0, KEY_LEFTCTRL, true), e(1.2, 46, true), e(1.3, 46, false), e(1.4, 97, false), e(2.0, 17, false), e(2.5, BTN_LEFT, true)] }
    }

    #[test]
    fn keys_down_and_combos() {
        let t = track();
        assert_eq!(t.down_at(0.6), vec![17]);
        assert_eq!(t.down_at(1.25), vec![17, KEY_LEFTCTRL, 46]);
        assert_eq!(t.down_at(1.5), vec![17], "right Ctrl releases the left one");
        assert_eq!(t.presses().iter().map(|p| p.1.as_str()).collect::<Vec<_>>(), ["W", "Ctrl+C"], "modifiers and clicks are not presses of their own");
        assert_eq!(t.recent(1.5, 2.0, 5)[0].1, "Ctrl+C");
    }

    #[test]
    fn slices_keep_held_keys() {
        let s = track().slice(0.8, 2.2);
        assert_eq!(s.events[0], KeyEvent { t: 0.0, code: 17, down: true });
        assert!(s.events.iter().all(|e| e.t <= 1.4 + 1e-6));
    }

    #[test]
    fn layouts_stay_in_their_box_and_labels_read() {
        for k in WidgetKind::ALL {
            for c in k.caps() {
                assert!(c.x >= 0.0 && c.y >= 0.0 && c.x + c.w <= 1.0 + 1e-4 && c.y + c.h <= 1.0 + 1e-4, "{k:?} {c:?}");
            }
        }
        assert_eq!(label(17), "W");
        assert_eq!(label(2), "1");
        assert_eq!(label(61), "F3");
        assert_eq!(label(BTN_SIDE), "M4");
    }

    #[test]
    fn burns_in_as_ass() {
        let o = Overlay { enabled: true, widgets: vec![Widget { kind: WidgetKind::Keyboard, x: 0.0, y: 0.6, w: 0.2, opacity: 1.0 }, Widget { kind: WidgetKind::History, x: 0.5, y: 0.9, w: 0.3, opacity: 1.0 }] };
        let t = track();
        let ass = to_ass(&o, &[Placement { keys: &t, src_in: 0.0, src_out: 3.0, at: 10.0, speed: 1.0 }], 1920, 1080, 0xFF5A2C);
        assert!(ass.contains("PlayResX: 1920"));
        assert!(ass.contains("\\1c&H2C5AFF&"), "accent while W is down");
        assert!(ass.contains("0:00:10.50"), "W goes down 0.5 s into the piece at 10 s");
        assert!(ass.contains("Ctrl+C"));
        assert_eq!(ass_time(3661.25), "1:01:01.25");
    }
}
