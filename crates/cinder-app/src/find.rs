//! Finding a setting by its name, or by what one might call it, and going
//! to it: its page opens (its Advanced too), scrolls there and lights it up.

use crate::app::{Drawer, Message, SettingsPage};
use iced::advanced::widget::{operation, Id, Operation};
use iced::{Rectangle, Task, Vector};

/// The search box.
pub const INPUT: &str = "settings-search";
/// The page that scrolls.
pub const PAGE: &str = "settings-page";
/// The setting that is lit up (see `transitions::spot`).
pub const SPOT: &str = "settings-spot";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Settings(SettingsPage),
    Audio,
}

impl Place {
    pub fn label(self) -> &'static str {
        match self {
            Place::Settings(p) => p.label(),
            Place::Audio => "Audio",
        }
    }

    /// Its Advanced section.
    pub fn drawer(self) -> Drawer {
        match self {
            Place::Settings(SettingsPage::General) => Drawer::General,
            Place::Settings(SettingsPage::Capture) => Drawer::Capture,
            Place::Settings(SettingsPage::Hotkeys) => Drawer::Hotkeys,
            Place::Settings(SettingsPage::Storage) => Drawer::Storage,
            // (Overlay has none.)
            Place::Settings(SettingsPage::Games | SettingsPage::Overlay) => Drawer::Games,
            Place::Settings(SettingsPage::Appearance) => Drawer::Appearance,
            Place::Audio => Drawer::Audio,
        }
    }
}

pub struct Entry {
    pub place: Place,
    /// In the page's Advanced.
    pub advanced: bool,
    /// Its name on the page, letter for letter.
    pub label: &'static str,
    /// Other words for it.
    pub words: &'static str,
}

const fn e(page: SettingsPage, label: &'static str, words: &'static str) -> Entry {
    Entry { place: Place::Settings(page), advanced: false, label, words }
}

const fn adv(page: SettingsPage, label: &'static str, words: &'static str) -> Entry {
    Entry { place: Place::Settings(page), advanced: true, label, words }
}

use SettingsPage::{Appearance, Capture, Games, General, Hotkeys, Overlay, Storage};

