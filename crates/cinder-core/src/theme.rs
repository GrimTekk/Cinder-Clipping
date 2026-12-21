//! Themes and appearance tweaks. Built-in themes are compiled in; user themes
//! are TOML files in `<config>/themes/*.toml` with the same fields.

use crate::color::Rgba;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A full colour palette. Every colour the UI draws comes from here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeDef {
    pub name: String,
    pub dark: bool,
    /// Window background.
    pub background: Rgba,
    /// Sidebar and cards.
    pub surface: Rgba,
    /// Raised elements on cards: inputs, hovered rows.
    pub surface_raised: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    /// Second stop for accent gradients (primary buttons, meters). Defaults
    /// to the accent itself, which gives a flat fill.
    #[serde(default)]
    pub accent_alt: Option<Rgba>,
    /// Text drawn on top of the accent colour.
    pub on_accent: Rgba,
    pub recording: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    /// Use the monospace font everywhere (the Terminal theme).
    #[serde(default)]
    pub monospace: bool,
}

impl ThemeDef {
    pub fn builtin() -> Vec<ThemeDef> {
        vec![cinder(), midnight(), graphite(), ember(), glacier(), terminal(), daylight()]
    }

    pub fn by_name(name: &str, user: &[ThemeDef]) -> ThemeDef {
        user.iter()
            .cloned()
            .chain(Self::builtin())
            .find(|t| t.name.eq_ignore_ascii_case(name))
            .unwrap_or_else(cinder)
    }

    /// Load every `*.toml` theme in `dir`. Broken files are skipped and reported.
    pub fn load_dir(dir: &Path) -> (Vec<ThemeDef>, Vec<String>) {
        let mut themes = Vec::new();
        let mut errors = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else { return (themes, errors) };
        for path in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml")) {
            match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| toml::from_str(&s).map_err(|e| e.to_string())) {
                Ok(t) => themes.push(t),
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        (themes, errors)
    }

    /// Apply the user's tweaks on top of this palette.
    pub fn with_tweaks(mut self, a: &Appearance) -> ThemeDef {
        if let Some(accent) = a.accent_override {
            self.accent = accent;
            self.accent_alt = None;
            self.on_accent = if accent.luminance() > 0.6 { Rgba::hex(0x0E0F12) } else { Rgba::hex(0xFFFFFF) };
        }
        let strength = a.border_strength.clamp(0.0, 2.0);
        self.border = self.border.with_alpha((self.border.a * strength).clamp(0.0, 1.0));
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Comfy,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Normal, Density::Comfy];

    /// Multiplier applied to paddings and spacing.
    pub fn scale(self) -> f32 {
        match self {
            Density::Compact => 0.75,
            Density::Normal => 1.0,
            Density::Comfy => 1.25,
        }
    }
}

impl std::fmt::Display for Density {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Density::Compact => "Compact",
            Density::Normal => "Normal",
            Density::Comfy => "Comfy",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];
}

impl std::fmt::Display for Corner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Corner::TopLeft => "Top left",
            Corner::TopRight => "Top right",
            Corner::BottomLeft => "Bottom left",
            Corner::BottomRight => "Bottom right",
        })
    }
}

/// User tweaks applied on top of whichever theme is selected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub theme: String,
    pub accent_override: Option<Rgba>,
    /// Corner radius in logical pixels (0 = sharp).
    pub radius: f32,
    pub density: Density,
    pub font_size: f32,
    /// Multiplier for border opacity (0 = no borders, 1 = theme default).
    pub border_strength: f32,
    pub sidebar_right: bool,
    /// Multiplier for animation durations (0.5 = twice as fast).
    pub animation_speed: f32,
    pub reduce_motion: bool,
    /// For slower machines and for comfort: no shadows, glows or see-through
    /// layers, and animations cut to the bare minimum.
    pub reduced_effects: bool,
    pub toast_corner: Corner,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: "Cinder".into(),
            accent_override: None,
            radius: 10.0,
            density: Density::Normal,
            font_size: 14.0,
            border_strength: 1.0,
            sidebar_right: false,
            animation_speed: 1.0,
            reduce_motion: false,
            reduced_effects: false,
            toast_corner: Corner::BottomRight,
        }
    }
}

/// Accent swatches offered in Settings > Appearance.
pub const ACCENT_SWATCHES: [Rgba; 8] = [
    Rgba::hex(0x7C5CFF),
    Rgba::hex(0x4C8DFF),
    Rgba::hex(0x22C3E6),
    Rgba::hex(0x2BD47D),
    Rgba::hex(0xF5C04A),
    Rgba::hex(0xFF8A3D),
    Rgba::hex(0xFF5C7A),
    Rgba::hex(0xE8E8EE),
];

