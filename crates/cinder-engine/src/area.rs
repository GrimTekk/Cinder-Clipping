//! Picking a region or a window for screenshots, and cropping the shared
//! screen to it.
//!
//! The selection overlay is `slurp`, the standard picker on wlroots and
//! Hyprland desktops. Window outlines and monitor layout come from Hyprland's
//! IPC socket. Everything works in compositor layout coordinates (logical
//! pixels) and is mapped onto the captured frame's real pixels at the end.

use crate::media::RawVideoFrame;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A rectangle in compositor layout coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

/// One monitor: its place in the layout and its size there (after scale and
/// rotation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub layout: Rect,
}

#[derive(Debug, PartialEq)]
pub enum Pick {
    Area(Rect),
    /// The person pressed Escape.
    Cancelled,
}

fn hypr_socket() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    Some(PathBuf::from(runtime).join("hypr").join(sig).join(".socket.sock"))
}

fn hypr_json(request: &str) -> Option<serde_json::Value> {
    let mut s = std::os::unix::net::UnixStream::connect(hypr_socket()?).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    s.write_all(format!("j/{request}").as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    serde_json::from_str(&out).ok()
}

/// Parse `hyprctl monitors -j`.
pub fn parse_monitors(v: &serde_json::Value) -> Vec<Monitor> {
    let Some(list) = v.as_array() else { return Vec::new() };
    list.iter()
        .filter_map(|m| {
            let f = |k: &str| m.get(k).and_then(serde_json::Value::as_f64);
            let scale = f("scale").filter(|s| *s > 0.0).unwrap_or(1.0);
            let (mut w, mut h) = (f("width")? / scale, f("height")? / scale);
            // Transforms 1, 3, 5 and 7 rotate by 90 or 270 degrees.
            if m.get("transform").and_then(serde_json::Value::as_i64).is_some_and(|t| t % 2 == 1) {
                std::mem::swap(&mut w, &mut h);
            }
            Some(Monitor { layout: Rect { x: f("x")?, y: f("y")?, w, h } })
        })
        .collect()
}

/// Visible windows from `hyprctl clients -j`, given the workspaces on screen.
pub fn parse_windows(clients: &serde_json::Value, visible_workspaces: &[i64]) -> Vec<Rect> {
    let Some(list) = clients.as_array() else { return Vec::new() };
    list.iter()
        .filter(|c| c.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter(|c| !c.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false))
        .filter(|c| {
            let ws = c.get("workspace").and_then(|w| w.get("id")).and_then(|v| v.as_i64());
            visible_workspaces.is_empty() || ws.is_some_and(|id| visible_workspaces.contains(&id))
        })
        .filter_map(|c| {
            let at = c.get("at")?.as_array()?;
            let size = c.get("size")?.as_array()?;
            Some(Rect { x: at.first()?.as_f64()?, y: at.get(1)?.as_f64()?, w: size.first()?.as_f64()?, h: size.get(1)?.as_f64()? })
        })
        .filter(|r| r.w > 0.0 && r.h > 0.0)
        .collect()
}

pub fn monitors() -> Vec<Monitor> {
    hypr_json("monitors").map(|v| parse_monitors(&v)).unwrap_or_default()
}

fn visible_windows() -> Vec<Rect> {
    let workspaces: Vec<i64> = hypr_json("monitors")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| m.get("activeWorkspace")?.get("id")?.as_i64())
        .collect();
    hypr_json("clients").map(|v| parse_windows(&v, &workspaces)).unwrap_or_default()
}

fn active_window() -> Option<Rect> {
    let v = hypr_json("activewindow")?;
    parse_windows(&serde_json::Value::Array(vec![v]), &[]).into_iter().next()
}

/// Parse slurp's default output, "x,y wxh".
pub fn parse_slurp(s: &str) -> Option<Rect> {
    let (pos, size) = s.trim().split_once(' ')?;
    let (x, y) = pos.split_once(',')?;
    let (w, h) = size.split_once('x')?;
    let r = Rect { x: x.parse().ok()?, y: y.parse().ok()?, w: w.parse().ok()?, h: h.parse().ok()? };
    (r.w >= 1.0 && r.h >= 1.0).then_some(r)
}

