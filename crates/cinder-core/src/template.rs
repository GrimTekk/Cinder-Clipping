//! Filename templates such as `{game}_{date}_{time}_{mode}`.

use chrono::{DateTime, Local};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Clip,
    Session,
    Recording,
    Screenshot,
}

impl CaptureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureKind::Clip => "clip",
            CaptureKind::Session => "session",
            CaptureKind::Recording => "recording",
            CaptureKind::Screenshot => "screenshot",
        }
    }
}

/// Values that can be substituted into a template.
#[derive(Debug, Clone)]
pub struct TemplateContext<'a> {
    pub game: Option<&'a str>,
    pub kind: CaptureKind,
    pub when: DateTime<Local>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub counter: u32,
}

pub const TOKENS: [&str; 8] = ["{game}", "{stamp}", "{date}", "{time}", "{mode}", "{res}", "{fps}", "{n}"];

/// The default: short, unique and in time order, e.g. `Java_261218-140834`.
pub const DEFAULT_TEMPLATE: &str = "{game}_{stamp}";
/// The long default older versions used; moved to the new one on load.
pub const OLD_DEFAULT_TEMPLATE: &str = "{game}_{date}_{time}_{mode}";

/// Expand `template` and return a filesystem-safe file stem (no extension).
pub fn render(template: &str, ctx: &TemplateContext<'_>) -> String {
    let game = ctx.game.map(sanitize).filter(|g| !g.is_empty()).unwrap_or_else(|| "Desktop".into());
    let out = template
        .replace("{game}", &game)
        .replace("{stamp}", &ctx.when.format("%y%m%d-%H%M%S").to_string())
        .replace("{date}", &ctx.when.format("%Y-%m-%d").to_string())
        .replace("{time}", &ctx.when.format("%H-%M-%S").to_string())
        .replace("{mode}", ctx.kind.as_str())
        .replace("{res}", &format!("{}p", ctx.height))
        .replace("{fps}", &format!("{}fps", ctx.fps))
        .replace("{n}", &format!("{:03}", ctx.counter));
    let out = sanitize(&out);
    if out.is_empty() { format!("{}_{}", ctx.kind.as_str(), ctx.when.format("%Y-%m-%d_%H-%M-%S")) } else { out }
}

/// Strip characters that are unsafe in filenames on Linux, Windows and macOS.
pub fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    cleaned.trim().trim_matches('.').trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ctx(game: Option<&str>) -> TemplateContext<'_> {
        TemplateContext {
            game,
            kind: CaptureKind::Clip,
            when: Local.with_ymd_and_hms(2026, 12, 15, 15, 4, 9).unwrap(),
            width: 2560,
            height: 1440,
            fps: 120,
            counter: 7,
        }
    }

    #[test]
    fn renders_default_template() {
        assert_eq!(render("{game}_{date}_{time}_{mode}", &ctx(Some("Deep Rock"))), "Deep Rock_2026-12-15_15-04-09_clip");
        assert_eq!(render(DEFAULT_TEMPLATE, &ctx(Some("Deep Rock"))), "Deep Rock_261215-150409");
    }

    #[test]
    fn falls_back_to_desktop_and_sanitizes() {
        assert_eq!(render("{game}-{res}-{fps}-{n}", &ctx(None)), "Desktop-1440p-120fps-007");
        assert_eq!(render("{game}", &ctx(Some("A/B: C?"))), "A_B_ C_");
    }

    #[test]
    fn never_returns_empty() {
        assert_eq!(render("...", &ctx(None)), "clip_2026-12-15_15-04-09");
    }
}