fn dark(name: &str, bg: u32, surface: u32, raised: u32, accent: u32) -> ThemeDef {
    ThemeDef {
        name: name.into(),
        dark: true,
        background: Rgba::hex(bg),
        surface: Rgba::hex(surface),
        surface_raised: Rgba::hex(raised),
        border: Rgba::hex(0xFFFFFF).with_alpha(0.08),
        text: Rgba::hex(0xECECF1),
        text_muted: Rgba::hex(0x8B8D98),
        accent: Rgba::hex(accent),
        accent_alt: None,
        on_accent: Rgba::hex(0xFFFFFF),
        recording: Rgba::hex(0xFF4D5E),
        success: Rgba::hex(0x2BD47D),
        warning: Rgba::hex(0xF5C04A),
        monospace: false,
    }
}

/// The house theme: warm near-black with the ember gradient of the logo.
pub fn cinder() -> ThemeDef {
    ThemeDef {
        text: Rgba::hex(0xF4EEEC),
        text_muted: Rgba::hex(0x9C9194),
        border: Rgba::hex(0xFFFFFF).with_alpha(0.075),
        accent_alt: Some(Rgba::hex(0xE8336E)),
        success: Rgba::hex(0x3DD68C),
        warning: Rgba::hex(0xF5B841),
        ..dark("Cinder", 0x0F0C0E, 0x181416, 0x221C1F, 0xFF6236)
    }
}

pub fn midnight() -> ThemeDef {
    ThemeDef { accent_alt: Some(Rgba::hex(0x4C8DFF)), ..dark("Midnight", 0x0D0E12, 0x15171C, 0x1E2128, 0x7C5CFF) }
}

pub fn graphite() -> ThemeDef {
    ThemeDef {
        text_muted: Rgba::hex(0x9A9A9F),
        on_accent: Rgba::hex(0x111113),
        border: Rgba::hex(0xFFFFFF).with_alpha(0.06),
        ..dark("Graphite", 0x18181A, 0x202023, 0x2A2A2E, 0xE6E6E9)
    }
}

pub fn ember() -> ThemeDef {
    ThemeDef { text: Rgba::hex(0xF1ECE8), text_muted: Rgba::hex(0x9C918A), accent_alt: Some(Rgba::hex(0xFFB443)), ..dark("Ember", 0x14110F, 0x1C1815, 0x26201C, 0xFF7A2F) }
}

pub fn glacier() -> ThemeDef {
    ThemeDef {
        text: Rgba::hex(0xE6EEF4),
        text_muted: Rgba::hex(0x8496A6),
        on_accent: Rgba::hex(0x07131A),
        accent_alt: Some(Rgba::hex(0x5B8CFF)),
        ..dark("Glacier", 0x0D1319, 0x141C24, 0x1B2630, 0x3CCFEA)
    }
}

pub fn terminal() -> ThemeDef {
    ThemeDef {
        text: Rgba::hex(0xD7F5DD),
        text_muted: Rgba::hex(0x6E8F74),
        border: Rgba::hex(0x39FF6A).with_alpha(0.16),
        on_accent: Rgba::hex(0x000000),
        monospace: true,
        ..dark("Terminal", 0x000000, 0x070A08, 0x0E1410, 0x39FF6A)
    }
}

pub fn daylight() -> ThemeDef {
    ThemeDef {
        name: "Daylight".into(),
        dark: false,
        background: Rgba::hex(0xF4F3F0),
        surface: Rgba::hex(0xFFFFFF),
        surface_raised: Rgba::hex(0xEEEDEA),
        border: Rgba::hex(0x000000).with_alpha(0.09),
        text: Rgba::hex(0x1B1C20),
        text_muted: Rgba::hex(0x6B6D76),
        accent: Rgba::hex(0x6A4BFF),
        accent_alt: Some(Rgba::hex(0xB044F5)),
        on_accent: Rgba::hex(0xFFFFFF),
        recording: Rgba::hex(0xE5374A),
        success: Rgba::hex(0x17A85F),
        warning: Rgba::hex(0xC98F12),
        monospace: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_unique_builtins() {
        let themes = ThemeDef::builtin();
        assert_eq!(themes.len(), 7);
        let mut names: Vec<_> = themes.iter().map(|t| t.name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 7);
    }

    #[test]
    fn theme_toml_round_trip() {
        let t = ember();
        let s = toml::to_string(&t).unwrap();
        let back: ThemeDef = toml::from_str(&s).unwrap();
        assert_eq!(back.name, "Ember");
        assert_eq!(back.accent.to_string(), "#FF7A2F");
    }

    #[test]
    fn user_theme_overrides_builtin_and_unknown_falls_back() {
        let mine = ThemeDef { accent: Rgba::hex(0x00FF00), ..midnight() };
        assert_eq!(ThemeDef::by_name("midnight", &[mine]).accent, Rgba::hex(0x00FF00));
        assert_eq!(ThemeDef::by_name("nope", &[]).name, "Cinder");
    }

    #[test]
    fn light_accent_gets_dark_text() {
        let a = Appearance { accent_override: Some(Rgba::hex(0xF5C04A)), ..Default::default() };
        assert_eq!(midnight().with_tweaks(&a).on_accent, Rgba::hex(0x0E0F12));
    }
}
