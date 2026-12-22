//! Cinder's design system. A `Skin` turns a `ThemeDef` plus the user's
//! appearance tweaks into tokens (type, spacing, radii, surfaces, motion) and
//! widget styles. Views never hard-code colours or sizes; they ask the Skin.

use crate::widgets::Interaction;
use cinder_core::color::Rgba;
use cinder_core::theme::{Appearance, ThemeDef};
use iced::border::Radius;
use iced::font::{Family, Weight};
use iced::gradient::Linear;
use iced::widget::{button, container, scrollable, slider, text, text_input};
use iced::{Background, Border, Color, Font, Gradient, Radians, Shadow, Theme, Vector};

pub fn c(x: Rgba) -> Color {
    Color { r: x.r, g: x.g, b: x.b, a: x.a }
}

/// The bundled typefaces (Geist and Geist Mono, SIL Open Font License).
pub const FONT_FILES: [&[u8]; 6] = [
    include_bytes!("../../../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/Geist-Bold.ttf"),
    include_bytes!("../../../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/GeistMono-Medium.ttf"),
];

pub const SANS: Font = Font { family: Family::Name("Geist"), weight: Weight::Normal, ..Font::DEFAULT };
pub const MONO: Font = Font { family: Family::Name("Geist Mono"), weight: Weight::Normal, ..Font::DEFAULT };

/// Type roles. Sizes are offsets from the user's base size so the whole
/// scale grows and shrinks together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    /// Big numbers on the dashboard.
    Display,
    /// Page titles.
    Title,
    /// Card and section headings.
    Heading,
    Body,
    /// Buttons, nav items, field labels.
    Label,
    /// Hints and metadata.
    Caption,
    /// Small uppercase group labels.
    Overline,
}

#[derive(Debug, Clone, Copy)]
pub struct Skin {
    pub dark: bool,
    pub bg: Color,
    pub surface: Color,
    pub raised: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_alt: Color,
    pub on_accent: Color,
    pub recording: Color,
    pub success: Color,
    pub warning: Color,
    pub radius: f32,
    pub density: f32,
    pub font_size: f32,
    pub monospace: bool,
    /// Multiplier for animation durations; 0 when motion is reduced.
    pub motion: f32,
    /// Shadows, glows and see-through layers; off with Reduced effects.
    pub effects: bool,
    border_strength: f32,
    /// The setting a search led to, by [`spot_key`], and how lit it is.
    pub spot: (u64, f32),
}

/// What a setting's name comes to in [`Skin::spot`].
pub fn spot_key(label: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    label.hash(&mut h);
    h.finish()
}

impl Skin {
    pub fn new(def: &ThemeDef, a: &Appearance) -> Self {
        let def = def.clone().with_tweaks(a);
        let accent = c(def.accent);
        Self {
            dark: def.dark,
            bg: c(def.background),
            surface: c(def.surface),
            raised: c(def.surface_raised),
            text: c(def.text),
            muted: c(def.text_muted),
            accent,
            accent_alt: def.accent_alt.map(c).unwrap_or(accent),
            on_accent: c(def.on_accent),
            recording: c(def.recording),
            success: c(def.success),
            warning: c(def.warning),
            radius: a.radius.clamp(0.0, 24.0),
            density: a.density.scale(),
            font_size: a.font_size.clamp(11.0, 20.0),
            monospace: def.monospace,
            motion: if a.reduce_motion || a.reduced_effects { 0.0 } else { a.animation_speed.clamp(0.25, 3.0) },
            effects: !a.reduced_effects,
            border_strength: a.border_strength.clamp(0.0, 2.0),
            spot: (0, 0.0),
        }
    }

    /// The iced theme, so built-in widgets match.
    pub fn iced_theme(&self, name: &str) -> Theme {
        Theme::custom(
            name.to_owned(),
            iced::theme::Palette { background: self.bg, text: self.text, primary: self.accent, success: self.success, warning: self.warning, danger: self.recording },
        )
    }

    // ---- type ---------------------------------------------------------------

    pub fn font(&self) -> Font {
        if self.monospace { MONO } else { SANS }
    }

    pub fn weight(&self, w: Weight) -> Font {
        Font { weight: w, ..self.font() }
    }

    pub fn mono(&self) -> Font {
        MONO
    }

