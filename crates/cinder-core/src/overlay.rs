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

    /// The narrowest and widest it may be, as fractions of the picture's
    /// width: legible at one end, out of the game's way at the other.
    pub fn width_range(self) -> (f32, f32) {
        match self {
            WidgetKind::Keyboard => (0.1, 0.35),
            WidgetKind::Mouse => (0.03, 0.1),
            WidgetKind::History => (0.08, 0.22),
        }
    }

    /// How wide a newly added one is.
    pub fn start_width(self) -> f32 {
        match self {
            WidgetKind::Keyboard => 0.18,
            WidgetKind::Mouse => 0.05,
            WidgetKind::History => 0.12,
        }
    }

    /// Width over height.
    pub fn aspect(self) -> f32 {
        match self {
            WidgetKind::Keyboard => KB_W / KB_H,
            WidgetKind::Mouse => MOUSE_W / MOUSE_H,
            WidgetKind::History => 1.0 / (HISTORY_SLOTS as f32 * PILL_H + (HISTORY_SLOTS - 1) as f32 * PILL_GAP),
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
    /// Corner radii (top left, top right, bottom right, bottom left) as
    /// fractions of the box's width; a keyboard cap's usual ones if `None`.
    pub radius: Option<[f32; 4]>,
}

/// A cap or pill in pixels, ready to draw. The canvas, the Editor's preview
/// and the export all draw these, so they look the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The key that lights it; 0 for a shell that never does.
    pub code: u16,
    /// Empty for no text.
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Top left, top right, bottom right, bottom left.
    pub radius: [f32; 4],
    /// Text size.
    pub text: f32,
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
            out.push(Cap { code, label: label(code), x: x / KB_W, y: r as f32 * 1.1 / KB_H, w: (w - 0.1) / KB_W, h: 1.0 / KB_H, radius: None });
            x += w + 0.1;
        }
    }
    out
}

// The mouse's own units.
const MOUSE_W: f32 = 100.0;
const MOUSE_H: f32 = 161.0;

/// A body split into two buttons with the wheel in the gap between them, a
/// palm rest below and the two side buttons beside it. No text: at these
/// sizes the shape says which button is which.
fn mouse() -> Vec<Cap> {
    let c = |code: u16, x: f32, y: f32, w: f32, h: f32, r: [f32; 4]| Cap { code, label: String::new(), x: x / MOUSE_W, y: y / MOUSE_H, w: w / MOUSE_W, h: h / MOUSE_H, radius: Some(r.map(|r| r / MOUSE_W)) };
    vec![
        c(BTN_LEFT, 13.0, 0.0, 33.5, 68.0, [36.0, 6.0, 6.0, 6.0]),
        c(BTN_RIGHT, 66.5, 0.0, 33.5, 68.0, [6.0, 36.0, 6.0, 6.0]),
        c(BTN_MIDDLE, 50.5, 15.0, 12.0, 38.0, [6.0; 4]),
        c(0, 13.0, 72.0, 87.0, 89.0, [6.0, 6.0, 43.0, 43.0]),
        c(BTN_EXTRA, 0.0, 58.0, 9.0, 27.0, [4.5; 4]),
        c(BTN_SIDE, 0.0, 89.0, 9.0, 27.0, [4.5; 4]),
    ]
}

// ---- key history ------------------------------------------------------------------------

/// Presses shown at once, and for how long (seconds), fading over the last bit.
pub const HISTORY_SLOTS: usize = 4;
pub const HISTORY_LIFE: f32 = 2.5;
pub const HISTORY_FADE: f32 = 0.5;
/// Pill height and gap, as fractions of the widget's width.
const PILL_H: f32 = 0.17;
const PILL_GAP: f32 = 0.03;

/// How solid the pill in `slot` (0 newest) is: older ones are fainter.
pub fn slot_fade(slot: usize) -> f32 {
    [1.0, 0.75, 0.55, 0.38].get(slot).copied().unwrap_or(0.0)
}

