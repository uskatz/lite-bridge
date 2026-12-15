use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Windows virtual-key codes this app names.
pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const PAUSE: u16 = 0x13;
    pub const CAPITAL: u16 = 0x14;
    pub const HANGUL: u16 = 0x15;
    pub const HANJA: u16 = 0x19;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const NUMLOCK: u16 = 0x90;
    pub const LWIN: u16 = 0x5B;
    pub const RWIN: u16 = 0x5C;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const LSHIFT: u16 = 0xA0;
    pub const RSHIFT: u16 = 0xA1;
    pub const LCONTROL: u16 = 0xA2;
    pub const RCONTROL: u16 = 0xA3;
    pub const LMENU: u16 = 0xA4;
    pub const RMENU: u16 = 0xA5;
    pub const F1: u16 = 0x70;
    pub const F24: u16 = 0x87;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Modifier {
    #[default]
    Ctrl,
    Shift,
    Alt,
    Win,
}

pub fn modifier_of(code: u16) -> Option<Modifier> {
    match code {
        vk::SHIFT | vk::LSHIFT | vk::RSHIFT => Some(Modifier::Shift),
        vk::CONTROL | vk::LCONTROL | vk::RCONTROL => Some(Modifier::Ctrl),
        vk::MENU | vk::LMENU | vk::RMENU => Some(Modifier::Alt),
        vk::LWIN | vk::RWIN => Some(Modifier::Win),
        _ => None,
    }
}

/// Which modifiers are down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mods {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
}

impl Mods {
    pub fn set(&mut self, m: Modifier, down: bool) {
        match m {
            Modifier::Ctrl => self.ctrl = down,
            Modifier::Alt => self.alt = down,
            Modifier::Shift => self.shift = down,
            Modifier::Win => self.win = down,
        }
    }

    /// The HID modifier byte. Ctrl, Shift and Alt keep their meaning on the phone; Windows (the
    /// phone's Meta) goes along only with a key, because Android opens its app drawer when Meta
    /// is pressed and released on its own.
    pub fn hid(&self, with_meta: bool) -> u8 {
        (self.ctrl as u8)
            | (self.shift as u8) << 1
            | (self.alt as u8) << 2
            | ((with_meta && self.win) as u8) << 3
    }
}

pub const HID_LEFT_SHIFT: u8 = 0x02;
pub const HID_SPACE: u16 = 0x2C;

/// USB HID usage for a key, from its scan code (set 1) and extended flag: these follow the key's
/// position, as the phone's virtual keyboard does, where virtual-key codes follow the layout.
/// Modifier keys are left out: they travel in the modifier byte.
pub fn hid_usage(code: u16, scan: u16, extended: bool) -> Option<u16> {
    if code == vk::PAUSE {
        return Some(0x48);
    }
    if code == vk::NUMLOCK {
        return Some(0x53);
    }
    let usage = if extended {
        match scan {
            0x1C => 0x58,
            0x35 => 0x54,
            0x37 => 0x46,
            0x47 => 0x4A,
            0x48 => 0x52,
            0x49 => 0x4B,
            0x4B => 0x50,
            0x4D => 0x4F,
            0x4F => 0x4D,
            0x50 => 0x51,
            0x51 => 0x4E,
            0x52 => 0x49,
            0x53 => 0x4C,
            0x5D => 0x65,
            0x20 => 0x7F,
            0x2E => 0x81,
            0x30 => 0x80,
            _ => return None,
        }
    } else {
        match scan {
            0x01 => 0x29,
            0x02..=0x0B => 0x1E + (scan - 0x02),
            0x0C => 0x2D,
            0x0D => 0x2E,
            0x0E => 0x2A,
            0x0F => 0x2B,
            0x10 => 0x14,
            0x11 => 0x1A,
            0x12 => 0x08,
            0x13 => 0x15,
            0x14 => 0x17,
            0x15 => 0x1C,
            0x16 => 0x18,
            0x17 => 0x0C,
            0x18 => 0x12,
            0x19 => 0x13,
            0x1A => 0x2F,
            0x1B => 0x30,
            0x1C => 0x28,
            0x1E => 0x04,
            0x1F => 0x16,
            0x20 => 0x07,
            0x21 => 0x09,
            0x22 => 0x0A,
            0x23 => 0x0B,
            0x24 => 0x0D,
            0x25 => 0x0E,
            0x26 => 0x0F,
            0x27 => 0x33,
            0x28 => 0x34,
            0x29 => 0x35,
            0x2B => 0x31,
            0x2C => 0x1D,
            0x2D => 0x1B,
            0x2E => 0x06,
            0x2F => 0x19,
            0x30 => 0x05,
            0x31 => 0x11,
            0x32 => 0x10,
            0x33 => 0x36,
            0x34 => 0x37,
            0x35 => 0x38,
            0x37 => 0x55,
            0x39 => 0x2C,
            0x3A => 0x39,
            0x3B..=0x44 => 0x3A + (scan - 0x3B),
            0x46 => 0x47,
            0x47 => 0x5F,
            0x48 => 0x60,
            0x49 => 0x61,
            0x4A => 0x56,
            0x4B => 0x5C,
            0x4C => 0x5D,
            0x4D => 0x5E,
            0x4E => 0x57,
            0x4F => 0x59,
            0x50 => 0x5A,
            0x51 => 0x5B,
            0x52 => 0x62,
            0x53 => 0x63,
            0x56 => 0x64,
            0x57 => 0x44,
            0x58 => 0x45,
            0x64..=0x6E => 0x68 + (scan - 0x64),
            0x76 => 0x73,
            _ => return None,
        }
    };
    Some(usage)
}

