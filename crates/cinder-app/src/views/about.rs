//! About: the brand, the exact build, and credits.

use super::{badge, brand_glyph, button, card, card_titled, rows, El, Kind, Size};
use crate::app::{Cinder, Message};
use crate::icons::Icon;
use crate::style::{Skin, Type};
use cinder_core::Config;
use iced::font::Weight;
use iced::widget::{column, container, row, scrollable, space, svg, text, Row};
use iced::{Alignment, Color, Length};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_HASH: &str = env!("CINDER_GIT_HASH");
pub const BUILD_DATE: &str = env!("CINDER_BUILD_DATE");

/// True for alpha, beta and rc builds.
pub fn is_prerelease() -> bool {
    VERSION.contains('-')
}

/// "Beta 1" from "1.1.0-beta.1".
pub fn channel() -> Option<String> {
    let pre = VERSION.split_once('-')?.1;
    let (name, n) = pre.split_once('.').unwrap_or((pre, ""));
    let mut name = name.to_string();
    if let Some(f) = name.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    Some(if n.is_empty() { name } else { format!("{name} {n}") })
}

pub fn view(app: &Cinder) -> El<'_> {
    let skin = app.skin;
    static WORDMARK: std::sync::LazyLock<svg::Handle> =
        std::sync::LazyLock::new(|| svg::Handle::from_memory(include_bytes!("../../../../assets/brand/capture-wordmark.svg").as_slice()));

    let mut version_row = Row::new().spacing(8).align_y(Alignment::Center).push(
        container(text(format!("Version {VERSION}")).size(skin.type_size(Type::Label)).font(skin.mono())).padding([4, 10]).style(skin.badge(skin.muted)),
    );
    if is_prerelease() {
        version_row = version_row.push(badge(skin, &format!("PRE-RELEASE · {}", channel().unwrap_or_default().to_uppercase()), skin.warning));
    }

    let hero = card(
        skin,
        row![
            container(brand_glyph(112.0)).padding(skin.sp(1.0)),
            column![
                text("Cinder").size(44.0).font(skin.weight(Weight::Semibold)).line_height(1.0),
                svg(WORDMARK.clone()).height(13.0).width(13.0 * 653.0 / 74.0).style(Skin::icon_tint(Color { a: 0.8, ..skin.muted })),
                space::vertical().height(skin.sp(1.0)),
                text("Instant replays, recordings, screenshots and quick edits for Linux.").size(skin.type_size(Type::Body)).style(skin.muted_text()),
                version_row,
            ]
            .spacing(skin.sp(1.0))
            .width(Length::Fill),
        ]
        .spacing(skin.sp(4.0))
        .align_y(Alignment::Center),
    );

    let s = &app.status;
    let kv = |k: &'static str, v: String| -> El<'_> {
        row![text(k).size(skin.type_size(Type::Label)).style(skin.muted_text()).width(170), text(v).size(skin.type_size(Type::Label)).font(skin.mono())].spacing(12).into()
    };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into());
    let session = if std::env::var_os("WAYLAND_DISPLAY").is_some() { "Wayland" } else { "X11" };
    let build = card_titled(
        skin,
        "This build",
        Some(button(skin, Kind::Ghost, Some(Icon::Download), "Copy", Some(Message::CopyBuildInfo), Size::Sm)),
        rows(
            skin,
            vec![
                kv("Version", VERSION.into()),
                kv("Channel", channel().map(|c| format!("{c} (pre-release)")).unwrap_or_else(|| "Stable".into())),
                kv("Commit", GIT_HASH.into()),
                kv("Built", BUILD_DATE.into()),
                kv("Capture", if s.backend.is_empty() { "starting".into() } else { s.backend.to_string() }),
                kv("Encoder", if s.encoder.is_empty() { "chosen when capture starts".into() } else { s.encoder.clone() }),
                kv("Desktop", format!("{desktop} on {session}")),
            ],
        ),
    );

    let links = card_titled(
        skin,
        "Files",
        None,
        row![
            button(skin, Kind::Secondary, Some(Icon::FolderOpen), "Settings folder", Some(Message::OpenPath(Config::config_dir())), Size::Md),
            button(skin, Kind::Secondary, Some(Icon::HardDrive), "Library database", Some(Message::OpenPath(Config::data_dir())), Size::Md),
            button(skin, Kind::Secondary, Some(Icon::Film), "Clips", Some(Message::OpenPath(app.config.storage.clips_dir.clone())), Size::Md),
        ]
        .spacing(8),
    );

    let credit = |name: &'static str, what: &'static str, licence: &'static str| -> El<'_> {
        row![
            column![text(name).size(skin.type_size(Type::Label)).font(skin.weight(Weight::Medium)), text(what).size(skin.type_size(Type::Caption)).style(skin.muted_text())].spacing(2).width(Length::Fill),
            badge(skin, licence, skin.muted),
        ]
        .align_y(Alignment::Center)
        .into()
    };
    let credits = card_titled(
        skin,
        "Built with",
        None,
        rows(
            skin,
            vec![
                credit("Iced", "GPU-accelerated interface toolkit", "MIT"),
                credit("FFmpeg", "Encoding, muxing and conversion", "LGPL"),
                credit("PipeWire", "Screen and audio capture", "MIT"),
                credit("Geist and Geist Mono", "Typefaces by Vercel", "OFL 1.1"),
                credit("Lucide", "Interface icons", "ISC"),
                credit("RNNoise (nnnoiseless)", "Microphone noise suppression", "BSD"),
            ],
        ),
    );

    scrollable(column![hero, row![column![build, links].spacing(skin.sp(2.0)).width(Length::FillPortion(1)), container(credits).width(Length::FillPortion(1))].spacing(skin.sp(2.0))].spacing(skin.sp(2.0)).max_width(1100).padding(iced::Padding { right: 14.0, ..Default::default() }))
        .style(skin.scroll())
        .height(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn channel_names() {
        assert!(super::VERSION.starts_with("1.1.0"));
        if super::is_prerelease() {
            assert!(super::channel().is_some());
        }
    }
}