/// How solid a press is at `age` seconds.
pub fn age_fade(age: f32) -> f32 {
    ((HISTORY_LIFE - age) / HISTORY_FADE).clamp(0.0, 1.0)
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

    /// Keep the size within limits and the whole widget on the picture.
    /// `aspect` is the picture's width over height.
    pub fn clamp(&mut self, aspect: f32) {
        let (min, max) = self.width_limits(aspect);
        self.w = if self.w.is_finite() { self.w.clamp(min, max) } else { self.kind.start_width().min(max) };
        let h = self.height(aspect);
        self.x = if self.x.is_finite() { self.x.clamp(0.0, (1.0 - self.w).max(0.0)) } else { 0.0 };
        self.y = if self.y.is_finite() { self.y.clamp(0.0, (1.0 - h).max(0.0)) } else { 0.0 };
        self.opacity = self.opacity.clamp(0.2, 1.0);
    }

    /// Height as a fraction of the picture's height.
    fn height(&self, aspect: f32) -> f32 {
        self.w / self.kind.aspect() * aspect
    }

    /// The kind's limits, tightened on very wide pictures so it still fits.
    fn width_limits(&self, aspect: f32) -> (f32, f32) {
        let (min, max) = self.kind.width_range();
        let max = max.min(0.6 * self.kind.aspect() / aspect);
        (min.min(max), max)
    }

    /// Whether the two come closer than the gap kept between parts.
    pub fn overlaps(&self, other: &Widget, aspect: f32) -> bool {
        let (gx, gy) = (GAP - 1e-4, (GAP - 1e-4) * aspect);
        self.x < other.x + other.w + gx && other.x < self.x + self.w + gx && self.y < other.y + other.height(aspect) + gy && other.y < self.y + self.height(aspect) + gy
    }

    /// What a keyboard or mouse is made of on a `fw`×`fh` picture.
    pub fn parts(&self, fw: f32, fh: f32) -> Vec<Part> {
        let (bx, by, bw, bh) = self.rect(fw, fh);
        self.kind
            .caps()
            .into_iter()
            .map(|c| {
                let (w, h) = (c.w * bw, c.h * bh);
                let radius = c.radius.map(|r| r.map(|r| (r * bw).min(w / 2.0).min(h / 2.0))).unwrap_or([h.min(w) * 0.22; 4]);
                let text = h * if c.label.chars().count() > 2 { 0.34 } else { 0.5 };
                Part { code: c.code, x: bx + c.x * bw, y: by + c.y * bh, w, h, radius, text, label: c.label }
            })
            .collect()
    }

    /// The pill for the press in `slot` (0 newest, at the bottom). Long
    /// combos get smaller text so they are never cut.
    pub fn pill(&self, fw: f32, fh: f32, slot: usize, combo: &str) -> Part {
        let (bx, by, w, bh) = self.rect(fw, fh);
        let h = w * PILL_H;
        let y = by + bh - h - slot as f32 * w * (PILL_H + PILL_GAP);
        let text = (h * 0.5).min((w - h * 0.6) / (combo.chars().count().max(1) as f32 * 0.65));
        Part { code: 0, label: combo.to_string(), x: bx, y, w, h, radius: [h * 0.22; 4], text }
    }
}

// ---- keeping parts apart ----------------------------------------------------------------

/// Space kept between parts, as a fraction of the picture's width.
const GAP: f32 = 0.006;

