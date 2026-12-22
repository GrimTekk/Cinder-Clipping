//! Audio level meters: a smooth bar on a decibel scale (so quiet sounds
//! still move it, like a mixing desk's), a gradient that warms towards
//! clipping, a peak-hold tick, and, for the microphone, the noise-gate
//! threshold with everything under it shaded as "gated".
//!
//! Drawn as vector shapes on a canvas, so it stays sharp at any display
//! scale and follows every theme's colours.

use super::El;
use crate::app::Message;
use crate::style::{mix, Skin, Type};
use iced::font::Weight;
use iced::mouse;
use iced::widget::canvas::{self, gradient, Canvas, Fill, Frame, Geometry, Path};
use iced::widget::{row, text};
use iced::{Alignment, Color, Length, Point, Rectangle, Renderer, Size, Theme};

/// Bottom of the scale.
pub const FLOOR_DB: f32 = -60.0;

pub fn to_db(level: f32) -> f32 {
    if level <= 1e-6 { f32::NEG_INFINITY } else { 20.0 * level.log10() }
}

/// 0.0 (silence, -60 dB) to 1.0 (full scale) along the bar.
pub fn bar_fraction(level: f32) -> f32 {
    ((to_db(level) - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// The dB value at a point along the bar (−∞ at the bottom).
pub fn fraction_to_db(f: f32) -> f32 {
    if f <= 0.0 { f32::NEG_INFINITY } else { FLOOR_DB + f * -FLOOR_DB }
}

struct Bar {
    skin: Skin,
    /// Bar position, 0..1 (already smoothed).
    level: f32,
    /// Peak-hold tick position, 0..1.
    peak: f32,
    enabled: bool,
    /// Noise gate threshold, 0..1 along the bar.
    threshold: Option<f32>,
}

impl canvas::Program<Message> for Bar {
    type State = ();

    fn draw(&self, _state: &(), renderer: &Renderer, _theme: &Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry> {
        let skin = self.skin;
        let mut f = Frame::new(renderer, bounds.size());
        let (w, h) = (bounds.width, bounds.height);
        let r = h / 2.0;
        let track = Path::rounded_rectangle(Point::ORIGIN, Size::new(w, h), r.into());
        f.fill(&track, skin.wash(if skin.dark { 0.075 } else { 0.09 }));

        // Faint reference ticks at -48, -24, -12 and -6 dB.
        for db in [-48.0f32, -24.0, -12.0, -6.0] {
            let x = ((db - FLOOR_DB) / -FLOOR_DB * w).round();
            f.fill_rectangle(Point::new(x, h * 0.25), Size::new(1.0, h * 0.5), skin.wash(0.10));
        }

        if self.enabled {
            let frac = self.level;
            if frac > 0.003 {
                // One gradient across the whole track, so a colour always
                // means the same loudness: accent, then warm, then red.
                let grad = gradient::Linear::new(Point::ORIGIN, Point::new(w, 0.0))
                    .add_stop(0.0, mix(skin.accent, skin.accent_alt, 0.15))
                    .add_stop(0.62, skin.accent_alt)
                    .add_stop(0.84, skin.warning)
                    .add_stop(1.0, skin.recording);
                let fw = (frac * w).max(h);
                f.fill(&Path::rounded_rectangle(Point::ORIGIN, Size::new(fw, h), r.into()), Fill::from(grad));
            }
            let pf = self.peak;
            if pf > 0.01 {
                let x = (pf * w - 2.0).clamp(0.0, w - 2.0).round();
                let hot = pf > 0.95;
                f.fill(&Path::rounded_rectangle(Point::new(x, 1.0), Size::new(2.0, h - 2.0), 1.0.into()), if hot { skin.recording } else { skin.text });
            }
        }

        if let Some(th) = self.threshold {
            let x = (th * w).round();
            // Shade the gated part, then mark the threshold.
            f.fill(&Path::rounded_rectangle(Point::ORIGIN, Size::new(x.max(0.0), h), r.into()), Color { a: if skin.dark { 0.38 } else { 0.22 }, ..skin.bg });
            f.fill(&Path::rounded_rectangle(Point::new((x - 1.0).max(0.0), -2.0), Size::new(2.0, h + 4.0), 1.0.into()), skin.warning);
        }
        vec![f.into_geometry()]
    }
}

/// The number beside a bar. A meter that has heard nothing yet is silent,
/// not at full scale.
fn shown_db(m: &crate::app::Meter) -> f32 {
    if m.level <= 0.0 && m.peak <= 0.0 { f32::NEG_INFINITY } else { m.readout_db }
}

/// A labelled meter row: name, bar, and the level in dB.
pub fn meter<'a>(skin: Skin, label: impl Into<String>, m: &crate::app::Meter, enabled: bool, threshold_db: Option<f32>) -> El<'a> {
    let threshold = threshold_db.map(|db| ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0));
    let bar = Canvas::new(Bar { skin, level: m.level.clamp(0.0, 1.0), peak: m.peak.clamp(m.level, 1.0), enabled, threshold }).width(Length::Fill).height(10);
    let db = shown_db(m);
    let readout = if !enabled {
        "off".to_string()
    } else if !db.is_finite() || db < FLOOR_DB + 0.5 {
        "−∞".to_string()
    } else {
        format!("{:.0}", db.min(0.0)).replace('-', "−")
    };
    // Below the gate: the readout says so in the warning colour.
    let gated = threshold.is_some_and(|t| enabled && m.level < t && m.level > 0.05);
    row![
        text(label.into())
            .size(skin.type_size(Type::Caption))
            .font(skin.weight(Weight::Medium))
            .wrapping(iced::widget::text::Wrapping::None)
            .width(96)
            .style(Skin::colored(if enabled { skin.muted } else { Color { a: 0.7, ..skin.muted } })),
        bar,
        text(readout)
            .size(skin.type_size(Type::Caption))
            .font(skin.mono())
            .width(44)
            .align_x(Alignment::End)
            .style(Skin::colored(if gated { skin.warning } else if m.peak > 0.985 { skin.recording } else { Color { a: 0.7, ..skin.muted } })),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

/// Just the bar and its dB readout, for rows that name the track themselves.
pub fn compact<'a>(skin: Skin, m: &crate::app::Meter, enabled: bool) -> El<'a> {
    let bar = Canvas::new(Bar { skin, level: m.level.clamp(0.0, 1.0), peak: m.peak.clamp(m.level, 1.0), enabled, threshold: None }).width(Length::Fill).height(8);
    let db = shown_db(m);
    let readout = if !enabled {
        "off".to_string()
    } else if !db.is_finite() || db < FLOOR_DB + 0.5 {
        "−∞".to_string()
    } else {
        format!("{:.0}", db.min(0.0)).replace('-', "−")
    };
    row![bar, text(readout).size(skin.type_size(Type::Caption)).font(skin.mono()).width(36).align_x(Alignment::End).style(Skin::colored(Color { a: 0.7, ..skin.muted }))]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decibel_scale() {
        assert_eq!(bar_fraction(0.0), 0.0);
        assert!((bar_fraction(1.0) - 1.0).abs() < 1e-6);
        // -6 dB (half amplitude) sits at 90% of the bar, -30 dB in the middle.
        assert!((bar_fraction(0.5) - 0.9).abs() < 0.01);
        assert!((bar_fraction(10f32.powf(-30.0 / 20.0)) - 0.5).abs() < 1e-4);
        assert!((fraction_to_db(0.5) + 30.0).abs() < 1e-4);
    }
}
