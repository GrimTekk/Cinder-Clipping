//! Shortcut strings ("Alt+Shift+F12") and the keys they name, in each
//! backend's own terms: the portal's trigger syntax, X11 keysyms and Linux
//! evdev key codes. One table, so every backend agrees on what a shortcut
//! means.

/// Modifier keys, as a bit set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

/// One key in every backend's vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDef {
    /// Canonical display name, e.g. "F10" or "M".
    pub name: &'static str,
    /// Other spellings accepted when parsing.
    pub aliases: &'static [&'static str],
    /// xkb keysym name used in portal triggers, e.g. "F10", "m", "Print".
    pub keysym_name: &'static str,
    /// X11 keysym value.
    pub keysym: u32,
    /// Linux input event code (`KEY_*`).
    pub evdev: u16,
}

macro_rules! k {
    ($name:expr, [$($alias:expr),*], $sym_name:expr, $sym:expr, $ev:expr) => {
        KeyDef { name: $name, aliases: &[$($alias),*], keysym_name: $sym_name, keysym: $sym, evdev: $ev }
    };
}

/// Every key a shortcut can use.
pub const KEYS: &[KeyDef] = &[
    k!("A", [], "a", 0x61, 30), k!("B", [], "b", 0x62, 48), k!("C", [], "c", 0x63, 46), k!("D", [], "d", 0x64, 32),
    k!("E", [], "e", 0x65, 18), k!("F", [], "f", 0x66, 33), k!("G", [], "g", 0x67, 34), k!("H", [], "h", 0x68, 35),
    k!("I", [], "i", 0x69, 23), k!("J", [], "j", 0x6a, 36), k!("K", [], "k", 0x6b, 37), k!("L", [], "l", 0x6c, 38),
    k!("M", [], "m", 0x6d, 50), k!("N", [], "n", 0x6e, 49), k!("O", [], "o", 0x6f, 24), k!("P", [], "p", 0x70, 25),
    k!("Q", [], "q", 0x71, 16), k!("R", [], "r", 0x72, 19), k!("S", [], "s", 0x73, 31), k!("T", [], "t", 0x74, 20),
    k!("U", [], "u", 0x75, 22), k!("V", [], "v", 0x76, 47), k!("W", [], "w", 0x77, 17), k!("X", [], "x", 0x78, 45),
    k!("Y", [], "y", 0x79, 21), k!("Z", [], "z", 0x7a, 44),
    k!("0", [], "0", 0x30, 11), k!("1", [], "1", 0x31, 2), k!("2", [], "2", 0x32, 3), k!("3", [], "3", 0x33, 4),
    k!("4", [], "4", 0x34, 5), k!("5", [], "5", 0x35, 6), k!("6", [], "6", 0x36, 7), k!("7", [], "7", 0x37, 8),
    k!("8", [], "8", 0x38, 9), k!("9", [], "9", 0x39, 10),
    k!("F1", [], "F1", 0xffbe, 59), k!("F2", [], "F2", 0xffbf, 60), k!("F3", [], "F3", 0xffc0, 61), k!("F4", [], "F4", 0xffc1, 62),
    k!("F5", [], "F5", 0xffc2, 63), k!("F6", [], "F6", 0xffc3, 64), k!("F7", [], "F7", 0xffc4, 65), k!("F8", [], "F8", 0xffc5, 66),
    k!("F9", [], "F9", 0xffc6, 67), k!("F10", [], "F10", 0xffc7, 68), k!("F11", [], "F11", 0xffc8, 87), k!("F12", [], "F12", 0xffc9, 88),
    k!("F13", [], "F13", 0xffca, 183), k!("F14", [], "F14", 0xffcb, 184), k!("F15", [], "F15", 0xffcc, 185), k!("F16", [], "F16", 0xffcd, 186),
    k!("F17", [], "F17", 0xffce, 187), k!("F18", [], "F18", 0xffcf, 188), k!("F19", [], "F19", 0xffd0, 189), k!("F20", [], "F20", 0xffd1, 190),
    k!("F21", [], "F21", 0xffd2, 191), k!("F22", [], "F22", 0xffd3, 192), k!("F23", [], "F23", 0xffd4, 193), k!("F24", [], "F24", 0xffd5, 194),
    k!("Space", [], "space", 0x20, 57),
    k!("Tab", [], "Tab", 0xff09, 15),
    k!("Enter", ["Return"], "Return", 0xff0d, 28),
    k!("Escape", ["Esc"], "Escape", 0xff1b, 1),
    k!("Backspace", [], "BackSpace", 0xff08, 14),
    k!("Delete", ["Del"], "Delete", 0xffff, 111),
    k!("Insert", ["Ins"], "Insert", 0xff63, 110),
    k!("Home", [], "Home", 0xff50, 102),
    k!("End", [], "End", 0xff57, 107),
    k!("PageUp", ["PgUp", "Prior"], "Prior", 0xff55, 104),
    k!("PageDown", ["PgDn", "Next"], "Next", 0xff56, 109),
    k!("Up", ["ArrowUp"], "Up", 0xff52, 103),
    k!("Down", ["ArrowDown"], "Down", 0xff54, 108),
    k!("Left", ["ArrowLeft"], "Left", 0xff51, 105),
    k!("Right", ["ArrowRight"], "Right", 0xff53, 106),
    k!("Print", ["PrintScreen", "PrtSc", "SysRq"], "Print", 0xff61, 99),
    k!("Pause", ["Break"], "Pause", 0xff13, 119),
    k!("ScrollLock", [], "Scroll_Lock", 0xff14, 70),
    k!("Minus", ["-"], "minus", 0x2d, 12),
    k!("Equal", ["="], "equal", 0x3d, 13),
    k!("Comma", [","], "comma", 0x2c, 51),
    k!("Period", ["."], "period", 0x2e, 52),
    k!("Slash", ["/"], "slash", 0x2f, 53),
    k!("Semicolon", [";"], "semicolon", 0x3b, 39),
    k!("Apostrophe", ["'"], "apostrophe", 0x27, 40),
    k!("BracketLeft", ["["], "bracketleft", 0x5b, 26),
    k!("BracketRight", ["]"], "bracketright", 0x5d, 27),
    k!("Backslash", ["\\"], "backslash", 0x5c, 43),
    k!("Grave", ["`"], "grave", 0x60, 41),
    k!("KP0", ["Num0"], "KP_0", 0xffb0, 82), k!("KP1", ["Num1"], "KP_1", 0xffb1, 79), k!("KP2", ["Num2"], "KP_2", 0xffb2, 80),
    k!("KP3", ["Num3"], "KP_3", 0xffb3, 81), k!("KP4", ["Num4"], "KP_4", 0xffb4, 75), k!("KP5", ["Num5"], "KP_5", 0xffb5, 76),
    k!("KP6", ["Num6"], "KP_6", 0xffb6, 77), k!("KP7", ["Num7"], "KP_7", 0xffb7, 71), k!("KP8", ["Num8"], "KP_8", 0xffb8, 72),
    k!("KP9", ["Num9"], "KP_9", 0xffb9, 73),
    k!("KPEnter", [], "KP_Enter", 0xff8d, 96),
    k!("KPPlus", ["KPAdd"], "KP_Add", 0xffab, 78),
    k!("KPMinus", ["KPSubtract"], "KP_Subtract", 0xffad, 74),
    k!("KPMultiply", ["KPAsterisk"], "KP_Multiply", 0xffaa, 55),
    k!("KPDivide", ["KPSlash"], "KP_Divide", 0xffaf, 98),
];