/// Move widget `i` towards (`x`, `y`), stopping short of the picture's edge
/// and of other widgets. Each way is taken on its own, so a drag slides along
/// whatever it meets.
pub fn move_widget(widgets: &mut [Widget], i: usize, x: f32, y: f32, aspect: f32) {
    let Some(mut me) = widgets.get(i).cloned() else { return };
    let others = || widgets.iter().enumerate().filter(move |(j, _)| *j != i).map(|(_, w)| w);
    let (gx, gy, h) = (GAP, GAP * aspect, me.height(aspect));
    let mut to = x.clamp(0.0, (1.0 - me.w).max(0.0));
    for o in others().filter(|o| me.y < o.y + o.height(aspect) + gy - 1e-4 && o.y < me.y + h + gy - 1e-4) {
        if to > me.x && o.x >= me.x + me.w {
            to = to.min((o.x - gx - me.w).max(me.x));
        } else if to < me.x && o.x + o.w <= me.x {
            to = to.max((o.x + o.w + gx).min(me.x));
        }
    }
    me.x = to;
    let mut to = y.clamp(0.0, (1.0 - h).max(0.0));
    for o in others().filter(|o| me.x < o.x + o.w + gx - 1e-4 && o.x < me.x + me.w + gx - 1e-4) {
        if to > me.y && o.y >= me.y + h {
            to = to.min((o.y - gy - h).max(me.y));
        } else if to < me.y && o.y + o.height(aspect) <= me.y {
            to = to.max((o.y + o.height(aspect) + gy).min(me.y));
        }
    }
    me.y = to;
    widgets[i] = me;
}

/// Resize widget `i` towards `w` with its top-left corner fixed, stopping at
/// its size limits, the picture's edge and other widgets.
pub fn resize_widget(widgets: &mut [Widget], i: usize, w: f32, aspect: f32) {
    let Some(mut me) = widgets.get(i).cloned() else { return };
    let (min, max) = me.width_limits(aspect);
    let tall = aspect / me.kind.aspect();
    let mut most = max.min(1.0 - me.x).min((1.0 - me.y) / tall);
    for (_, o) in widgets.iter().enumerate().filter(|(j, _)| *j != i) {
        // It only touches once it reaches the other both ways.
        if me.x < o.x + o.w + GAP && me.y < o.y + o.height(aspect) + GAP * aspect {
            most = most.min((o.x - GAP - me.x).max((o.y - GAP * aspect - me.y) / tall));
        }
    }
    me.w = w.clamp(min, most.max(min));
    // Already at its smallest with no room: leave it as it is.
    if widgets.iter().enumerate().all(|(j, o)| j == i || !me.overlaps(o, aspect)) {
        widgets[i] = me;
    }
}

/// Put a layout right: sizes within limits, everything on the picture, and a
/// part that covers an earlier one moved to the nearest free place (made
/// smaller if there is none). A layout that is already right is unchanged.
pub fn settle(widgets: &mut [Widget], aspect: f32) {
    for i in 0..widgets.len() {
        widgets[i].clamp(aspect);
        let (placed, rest) = widgets.split_at_mut(i);
        let me = &mut rest[0];
        loop {
            if placed.iter().all(|o| !me.overlaps(o, aspect)) {
                break;
            }
            let h = me.height(aspect);
            let mut xs = vec![me.x, 0.0, 1.0 - me.w];
            let mut ys = vec![me.y, 0.0, 1.0 - h];
            for o in placed.iter() {
                xs.extend([o.x - GAP - me.w, o.x + o.w + GAP]);
                ys.extend([o.y - GAP * aspect - h, o.y + o.height(aspect) + GAP * aspect]);
            }
            let spot = xs
                .iter()
                .flat_map(|&x| ys.iter().map(move |&y| (x, y)))
                .filter(|&(x, y)| x >= 0.0 && y >= 0.0 && x + me.w <= 1.0 + 1e-4 && y + h <= 1.0 + 1e-4)
                .filter(|&(x, y)| {
                    let there = Widget { x, y, ..me.clone() };
                    placed.iter().all(|o| !there.overlaps(o, aspect))
                })
                // Distance in picture heights, both ways alike.
                .min_by(|a, b| {
                    let far = |p: &(f32, f32)| ((p.0 - me.x) * aspect).hypot(p.1 - me.y);
                    far(a).total_cmp(&far(b))
                });
            if let Some((x, y)) = spot {
                (me.x, me.y) = (x, y);
                break;
            }
            let (min, _) = me.width_limits(aspect);
            if me.w <= min {
                break;
            }
            me.w = (me.w * 0.9).max(min);
        }
    }
}