/// How the settings window names a key (a virtual-key code).
pub fn key_name(code: u16) -> String {
    let fixed = match code {
        vk::BACK => "Backspace",
        vk::TAB => "Tab",
        vk::RETURN => "Enter",
        vk::PAUSE => "Pause",
        vk::CAPITAL => "Caps Lock",
        vk::HANGUL => "Korean/English",
        vk::HANJA => "Hanja",
        vk::ESCAPE => "Esc",
        vk::SPACE => "Space",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "Print Screen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x5D => "Menu",
        0x91 => "Scroll Lock",
        vk::LWIN => "Left Windows",
        vk::RWIN => "Right Windows",
        vk::LSHIFT => "Left Shift",
        vk::RSHIFT => "Right Shift",
        vk::LCONTROL => "Left Ctrl",
        vk::RCONTROL => "Right Ctrl",
        vk::LMENU => "Left Alt",
        vk::RMENU => "Right Alt",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => "",
    };
    match code {
        _ if !fixed.is_empty() => fixed.to_string(),
        0x30..=0x39 | 0x41..=0x5A => char::from(code as u8).to_string(),
        vk::F1..=vk::F24 => format!("F{}", code - vk::F1 + 1),
        0x60..=0x69 => format!("Num {}", code - 0x60),
        _ => format!("Key code {code}"),
    }
}

pub fn is_function_key(code: u16) -> bool {
    (vk::F1..=vk::F24).contains(&code)
}

/// A key with modifiers, e.g. Ctrl+Alt+P.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub vk: u16,
    #[serde(flatten)]
    pub mods: Mods,
}

impl Shortcut {
    pub const fn new(vk: u16, ctrl: bool, alt: bool, shift: bool, win: bool) -> Shortcut {
        Shortcut {
            vk,
            mods: Mods {
                ctrl,
                alt,
                shift,
                win,
            },
        }
    }

    /// Ctrl+Alt+P starts and ends phone control.
    pub const STANDARD_TOGGLE: Shortcut = Shortcut::new(0x50, true, true, false, false);

    pub fn display(&self) -> String {
        let m = self.mods;
        let mut parts: Vec<String> = [
            (m.ctrl, "Ctrl"),
            (m.alt, "Alt"),
            (m.shift, "Shift"),
            (m.win, "Win"),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name.to_string())
        .collect();
        parts.push(key_name(self.vk));
        parts.join("+")
    }

    /// A shortcut must not swallow ordinary typing: it needs a modifier other than Shift, or a function key.
    pub fn is_usable(&self) -> bool {
        (self.mods.ctrl || self.mods.alt || self.mods.win || is_function_key(self.vk))
            && modifier_of(self.vk).is_none()
    }

    pub fn matches(&self, code: u16, mods: Mods) -> bool {
        self.vk == code && self.mods == mods
    }
}

/// What a phone shortcut does while this PC controls a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PhoneAction {
    Home,
    Back,
    Recents,
    Notifications,
    Screenshot,
    VolumeUp,
    VolumeDown,
    PlayPause,
    Power,
    NextPhone,
}