/// Every setting. A test sees to it that each is where this says.
pub const INDEX: &[Entry] = &[
    e(General, "Start when you log in", "autostart boot startup launch login"),
    e(General, "Start hidden in the tray", "minimized background startup"),
    e(General, "Closing the window", "close exit minimize tray quit ask"),
    e(General, "Quit Cinder", "exit stop close"),
    e(General, "Play a sound", "chime audio feedback saved beep"),
    e(General, "Sound volume", "chime loud quiet feedback"),
    e(General, "Desktop notifications", "popup toast alert message notify"),
    e(General, "Check for updates", "version upgrade new release"),
    adv(General, "Sound file", "custom chime ogg wav mp3"),
    adv(General, "First-run setup", "reset wizard onboarding defaults restart"),
    adv(General, "Tray menu", "icon quick actions system tray"),
    adv(General, "Control socket", "cinder-ctl command line cli ipc script"),
    e(Capture, "Quality preset", "resolution fps frame rate bitrate 1080p 1440p 4k 720p custom sliders video"),
    e(Capture, "Screen", "monitor display source share"),
    e(Capture, "Replay buffer", "instant replay on off background"),
    e(Capture, "Buffer length", "seconds minutes duration how long"),
    e(Capture, "Clip length", "seconds duration save how long"),
    e(Capture, "Never record these apps", "blacklist blocklist block hide private password privacy exclude"),
    e(Capture, "Only capture games", "desktop privacy focus"),
    adv(Capture, "Clear the buffer after saving", "repeat overlap duplicate"),
    adv(Capture, "Memory limit", "ram usage"),
    adv(Capture, "Spill to disk", "ram storage long buffer"),
    adv(Capture, "Include the buffer in recordings", "before pre-record"),
    adv(Capture, "Container", "mkv mp4 format file type"),
    adv(Capture, "Also save an MP4 copy", "convert remux format"),
    adv(Capture, "Screenshot format", "png webp jpg image"),
    adv(Capture, "Copy screenshots to the clipboard", "paste image"),
    adv(Capture, "Capture method", "gpu dma-buf copy frames black glitch"),
    adv(Capture, "Resolution", "size width height 1080p 1440p 4k"),
    adv(Capture, "Frame rate", "fps hz"),
    adv(Capture, "Encoder", "nvenc vaapi amd nvidia intel cpu gpu software x264"),
    adv(Capture, "Codec", "h264 h265 hevc av1"),
    adv(Capture, "Encoder preset", "speed veryfast p5"),
    adv(Capture, "Rate control", "bitrate cbr vbr cqp crf quality"),
    adv(Capture, "Keyframe interval (seconds)", "gop"),
    adv(Capture, "B-frames", "frames"),
    adv(Capture, "Bit depth", "10-bit 8-bit colour color"),
    adv(Capture, "Colour range", "color full limited"),
    adv(Capture, "Colour space", "color bt.709 bt.2020"),
    adv(Capture, "HDR", "high dynamic range hdr10 colour color"),
    adv(Capture, "HDR peak brightness (nits)", "luminance"),
    adv(Capture, "Audio bitrate per track (kbps)", "sound quality"),
    adv(Capture, "Extra FFmpeg options", "encoder arguments"),
    e(Hotkeys, "Save clip", "shortcut key bind hotkey clip"),
    e(Hotkeys, "Start / stop recording", "shortcut key bind hotkey session"),
    e(Hotkeys, "Pause / resume recording", "shortcut key bind hotkey"),
    e(Hotkeys, "Screenshot", "shortcut key bind hotkey picture"),
    e(Hotkeys, "Screenshot a region", "shortcut key bind hotkey area crop"),
    e(Hotkeys, "Mute / unmute mic", "shortcut key bind hotkey microphone"),
    e(Hotkeys, "Extra clip keys", "shortcut shorter 15 30 seconds"),
    adv(Hotkeys, "Method", "portal x11 evdev wayland global shortcuts not working"),
    adv(Hotkeys, "Desktop keybinds", "hyprland cinder-ctl command compositor"),
    e(Storage, "Space used", "disk size drive free"),
    e(Storage, "Clips", "folder location path directory save"),
    e(Storage, "Sessions and recordings", "folder location path directory save"),
    e(Storage, "Screenshots", "folder location path directory save"),
    e(Storage, "A folder for each game", "sort organise organize"),
    e(Storage, "Discord copy size", "share limit upload nitro mb compress"),
    adv(Storage, "File names", "template naming rename pattern"),
    adv(Storage, "Limit total storage", "cleanup delete old disk"),
    adv(Storage, "Storage limit", "cleanup gb disk space"),
    adv(Storage, "Remove sessions after", "cleanup delete old days"),
    adv(Storage, "Remove clips after", "cleanup delete old days"),
    adv(Storage, "Delete buffer files on exit", "cleanup temporary"),
    adv(Storage, "Move to trash instead of deleting", "cleanup recycle bin restore"),
    e(Games, "Know which game is running", "detect detection recognise recognize"),
    e(Games, "When a game starts", "auto record session automatic"),
    e(Games, "Your games and rules", "add game custom detect"),
    e(Games, "Excluded apps", "blacklist exclude ignore not a game wrong"),
    adv(Games, "Recognise installed games", "steam proton wine lutris heroic flatpak detect recognize"),
    e(Overlay, "Note keys and clicks", "keyboard mouse keystroke input display overlay"),
    e(Overlay, "Layout", "keyboard mouse overlay position move"),
    e(Appearance, "Theme", "dark light color colour look"),
    e(Appearance, "Accent colour", "color highlight"),
    e(Appearance, "Text size", "font bigger scale zoom"),
    e(Appearance, "Density", "compact comfy spacing"),
    e(Appearance, "Reduce motion", "animation accessibility"),
    adv(Appearance, "Corner radius", "round rounded"),
    adv(Appearance, "Border strength", "outline"),
    adv(Appearance, "Animation speed", "fast slow motion"),
    adv(Appearance, "Reduced effects", "shadow transparency slow performance"),
    adv(Appearance, "Sidebar position", "left right"),
    adv(Appearance, "Notification position", "toast corner"),
    adv(Appearance, "Theme files", "custom toml folder"),
    Entry { place: Place::Audio, advanced: false, label: "Tracks", words: "discord spotify app separate sound game master" },
    Entry { place: Place::Audio, advanced: false, label: "Input device", words: "microphone mic" },
    Entry { place: Place::Audio, advanced: false, label: "Volume", words: "microphone mic gain loud quiet boost" },
    Entry { place: Place::Audio, advanced: false, label: "Noise suppression", words: "microphone mic fan keyboard rnnoise" },
    Entry { place: Place::Audio, advanced: true, label: "Mono", words: "microphone mic one side stereo" },
    Entry { place: Place::Audio, advanced: true, label: "Noise gate", words: "microphone mic threshold silence" },
    Entry { place: Place::Audio, advanced: true, label: "Desktop and mic balance", words: "mix master loud" },
    Entry { place: Place::Audio, advanced: true, label: "Audio sync offset", words: "delay latency late early desync" },
];