    pub fn type_size(&self, t: Type) -> f32 {
        let b = self.font_size;
        match t {
            Type::Display => b + 14.0,
            Type::Title => b + 8.0,
            Type::Heading => b + 1.5,
            Type::Body => b,
            Type::Label => b - 0.5,
            Type::Caption => b - 2.0,
            Type::Overline => b - 3.0,
        }
    }

    pub fn type_font(&self, t: Type) -> Font {
        match t {
            Type::Display | Type::Title => self.weight(Weight::Semibold),
            Type::Heading => self.weight(Weight::Semibold),
            Type::Label | Type::Overline => self.weight(Weight::Medium),
            Type::Body | Type::Caption => self.font(),
        }
    }

    // ---- spacing, radii, motion -----------------------------------------------

    /// Spacing on an 8 px grid, scaled by density. Half steps give 4 px.
    pub fn sp(&self, units: f32) -> f32 {
        (units * 8.0 * self.density).round()
    }

    pub fn r_sm(&self) -> f32 {
        (self.radius * 0.6).round()
    }
    pub fn r_lg(&self) -> f32 {
        (self.radius * 1.4).round()
    }

    /// Standard control height: buttons, inputs, pickers.
    pub fn control_h(&self) -> f32 {
        (34.0 * self.density.sqrt()).round()
    }

    pub fn ms(&self, base: u64) -> std::time::Duration {
        std::time::Duration::from_millis((base as f32 * self.motion) as u64)
    }

    // ---- colour helpers -------------------------------------------------------

    /// Hairline used to separate things without heavy borders.
    pub fn hairline(&self) -> Color {
        Color { a: (if self.dark { 0.07 } else { 0.08 }) * self.border_strength, ..if self.dark { Color::WHITE } else { Color::BLACK } }
    }

    /// A barely-there wash of the text colour, for hover fills.
    pub fn wash(&self, a: f32) -> Color {
        Color { a, ..self.text }
    }

    pub fn soft(&self, color: Color, a: f32) -> Color {
        Color { a, ..color }
    }

    fn shadow(&self, y: f32, blur: f32, a: f32) -> Shadow {
        let a = if self.dark { a } else { a * 0.45 };
        self.fx(Shadow { color: Color { a, ..Color::BLACK }, offset: Vector::new(0.0, y), blur_radius: blur })
    }

    /// A shadow or glow, or none with Reduced effects.
    pub fn fx(&self, s: Shadow) -> Shadow {
        if self.effects { s } else { Shadow::default() }
    }

    /// How see-through a scrim or backdrop is: solid with Reduced effects.
    pub fn alpha(&self, a: f32) -> f32 {
        if self.effects { a } else { a.max(0.92) }
    }

    pub fn accent_gradient(&self, angle_deg: f32, lighten: f32) -> Background {
        let a = mix(self.accent, Color::WHITE, lighten);
        let b = mix(self.accent_alt, Color::WHITE, lighten);
        Background::Gradient(Gradient::Linear(Linear::new(Radians(angle_deg.to_radians())).add_stop(0.0, a).add_stop(1.0, b)))
    }