/// The overlay's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Overlay {
    /// Note keys while capturing, for the overlay.
    pub enabled: bool,
    /// At most one of each kind; a repeat in an older file is dropped, and
    /// overlapping or oversized parts are put right.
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
    // Layouts are made on a 16:9 picture.
    settle(&mut all, 16.0 / 9.0);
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

/// The keys of an edit made of `pieces`, timed from its start: kept next to
/// it, so the overlay can still be added to it later.
pub fn joined(pieces: &[Placement<'_>]) -> KeyTrack {
    let mut events = Vec::new();
    for p in pieces {
        let to_out = |t: f32| p.at + (t - p.src_in) / p.speed.max(0.01);
        // Held over the cut: down from its start, and up at its end.
        let mut down = p.keys.down_at(p.src_in);
        events.extend(down.iter().map(|&code| KeyEvent { t: p.at, code, down: true }));
        for e in p.keys.events.iter().filter(|e| e.t > p.src_in && e.t < p.src_out) {
            down.retain(|c| *c != canonical(e.code));
            if e.down {
                down.push(canonical(e.code));
            }
            events.push(KeyEvent { t: to_out(e.t), code: canonical(e.code), down: e.down });
        }
        events.extend(down.iter().map(|&code| KeyEvent { t: to_out(p.src_out), code, down: false }));
    }
    KeyTrack { events }
}

/// The colour of a key that is up (0xRRGGBB).
pub const IDLE: u32 = 0x15151A;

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
        let mut widgets = overlay.widgets.clone();
        settle(&mut widgets, fw / fh);
        for wd in &widgets {
            let op = wd.opacity;
            match wd.kind {
                WidgetKind::History => {
                    let presses: Vec<(f32, String)> = p.keys.presses().into_iter().filter(|(t, _)| *t >= p.src_in && *t <= p.src_out).collect();
                    for (k, (t, combo)) in presses.iter().enumerate() {
                        let (start, gone) = (to_out(*t), to_out(*t + HISTORY_LIFE).min(end));
                        let (dim, out) = (to_out(*t + HISTORY_LIFE - HISTORY_FADE), to_out(*t + HISTORY_LIFE));
                        for j in 0..HISTORY_SLOTS {
                            let from = if j == 0 { start } else { presses.get(k + j).map(|(t2, _)| to_out(*t2)).unwrap_or(f32::MAX) };
                            let until = presses.get(k + j + 1).map(|(t2, _)| to_out(*t2)).unwrap_or(f32::MAX).min(gone);
                            if from >= until {
                                continue;
                            }
                            let pill = wd.pill(fw, fh, j, combo);
                            let fade = op * slot_fade(j);
                            let ms = |t: f32| ((t - from) * 1000.0).round() as i64;
                            let fading = format!("\\fade(0,0,255,0,0,{},{})", ms(dim), ms(out));
                            s += &dialogue(0, from, until, &format!("{{\\an7\\pos({:.0},{:.0})\\bord0\\shad0\\1c{}\\1a{}{fading}\\p1}}{}{{\\p0}}", pill.x, pill.y, bgr(IDLE), alpha(fade * 0.6), rounded(pill.w, pill.h, pill.radius)));
                            // ASS sizes are line heights, not the em the canvas uses.
                            let fs = (pill.text * 1.3).max(8.0);
                            s += &dialogue(1, from, until, &format!("{{\\an5\\pos({:.0},{:.0})\\fs{fs:.0}\\1c{}\\1a{}\\bord0{fading}}}{}", pill.x + pill.w / 2.0, pill.y + pill.h / 2.0, bgr(0xFFFFFF), alpha(fade), escape(combo)));
                        }
                    }
                }
                _ => {
                    for part in wd.parts(fw, fh) {
                        let shape = rounded(part.w, part.h, part.radius);
                        // When the key is down and up, within this piece.
                        let mut edges: Vec<(f32, bool)> = vec![(p.src_in, p.keys.down_at(p.src_in).contains(&part.code))];
                        for e in p.keys.events.iter().filter(|e| part.code != 0 && canonical(e.code) == part.code && e.t > p.src_in && e.t < p.src_out) {
                            edges.push((e.t, e.down));
                        }
                        for (i, (t, down)) in edges.iter().enumerate() {
                            let until = edges.get(i + 1).map(|e| e.0).unwrap_or(p.src_out);
                            let (a, b) = (to_out(*t), to_out(until));
                            if b - a < 0.005 {
                                continue;
                            }
                            let (col, a_bg) = if *down { (bgr(accent), alpha(op)) } else { (bgr(IDLE), alpha(op * 0.6)) };
                            s += &dialogue(0, a, b, &format!("{{\\an7\\pos({:.0},{:.0})\\bord0\\shad0\\1c{col}\\1a{a_bg}\\p1}}{shape}{{\\p0}}", part.x, part.y));
                        }
                        if !part.label.is_empty() {
                            let fs = part.text.max(7.0);
                            s += &dialogue(1, p.at, end, &format!("{{\\an5\\pos({:.0},{:.0})\\fs{fs:.0}\\1a{}\\bord0}}{}", part.x + part.w / 2.0, part.y + part.h / 2.0, alpha(op), escape(&part.label)));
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

/// An ASS drawing of a `w`×`h` rectangle with rounded corners (radii top
/// left, top right, bottom right, bottom left).
fn rounded(w: f32, h: f32, radius: [f32; 4]) -> String {
    let [tl, tr, br, bl] = radius.map(|r| r.min(w / 2.0).min(h / 2.0));
    // How far a curve's handles sit from the corner.
    let k = 0.45;
    format!(
        "m {tl:.1} 0 l {:.1} 0 b {:.1} 0 {w:.1} {:.1} {w:.1} {tr:.1} l {w:.1} {:.1} b {w:.1} {:.1} {:.1} {h:.1} {:.1} {h:.1} l {bl:.1} {h:.1} b {:.1} {h:.1} 0 {:.1} 0 {:.1} l 0 {tl:.1} b 0 {:.1} {:.1} 0 {tl:.1} 0",
        w - tr,
        w - tr * k,
        tr * k,
        h - br,
        h - br * k,
        w - br * k,
        w - br,
        bl * k,
        h - bl * k,
        h - bl,
        tl * k,
        tl * k,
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
        assert!(ass.contains("\\fade(0,0,255,0,0,2000,2500)"), "the history fades as the preview does");
    }

    #[test]
    fn keys_follow_an_edit() {
        let e = |t, code, down| KeyEvent { t, code, down };
        let k = KeyTrack { events: vec![e(0.5, 17, true), e(2.0, 17, false), e(3.0, 30, true), e(3.5, 30, false)] };
        // 1 to 4 s at double speed, then the first second.
        let all = joined(&[Placement { keys: &k, src_in: 1.0, src_out: 4.0, at: 0.0, speed: 2.0 }, Placement { keys: &k, src_in: 0.0, src_out: 1.0, at: 1.5, speed: 1.0 }]);
        assert_eq!(all.down_at(0.1), vec![17], "held over the cut");
        assert!(all.down_at(0.6).is_empty());
        assert_eq!(all.down_at(1.1), vec![30]);
        assert!(all.down_at(1.6).is_empty());
        assert_eq!(all.down_at(2.2), vec![17]);
        assert!(all.down_at(2.6).is_empty(), "nothing is left down at the end");
    }

    const WIDE: f32 = 16.0 / 9.0;

    fn w(kind: WidgetKind, x: f32, y: f32, w: f32) -> Widget {
        Widget { kind, x, y, w, opacity: 0.9 }
    }

    fn apart(all: &[Widget], aspect: f32) {
        for (i, a) in all.iter().enumerate() {
            assert!(a.x >= -1e-4 && a.y >= -1e-4 && a.x + a.w <= 1.0 + 1e-4 && a.y + a.height(aspect) <= 1.0 + 1e-4, "{a:?} is off the picture");
            for b in &all[i + 1..] {
                assert!(!a.overlaps(b, aspect), "{a:?} covers {b:?}");
            }
        }
    }

    #[test]
    fn caps_never_cover_each_other() {
        for k in [WidgetKind::Keyboard, WidgetKind::Mouse] {
            let caps = k.caps();
            for (i, a) in caps.iter().enumerate() {
                for b in &caps[i + 1..] {
                    assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{a:?} covers {b:?}");
                }
            }
        }
        let h = w(WidgetKind::History, 0.1, 0.1, 0.12);
        let (_, top, _, _) = h.rect(1920.0, 1080.0);
        let pills: Vec<Part> = (0..HISTORY_SLOTS).map(|j| h.pill(1920.0, 1080.0, j, "Ctrl+Alt+Shift+Super+Enter")).collect();
        assert!(pills.windows(2).all(|p| p[1].y + p[1].h < p[0].y));
        assert!((pills[HISTORY_SLOTS - 1].y - top).abs() < 0.01);
        assert!(pills[0].text * 0.65 * 26.0 <= pills[0].w);
    }

    #[test]
    fn a_move_stops_at_the_other_part() {
        let mut all = vec![w(WidgetKind::Keyboard, 0.0, 0.5, 0.2), w(WidgetKind::Mouse, 0.5, 0.6, 0.05)];
        move_widget(&mut all, 1, 0.0, 0.6, WIDE);
        assert!((all[1].x - (0.2 + GAP)).abs() < 1e-5, "{}", all[1].x);
        apart(&all, WIDE);
        // Blocked one way, it still slides the other.
        move_widget(&mut all, 1, 0.0, 0.1, WIDE);
        assert!(all[1].y == 0.1 && all[1].x > 0.2);
        move_widget(&mut all, 1, 0.05, 0.1, WIDE);
        move_widget(&mut all, 1, 0.05, 0.9, WIDE);
        assert!(all[1].y < 0.5, "it can't be dropped through the keyboard");
        apart(&all, WIDE);
    }

    #[test]
    fn a_resize_stops_before_overlapping_and_stays_in_limits() {
        let mut all = vec![w(WidgetKind::Keyboard, 0.0, 0.5, 0.15), w(WidgetKind::Mouse, 0.25, 0.6, 0.05)];
        resize_widget(&mut all, 0, 0.9, WIDE);
        assert!((all[0].w - (0.25 - GAP)).abs() < 1e-5, "{}", all[0].w);
        apart(&all, WIDE);
        resize_widget(&mut all, 0, 0.0, WIDE);
        assert_eq!(all[0].w, WidgetKind::Keyboard.width_range().0);
        for k in WidgetKind::ALL {
            let mut one = vec![w(k, 0.0, 0.0, 0.1)];
            resize_widget(&mut one, 0, 5.0, WIDE);
            assert_eq!(one[0].w, k.width_range().1);
            apart(&one, WIDE);
        }
    }

    #[test]
    fn old_layouts_are_put_right() {
        let o: Overlay = serde_json::from_str(
            r#"{"widgets":[{"kind":"keyboard","x":0.02,"y":0.6,"w":0.9,"opacity":1},{"kind":"mouse","x":0.05,"y":0.7,"w":0.5,"opacity":1},{"kind":"history","x":0.02,"y":0.9,"w":0.4,"opacity":1}]}"#,
        )
        .unwrap();
        assert_eq!(o.widgets.len(), 3);
        apart(&o.widgets, WIDE);
        assert!(o.widgets.iter().all(|x| x.w <= x.kind.width_range().1));
        let mut same = Overlay::default().widgets;
        settle(&mut same, WIDE);
        assert_eq!(same, Overlay::default().widgets, "a good layout is left alone");
        // Other shapes of picture keep them apart too.
        for aspect in [9.0 / 16.0, 32.0 / 9.0] {
            let mut all = o.widgets.clone();
            settle(&mut all, aspect);
            apart(&all, aspect);
        }
    }
}