/// What `q` finds, best first: places in [`INDEX`].
pub fn search(q: &str) -> Vec<usize> {
    let q = q.trim().to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(usize, usize)> = INDEX
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let name = e.label.to_lowercase();
            let page = e.place.label().to_lowercase();
            // How well each word fits; every one has to.
            let mut score = 0;
            for w in &words {
                let starts = |s: &str| s.split([' ', '/', '-', '(']).any(|p| p.starts_with(w));
                score += if starts(&name) {
                    0
                } else if name.contains(w) {
                    2
                } else if starts(&e.words.to_lowercase()) {
                    3
                } else if starts(&page) {
                    4
                } else {
                    return None;
                };
            }
            Some((score * 2 + usize::from(!name.starts_with(&q)), i))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, i)| i).collect()
}

/// Back to the top of the page.
pub fn to_top() -> Task<Message> {
    iced::widget::operation::snap_to(PAGE, iced::widget::scrollable::RelativeOffset::START)
}

/// Scroll so the lit setting is in view.
pub fn scroll_to_spot() -> Task<Message> {
    iced::advanced::widget::operate(ToSpot::default())
}

#[derive(Default)]
struct ToSpot {
    /// What is seen of the page, and all of it.
    page: Option<(Rectangle, Rectangle)>,
    spot: Option<Rectangle>,
}

impl<T: 'static> Operation<T> for ToSpot {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, _: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&Id::new(PAGE)) {
            self.page = Some((bounds, content));
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&Id::new(SPOT)) && self.spot.is_none() {
            self.spot = Some(bounds);
        }
    }

    fn finish(&self) -> operation::Outcome<T> {
        let (Some((seen, all)), Some(spot)) = (self.page, self.spot) else { return operation::Outcome::None };
        // A third of the way down, as far as the page goes.
        let y = (spot.y - all.y - seen.height * 0.3).min(all.height - seen.height).max(0.0);
        operation::Outcome::Chain(Box::new(operation::scrollable::scroll_to(Id::new(PAGE), iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(y) })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_settings_by_name_and_by_other_words() {
        let first = |q: &str| search(q).first().map(|i| INDEX[*i].label);
        for (q, want) in [
            ("replay", "Replay buffer"),
            ("fps", "Quality preset"),
            ("blacklist", "Never record these apps"),
            ("exclude", "Excluded apps"),
            ("mic volume", "Volume"),
            ("HDR", "HDR"),
            ("noise g", "Noise gate"),
            ("theme", "Theme"),
            ("trash", "Move to trash instead of deleting"),
        ] {
            assert_eq!(first(q), Some(want), "{q}");
        }
        assert!(search("  ").is_empty() && search("zebra").is_empty() && search("replay zebra").is_empty());
        // Names are unique on their page: two would both light up.
        for (i, a) in INDEX.iter().enumerate() {
            assert!(!INDEX[..i].iter().any(|b| (b.place, b.label) == (a.place, a.label)), "{}", a.label);
        }
    }
}