    fn vertical(&self, top: Color, bottom: Color) -> Background {
        Background::Gradient(Gradient::Linear(Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top).add_stop(1.0, bottom)))
    }

    // ---- surfaces ---------------------------------------------------------------

    pub fn window(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style { background: Some(self.bg.into()), text_color: Some(self.text), ..Default::default() }
    }

    pub fn sidebar(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(mix(self.bg, self.surface, if self.dark { 0.55 } else { 0.4 }).into()),
            ..Default::default()
        }
    }

    /// The main card surface: a faint top light, a hairline and a soft shadow.
    pub fn card(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.vertical(mix(self.surface, self.text, if self.dark { 0.022 } else { 0.0 }), self.surface)),
            border: Border { color: self.hairline(), width: 1.0, radius: self.r_lg().into() },
            shadow: self.shadow(1.0, 3.0, 0.22),
            ..Default::default()
        }
    }

    /// A flat inner panel inside a card.
    pub fn well(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(mix(self.surface, if self.dark { Color::BLACK } else { self.bg }, if self.dark { 0.22 } else { 0.6 }).into()),
            border: Border { color: self.hairline(), width: 1.0, radius: self.radius.into() },
            ..Default::default()
        }
    }

    pub fn raised(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.raised.into()),
            border: Border { color: self.hairline(), width: 1.0, radius: self.radius.into() },
            ..Default::default()
        }
    }

    /// The fill of floating panels.
    pub fn popover_bg(&self) -> Color {
        mix(self.raised, self.text, 0.02)
    }

    /// Floating panels: menus, popovers.
    pub fn popover(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.popover_bg().into()),
            border: Border { color: Color { a: self.hairline().a * 1.6, ..self.hairline() }, width: 1.0, radius: self.radius.into() },
            shadow: self.shadow(12.0, 32.0, 0.45),
            text_color: Some(self.text),
            ..Default::default()
        }
    }

    /// Card tinted with a status colour (recording, buffering).
    pub fn highlight(self, color: Color) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(self.vertical(mix(self.surface, color, 0.10), mix(self.surface, color, 0.03))),
            border: Border { color: Color { a: 0.30, ..color }, width: 1.0, radius: self.r_lg().into() },
            shadow: self.fx(Shadow { color: Color { a: 0.18, ..color }, offset: Vector::new(0.0, 6.0), blur_radius: 24.0 }),
            ..Default::default()
        }
    }

    pub fn fill(self, color: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style { background: Some(color.into()), border: Border { radius: radius.into(), ..Default::default() }, ..Default::default() }
    }

    /// Small rounded label, e.g. "PRE-RELEASE" or a duration on a thumbnail.
    pub fn badge(self, color: Color) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(Color { a: 0.14, ..color }.into()),
            border: Border { color: Color { a: 0.28, ..color }, width: 1.0, radius: 999.0.into() },
            text_color: Some(color),
            ..Default::default()
        }
    }

    /// Dark translucent chip that sits on top of thumbnails.
    pub fn scrim_badge(self) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(Color { a: self.alpha(0.62), ..Color::BLACK }.into()),
            border: Border { radius: self.r_sm().into(), ..Default::default() },
            text_color: Some(Color::WHITE),
            ..Default::default()
        }
    }

    /// Black frame behind previews and thumbnails.
    pub fn media(self, radius: f32) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(mix(self.bg, Color::BLACK, 0.5).into()),
            border: Border { color: self.hairline(), width: 1.0, radius: radius.into() },
            ..Default::default()
        }
    }

    pub fn toast(self, alpha: f32) -> impl Fn(&Theme) -> container::Style {
        move |_| container::Style {
            background: Some(Color { a: alpha, ..mix(self.raised, self.text, 0.02) }.into()),
            text_color: Some(Color { a: alpha, ..self.text }),
            border: Border { color: Color { a: self.hairline().a * 1.6 * alpha, ..self.hairline() }, width: 1.0, radius: self.r_lg().into() },
            shadow: self.fx(Shadow { color: Color { a: 0.4 * alpha, ..Color::BLACK }, offset: Vector::new(0.0, 10.0), blur_radius: 30.0 }),
            ..Default::default()
        }
    }

    // ---- text -------------------------------------------------------------------

    pub fn muted_text(self) -> impl Fn(&Theme) -> text::Style {
        move |_| text::Style { color: Some(self.muted) }
    }

    pub fn faint_text(self) -> impl Fn(&Theme) -> text::Style {
        move |_| text::Style { color: Some(Color { a: 0.7, ..self.muted }) }
    }

    /// For what is turned off.
    pub fn faint(self) -> Color {
        Color { a: 0.45, ..self.muted }
    }

    pub fn colored(color: Color) -> impl Fn(&Theme) -> text::Style {
        move |_| text::Style { color: Some(color) }
    }

    // ---- animated buttons (Pressable) ------------------------------------------------

    fn ibase(&self, bg: Option<Background>, fg: Color, border: Border, shadow: Shadow) -> button::Style {
        button::Style { background: bg, text_color: fg, border, shadow: self.fx(shadow), snap: true }
    }

    /// The one main action on a screen: accent gradient with a soft glow.
    pub fn primary_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            if i.disabled {
                return self.ibase(Some(Color { a: 0.35, ..self.accent }.into()), Color { a: 0.7, ..self.on_accent }, self.rb(self.radius), Shadow::default());
            }
            let lift = 0.08 * i.hover - 0.10 * i.press;
            let bg = if lift >= 0.0 { self.accent_gradient(135.0, lift) } else { self.accent_gradient_dark(-lift) };
            let glow = Shadow { color: Color { a: 0.22 + 0.18 * i.hover, ..self.accent }, offset: Vector::new(0.0, 4.0 - 2.0 * i.press), blur_radius: 14.0 + 6.0 * i.hover };
            self.ibase(Some(bg), self.on_accent, Border { color: Color { a: 0.18, ..Color::WHITE }, width: 1.0, radius: self.radius.into() }, glow)
        }
    }

    fn accent_gradient_dark(&self, t: f32) -> Background {
        let a = mix(self.accent, Color::BLACK, t);
        let b = mix(self.accent_alt, Color::BLACK, t);
        Background::Gradient(Gradient::Linear(Linear::new(Radians(135f32.to_radians())).add_stop(0.0, a).add_stop(1.0, b)))
    }

    fn rb(&self, r: f32) -> Border {
        Border { radius: r.into(), ..Border::default() }
    }

    /// Recording / destructive action.
    pub fn danger_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let bg = mix(mix(self.recording, Color::WHITE, 0.08 * i.hover), Color::BLACK, 0.12 * i.press);
            let glow = Shadow { color: Color { a: 0.25 + 0.15 * i.hover, ..self.recording }, offset: Vector::new(0.0, 4.0), blur_radius: 14.0 + 6.0 * i.hover };
            self.ibase(Some(bg.into()), Color::WHITE, Border { color: Color { a: 0.18, ..Color::WHITE }, width: 1.0, radius: self.radius.into() }, glow)
        }
    }

    /// Second-tier actions: raised neutral surface with a hairline.
    pub fn secondary_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let base = mix(self.raised, self.text, 0.015);
            let bg = mix(mix(base, self.text, 0.06 * i.hover), self.text, 0.05 * i.press);
            let fg = if i.disabled { Color { a: 0.45, ..self.muted } } else { self.text };
            let border = Border { color: Color { a: self.hairline().a * (1.4 + 0.6 * i.hover), ..self.hairline() }, width: 1.0, radius: self.radius.into() };
            self.ibase(Some(bg.into()), fg, border, self.shadow(1.0, 2.0, 0.18))
        }
    }

    /// Tertiary: no surface until hovered.
    pub fn ghost_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let a = 0.06 * i.hover + 0.05 * i.press;
            let fg = if i.disabled { Color { a: 0.4, ..self.muted } } else { mix(self.muted, self.text, i.hover.max(i.selected)) };
            self.ibase((a > 0.001).then(|| self.wash(a).into()), fg, self.rb(self.r_sm()), Shadow::default())
        }
    }

    /// Ghost button that keeps full text colour (toolbars).
    pub fn quiet_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let a = 0.07 * i.hover + 0.05 * i.press;
            let fg = if i.disabled { Color { a: 0.4, ..self.muted } } else { self.text };
            self.ibase((a > 0.001).then(|| self.wash(a).into()), fg, self.rb(self.r_sm()), Shadow::default())
        }
    }

    /// Sidebar and sub-navigation rows. The selection pill is drawn by a
    /// sliding `Pill` underneath, so this only handles hover and text.
    pub fn nav_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let a = 0.05 * i.hover * (1.0 - i.selected);
            let fg = mix(self.muted, self.text, i.selected.max(i.hover * 0.8));
            self.ibase((a > 0.001).then(|| self.wash(a).into()), fg, self.rb(self.radius), Shadow::default())
        }
    }

    /// Option inside a segmented control; the pill underneath shows selection.
    pub fn segment_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let fg = mix(self.muted, self.text, i.selected.max(i.hover * 0.7));
            self.ibase(None, fg, self.rb(self.radius), Shadow::default())
        }
    }

    /// Filter chips and tag-like toggles.
    pub fn chip_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let sel = i.selected;
            let bg = mix(self.wash(0.04 * i.hover), Color { a: 0.16, ..self.accent }, sel);
            let border = Border {
                color: mix(Color { a: self.hairline().a * 1.5, ..self.hairline() }, Color { a: 0.5, ..self.accent }, sel),
                width: 1.0,
                radius: 999.0.into(),
            };
            let fg = mix(mix(self.muted, self.text, i.hover), self.text, sel);
            self.ibase(Some(bg.into()), fg, border, Shadow::default())
        }
    }

    /// Selectable card (theme cards, library items).
    pub fn tile_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let bg = mix(self.surface, self.text, 0.03 * i.hover);
            let border = Border {
                color: mix(Color { a: self.hairline().a * (1.0 + i.hover), ..self.hairline() }, self.accent, i.selected),
                width: 1.0 + i.selected,
                radius: self.r_lg().into(),
            };
            let s = self.shadow(2.0 + 6.0 * i.hover, 6.0 + 14.0 * i.hover, 0.18 + 0.12 * i.hover);
            self.ibase(Some(bg.into()), self.text, border, s)
        }
    }

    /// The main action as a big pill (Home's Save button).
    pub fn primary_pill_i(self) -> impl Fn(Interaction) -> button::Style {
        let primary = self.primary_i();
        move |i| {
            let mut s = primary(i);
            s.border.radius = 999.0.into();
            s
        }
    }

    /// A round icon button on a raised surface.
    pub fn round_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let base = mix(self.raised, self.text, 0.02);
            let bg = mix(mix(base, self.text, 0.07 * i.hover), self.text, 0.05 * i.press);
            let fg = if i.disabled { Color { a: 0.45, ..self.muted } } else { self.text };
            let border = Border { color: Color { a: self.hairline().a * (1.3 + 0.7 * i.hover), ..self.hairline() }, width: 1.0, radius: 999.0.into() };
            self.ibase(Some(bg.into()), fg, border, self.shadow(1.0 + 2.0 * i.hover, 2.0 + 6.0 * i.hover, 0.18))
        }
    }

    /// A clickable picture: brightens a touch on hover.
    pub fn media_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let border = Border { color: Color { a: 0.25 * i.hover, ..Color::WHITE }, width: 1.0, radius: self.radius.into() };
            self.ibase(None, self.text, border, Shadow::default())
        }
    }

    /// A status tile: tinted with its colour while on.
    pub fn status_tile_i(self, tint: Color) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let base = mix(self.surface, self.text, 0.025 * i.hover);
            let bg = mix(base, mix(self.surface, tint, if self.dark { 0.20 } else { 0.14 }), i.selected);
            let border = Border {
                color: mix(Color { a: self.hairline().a * (1.0 + i.hover), ..self.hairline() }, Color { a: 0.45, ..tint }, i.selected),
                width: 1.0,
                radius: self.r_lg().into(),
            };
            let s = self.shadow(1.0 + 4.0 * i.hover, 4.0 + 10.0 * i.hover, 0.14 + 0.1 * i.hover);
            self.ibase(Some(bg.into()), self.text, border, s)
        }
    }

    /// List rows.
    pub fn row_i(self) -> impl Fn(Interaction) -> button::Style {
        move |i| {
            let a = 0.045 * i.hover + 0.08 * i.selected;
            let bg = if i.selected > 0.0 { Some(mix(self.wash(a), Color { a: 0.10, ..self.accent }, i.selected).into()) } else { (a > 0.001).then(|| self.wash(a).into()) };
            self.ibase(bg, self.text, self.rb(self.radius), Shadow::default())
        }
    }

    // ---- classic button styles (still used by a few iced widgets) -------------------

    pub fn swatch(self, color: Color, selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| button::Style {
            background: Some(color.into()),
            text_color: self.text,
            border: Border {
                color: if selected { self.text } else if status == button::Status::Hovered { self.muted } else { Color { a: 0.15, ..Color::WHITE } },
                width: if selected { 2.0 } else { 1.0 },
                radius: 999.0.into(),
            },
            shadow: if selected { Shadow { color: Color { a: 0.5, ..color }, offset: Vector::ZERO, blur_radius: 10.0 } } else { Shadow::default() },
            snap: true,
        }
    }

    // ---- inputs ---------------------------------------------------------------------

    /// [`Self::input`] for fields of several lines.
    pub fn area_input(self) -> impl Fn(&Theme, iced::widget::text_editor::Status) -> iced::widget::text_editor::Style {
        use iced::widget::text_editor::{Status, Style};
        move |theme, status| {
            let s = self.input()(
                theme,
                match status {
                    Status::Focused { is_hovered } => text_input::Status::Focused { is_hovered },
                    Status::Hovered => text_input::Status::Hovered,
                    Status::Active | Status::Disabled => text_input::Status::Active,
                },
            );
            Style { background: s.background, border: s.border, placeholder: s.placeholder, value: s.value, selection: s.selection }
        }
    }

    pub fn input(self) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
        move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            let hovered = matches!(status, text_input::Status::Hovered | text_input::Status::Focused { is_hovered: true });
            let border_color = if focused {
                Color { a: 0.75, ..self.accent }
            } else if hovered {
                Color { a: self.hairline().a * 2.6, ..self.hairline() }
            } else {
                Color { a: self.hairline().a * 1.6, ..self.hairline() }
            };
            text_input::Style {
                background: mix(self.surface, if self.dark { Color::BLACK } else { Color::WHITE }, if self.dark { 0.25 } else { 0.6 }).into(),
                border: Border { color: border_color, width: 1.0, radius: self.radius.into() },
                icon: self.muted,
                placeholder: Color { a: 0.65, ..self.muted },
                value: self.text,
                selection: Color { a: 0.35, ..self.accent },
            }
        }
    }

    pub fn slider(self) -> impl Fn(&Theme, slider::Status) -> slider::Style {
        move |_, status| {
            let active = !matches!(status, slider::Status::Active);
            slider::Style {
                rail: slider::Rail {
                    backgrounds: (self.accent_gradient(90.0, 0.0), self.wash(0.12).into()),
                    width: 4.0,
                    border: Border { radius: 2.0.into(), ..Border::default() },
                },
                handle: slider::Handle {
                    shape: slider::HandleShape::Circle { radius: if active { 8.0 } else { 7.0 } },
                    background: Color::WHITE.into(),
                    border_width: if active { 3.0 } else { 2.0 },
                    border_color: self.accent,
                },
            }
        }
    }

    /// Every scrollbar: a thin line, easier to grab than it looks. It floats
    /// over what it scrolls, which leaves [`Self::SCROLL_ROOM`] free for it.
    pub fn scrollbar() -> scrollable::Scrollbar {
        scrollable::Scrollbar::new().width(8).scroller_width(3).margin(1)
    }

    /// Kept free beside (or under) content that scrolls inside a card.
    pub const SCROLL_ROOM: f32 = 12.0;

    /// A page's space on the right. The page scrolls in it too, so its
    /// scrollbar is at the window's edge, away from the content.
    pub fn gutter(&self) -> f32 {
        self.sp(3.5).max(Self::SCROLL_ROOM)
    }

    /// A page that scrolls: `content` gets the gutter, the window's edge the
    /// scrollbar.
    pub fn page<'a, M: 'a>(self, content: impl Into<iced::Element<'a, M>>) -> scrollable::Scrollable<'a, M> {
        scrollable(container(content).padding(iced::Padding { right: self.gutter(), ..Default::default() }).width(iced::Length::Fill))
            .direction(scrollable::Direction::Vertical(Self::scrollbar()))
            .style(self.scroll())
            .width(iced::Length::Fill)
    }

    pub fn scroll(self) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style {
        move |_, status| {
            // Faint until the pointer is over the page, clear on the bar.
            let shade = match status {
                scrollable::Status::Active { .. } => 0.08,
                scrollable::Status::Hovered { is_horizontal_scrollbar_hovered: h, is_vertical_scrollbar_hovered: v, .. } => {
                    if h || v { 0.36 } else { 0.16 }
                }
                scrollable::Status::Dragged { .. } => 0.46,
            };
            let rail = scrollable::Rail {
                background: None,
                border: Border::default(),
                scroller: scrollable::Scroller { background: self.wash(shade).into(), border: Border { radius: 999.0.into(), ..Border::default() } },
            };
            scrollable::Style {
                container: container::Style::default(),
                vertical_rail: rail,
                horizontal_rail: rail,
                gap: None,
                auto_scroll: scrollable::AutoScroll {
                    background: self.raised.into(),
                    border: Border { radius: 999.0.into(), ..Border::default() },
                    shadow: Shadow::default(),
                    icon: self.text,
                },
            }
        }
    }
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a + (b.a - a.a) * t }
}

#[allow(dead_code)]
pub fn radius(r: f32) -> Radius {
    r.into()
}