impl PhoneAction {
    pub const ALL: [PhoneAction; 10] = [
        PhoneAction::Home,
        PhoneAction::Back,
        PhoneAction::Recents,
        PhoneAction::Notifications,
        PhoneAction::Screenshot,
        PhoneAction::VolumeUp,
        PhoneAction::VolumeDown,
        PhoneAction::PlayPause,
        PhoneAction::Power,
        PhoneAction::NextPhone,
    ];

    pub fn title(self) -> &'static str {
        match self {
            PhoneAction::Home => "Home",
            PhoneAction::Back => "Back",
            PhoneAction::Recents => "Recent apps",
            PhoneAction::Notifications => "Notification panel",
            PhoneAction::Screenshot => "Screenshot",
            PhoneAction::VolumeUp => "Volume up",
            PhoneAction::VolumeDown => "Volume down",
            PhoneAction::PlayPause => "Play/pause",
            PhoneAction::Power => "Screen on/off",
            PhoneAction::NextPhone => "Next phone",
        }
    }

    /// The Android `KeyEvent` keycode the phone presses; None for what this PC does itself.
    pub fn android_key_code(self) -> Option<u16> {
        Some(match self {
            PhoneAction::Home => 3,
            PhoneAction::Back => 4,
            PhoneAction::Recents => 187,
            PhoneAction::Notifications => 83,
            PhoneAction::Screenshot => 120,
            PhoneAction::VolumeUp => 24,
            PhoneAction::VolumeDown => 25,
            PhoneAction::PlayPause => 85,
            PhoneAction::Power => 26,
            PhoneAction::NextPhone => return None,
        })
    }

    /// Holding the shortcut repeats the action, as holding a volume key does.
    pub fn repeats(self) -> bool {
        matches!(self, PhoneAction::VolumeUp | PhoneAction::VolumeDown)
    }

    /// The Windows key is the phone's Meta, and recent Android versions use Meta with these keys
    /// for the same actions, so the defaults take nothing the phone would otherwise do.
    pub fn defaults() -> BTreeMap<PhoneAction, Shortcut> {
        BTreeMap::from([
            (
                PhoneAction::Home,
                Shortcut::new(0x48, false, false, false, true),
            ),
            (
                PhoneAction::Back,
                Shortcut::new(vk::BACK, false, false, false, true),
            ),
            (
                PhoneAction::Recents,
                Shortcut::new(vk::TAB, false, false, false, true),
            ),
            (
                PhoneAction::Notifications,
                Shortcut::new(0x4E, false, false, false, true),
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_codes_map_by_position() {
        assert_eq!(hid_usage(0x41, 0x1E, false), Some(0x04));
        assert_eq!(hid_usage(0x30, 0x0B, false), Some(0x27));
        assert_eq!(hid_usage(0x25, 0x4B, true), Some(0x50));
        assert_eq!(hid_usage(0x64, 0x4B, false), Some(0x5C));
        assert_eq!(hid_usage(0x0D, 0x1C, true), Some(0x58));
        assert_eq!(hid_usage(0x7B, 0x58, false), Some(0x45));
        assert_eq!(hid_usage(vk::LSHIFT, 0x2A, false), None);
    }

    #[test]
    fn names_and_usability() {
        assert_eq!(Shortcut::STANDARD_TOGGLE.display(), "Ctrl+Alt+P");
        assert_eq!(
            PhoneAction::defaults()[&PhoneAction::Back].display(),
            "Win+Backspace"
        );
        assert!(!Shortcut::new(0x41, false, false, true, false).is_usable());
        assert!(Shortcut::new(0x7B, false, false, false, false).is_usable());
        assert_eq!(
            Mods {
                ctrl: true,
                win: true,
                ..Default::default()
            }
            .hid(false),
            0x01
        );
        assert_eq!(
            Mods {
                ctrl: true,
                win: true,
                ..Default::default()
            }
            .hid(true),
            0x09
        );
    }

    #[test]
    fn shortcuts_round_trip_as_json() {
        let map = PhoneAction::defaults();
        let json = serde_json::to_string(&map).unwrap();
        assert!(json.contains("\"volumeUp\"") || json.contains("\"home\""));
        assert_eq!(
            serde_json::from_str::<BTreeMap<PhoneAction, Shortcut>>(&json).unwrap(),
            map
        );
    }
}