fn run_slurp(windows: Option<&[Rect]>) -> Result<Pick, String> {
    let mut cmd = Command::new("slurp");
    cmd.args(["-d", "-b", "#00000066", "-c", "#8b5cf6ff", "-w", "2"]);
    if windows.is_some() {
        cmd.arg("-r");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Region and window screenshots need slurp. Install it with: sudo pacman -S slurp".to_string())?;
    if let (Some(list), Some(mut stdin)) = (windows, child.stdin.take()) {
        let lines: String = list.iter().map(|r| format!("{},{} {}x{}\n", r.x, r.y, r.w, r.h)).collect();
        let _ = stdin.write_all(lines.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(Pick::Cancelled);
    }
    parse_slurp(&String::from_utf8_lossy(&out.stdout)).map(Pick::Area).ok_or_else(|| "slurp gave no area".into())
}

/// Let the person drag out a region.
pub fn pick_region() -> Result<Pick, String> {
    run_slurp(None)
}

/// Let the person click a window. Without slurp, falls back to the focused
/// window.
pub fn pick_window() -> Result<Pick, String> {
    let windows = visible_windows();
    if windows.is_empty() {
        return Err("Could not list windows (window screenshots need Hyprland for now).".into());
    }
    match run_slurp(Some(&windows)) {
        Err(e) => active_window().map(Pick::Area).ok_or(e),
        other => other,
    }
}

/// Crop `frame` (the shared screen) to `area`. The monitor under the centre
/// of the area is taken to be the shared one; if its shape does not match the
/// frame, the shared screen is something else and cropping would be wrong.
pub fn crop(frame: &RawVideoFrame, area: Rect, monitors: &[Monitor]) -> Result<RawVideoFrame, String> {
    let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    let mon = monitors
        .iter()
        .find(|m| m.layout.contains(cx, cy))
        .or_else(|| (monitors.len() == 1).then(|| &monitors[0]))
        .ok_or("The selection is not on a known monitor.")?
        .layout;
    let frame_aspect = frame.width as f64 / frame.height.max(1) as f64;
    let mon_aspect = mon.w / mon.h.max(1.0);
    if (frame_aspect / mon_aspect - 1.0).abs() > 0.02 {
        return Err("The selection is on a different monitor from the one Cinder is capturing. Saved the whole screen instead.".into());
    }
    let s = frame.width as f64 / mon.w;
    let x0 = (((area.x - mon.x) * s).round().max(0.0) as u32).min(frame.width.saturating_sub(1));
    let y0 = (((area.y - mon.y) * s).round().max(0.0) as u32).min(frame.height.saturating_sub(1));
    let x1 = (((area.x + area.w - mon.x) * s).round() as u32).clamp(x0 + 1, frame.width);
    let y1 = (((area.y + area.h - mon.y) * s).round() as u32).clamp(y0 + 1, frame.height);
    let (w, h) = (x1 - x0, y1 - y0);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in y0..y1 {
        let start = y as usize * frame.stride + x0 as usize * 4;
        data.extend_from_slice(&frame.data[start..start + w as usize * 4]);
    }
    Ok(RawVideoFrame { width: w, height: h, stride: w as usize * 4, data: data.into(), pts_us: frame.pts_us, format: frame.format, color: frame.color, gpu: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_slurp_output() {
        assert_eq!(parse_slurp("10,20 300x200\n"), Some(Rect { x: 10.0, y: 20.0, w: 300.0, h: 200.0 }));
        assert_eq!(parse_slurp("-1920,0 5x5"), Some(Rect { x: -1920.0, y: 0.0, w: 5.0, h: 5.0 }));
        assert_eq!(parse_slurp("garbage"), None);
        assert_eq!(parse_slurp("0,0 0x0"), None);
    }

    #[test]
    fn parses_scaled_and_rotated_monitors() {
        let v = json!([
            {"x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.25, "transform": 0},
            {"x": 2048, "y": 0, "width": 1920, "height": 1080, "scale": 1.0, "transform": 1}
        ]);
        let m = parse_monitors(&v);
        assert_eq!(m[0].layout, Rect { x: 0.0, y: 0.0, w: 2048.0, h: 1152.0 });
        assert_eq!(m[1].layout, Rect { x: 2048.0, y: 0.0, w: 1080.0, h: 1920.0 });
    }

    #[test]
    fn lists_only_windows_on_screen() {
        let v = json!([
            {"at": [10, 20], "size": [800, 600], "mapped": true, "hidden": false, "workspace": {"id": 1}},
            {"at": [0, 0], "size": [100, 100], "mapped": true, "hidden": false, "workspace": {"id": 4}},
            {"at": [0, 0], "size": [100, 100], "mapped": true, "hidden": true, "workspace": {"id": 1}}
        ]);
        assert_eq!(parse_windows(&v, &[1, 2]), vec![Rect { x: 10.0, y: 20.0, w: 800.0, h: 600.0 }]);
    }

    fn frame(w: u32, h: u32) -> RawVideoFrame {
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                data[i] = x as u8;
                data[i + 1] = y as u8;
            }
        }
        RawVideoFrame::bgrx(w, h, (w * 4) as usize, data.into(), 0)
    }

    #[test]
    fn crops_with_scale_and_offset() {
        // A 200x100 frame of a monitor at x=1000 shown at 100x50 logical (scale 2).
        let mons = [Monitor { layout: Rect { x: 1000.0, y: 0.0, w: 100.0, h: 50.0 } }];
        let out = crop(&frame(200, 100), Rect { x: 1010.0, y: 5.0, w: 20.0, h: 10.0 }, &mons).unwrap();
        assert_eq!((out.width, out.height), (40, 20));
        assert_eq!((out.data[0], out.data[1]), (20, 10));
    }

    #[test]
    fn refuses_a_monitor_of_another_shape() {
        let mons = [Monitor { layout: Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 } }];
        assert!(crop(&frame(200, 100), Rect { x: 1.0, y: 1.0, w: 5.0, h: 5.0 }, &mons).is_err());
    }
}