/// evdev codes of the modifier keys: (left, right).
pub const EV_CTRL: [u16; 2] = [29, 97];
pub const EV_ALT: [u16; 2] = [56, 100];
pub const EV_SHIFT: [u16; 2] = [42, 54];
pub const EV_LOGO: [u16; 2] = [125, 126];

pub fn key_by_name(name: &str) -> Option<&'static KeyDef> {
    let n = name.trim();
    KEYS.iter().find(|k| k.name.eq_ignore_ascii_case(n) || k.aliases.iter().any(|a| a.eq_ignore_ascii_case(n)) || k.keysym_name.eq_ignore_ascii_case(n))
}

/// A parsed shortcut: modifiers plus one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    pub mods: Mods,
    pub key: &'static KeyDef,
}

impl Combo {
    /// Parse "Alt+Shift+F12". Modifier names are case-insensitive; the last
    /// part is the key. Returns None for empty or unknown keys.
    pub fn parse(s: &str) -> Option<Combo> {
        let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        // "Ctrl++" style: a trailing empty part means the key was "+".
        let (key, mods) = parts.split_last()?;
        let mut m = Mods::default();
        for p in mods {
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "ctl" => m.ctrl = true,
                "alt" | "option" | "mod1" => m.alt = true,
                "shift" => m.shift = true,
                "super" | "meta" | "logo" | "win" | "windows" | "cmd" | "mod4" => m.logo = true,
                _ => return None,
            }
        }
        Some(Combo { mods: m, key: key_by_name(key)? })
    }

    /// The shortcuts spec trigger, e.g. "ALT+SHIFT+F12" or "CTRL+m".
    pub fn portal_trigger(&self) -> String {
        let mut parts = Vec::new();
        if self.mods.ctrl {
            parts.push("CTRL");
        }
        if self.mods.alt {
            parts.push("ALT");
        }
        if self.mods.shift {
            parts.push("SHIFT");
        }
        if self.mods.logo {
            parts.push("LOGO");
        }
        parts.push(self.key.keysym_name);
        parts.join("+")
    }

    /// Canonical spelling, e.g. "Ctrl+Alt+M".
    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.mods.ctrl {
            parts.push("Ctrl");
        }
        if self.mods.alt {
            parts.push("Alt");
        }
        if self.mods.shift {
            parts.push("Shift");
        }
        if self.mods.logo {
            parts.push("Super");
        }
        parts.push(self.key.name);
        parts.join("+")
    }
}

/// The canonical key name for an Iced key, for in-window shortcuts.
pub fn iced_key_name(key: &iced::keyboard::Key) -> Option<&'static str> {
    use iced::keyboard::key::Named;
    use iced::keyboard::Key;
    let named = |n: &str| key_by_name(n).map(|k| k.name);
    match key {
        Key::Character(c) => {
            let c = c.as_str();
            // Shifted symbols arrive as their shifted character; letters may be upper case.
            key_by_name(c).map(|k| k.name)
        }
        Key::Named(n) => match n {
            Named::F1 => named("F1"),
            Named::F2 => named("F2"),
            Named::F3 => named("F3"),
            Named::F4 => named("F4"),
            Named::F5 => named("F5"),
            Named::F6 => named("F6"),
            Named::F7 => named("F7"),
            Named::F8 => named("F8"),
            Named::F9 => named("F9"),
            Named::F10 => named("F10"),
            Named::F11 => named("F11"),
            Named::F12 => named("F12"),
            Named::F13 => named("F13"),
            Named::F14 => named("F14"),
            Named::F15 => named("F15"),
            Named::F16 => named("F16"),
            Named::F17 => named("F17"),
            Named::F18 => named("F18"),
            Named::F19 => named("F19"),
            Named::F20 => named("F20"),
            Named::F21 => named("F21"),
            Named::F22 => named("F22"),
            Named::F23 => named("F23"),
            Named::F24 => named("F24"),
            Named::Space => named("Space"),
            Named::Tab => named("Tab"),
            Named::Enter => named("Enter"),
            Named::Escape => named("Escape"),
            Named::Backspace => named("Backspace"),
            Named::Delete => named("Delete"),
            Named::Insert => named("Insert"),
            Named::Home => named("Home"),
            Named::End => named("End"),
            Named::PageUp => named("PageUp"),
            Named::PageDown => named("PageDown"),
            Named::ArrowUp => named("Up"),
            Named::ArrowDown => named("Down"),
            Named::ArrowLeft => named("Left"),
            Named::ArrowRight => named("Right"),
            Named::PrintScreen => named("Print"),
            Named::Pause => named("Pause"),
            Named::ScrollLock => named("ScrollLock"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        let c = Combo::parse("alt + shift + f12").unwrap();
        assert!(c.mods.alt && c.mods.shift && !c.mods.ctrl);
        assert_eq!(c.key.name, "F12");
        assert_eq!(c.portal_trigger(), "ALT+SHIFT+F12");
        assert_eq!(c.display(), "Alt+Shift+F12");
        assert_eq!(Combo::parse("Super+R").unwrap().portal_trigger(), "LOGO+r");
        assert_eq!(Combo::parse("Ctrl+PrtSc").unwrap().key.keysym_name, "Print");
        assert_eq!(Combo::parse("Alt+M").unwrap().key.evdev, 50);
        assert!(Combo::parse("").is_none());
        assert!(Combo::parse("Hyper+F1").is_none());
        assert!(Combo::parse("Alt+NoSuchKey").is_none());
    }

    #[test]
    fn table_has_no_duplicates() {
        let mut names = std::collections::HashSet::new();
        let mut codes = std::collections::HashSet::new();
        for k in KEYS {
            assert!(names.insert(k.name), "duplicate {}", k.name);
            assert!(codes.insert(k.evdev), "duplicate evdev code for {}", k.name);
        }
    }

    #[test]
    fn maps_iced_keys() {
        use iced::keyboard::key::Named;
        use iced::keyboard::Key;
        assert_eq!(iced_key_name(&Key::Named(Named::F10)), Some("F10"));
        assert_eq!(iced_key_name(&Key::Character("m".into())), Some("M"));
        assert_eq!(iced_key_name(&Key::Character("M".into())), Some("M"));
    }
}
