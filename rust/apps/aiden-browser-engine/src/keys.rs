//! Translates host keyboard events and modifiers into CEF `KeyEvent`s.

use cef::{BrowserHost, ImplBrowserHost, KeyEvent, KeyEventType, sys};

use crate::protocol::{MOD_ALT, MOD_CMD, MOD_CTRL, MOD_SHIFT};

#[allow(clippy::unnecessary_cast)]
pub fn event_flag(flag: sys::cef_event_flags_t) -> u32 {
    flag.0 as u32
}

pub fn cef_mods(bits: u8) -> u32 {
    let mut flags = 0u32;
    if bits & MOD_SHIFT != 0 {
        flags |= event_flag(sys::cef_event_flags_t::EVENTFLAG_SHIFT_DOWN);
    }
    if bits & MOD_CTRL != 0 {
        flags |= event_flag(sys::cef_event_flags_t::EVENTFLAG_CONTROL_DOWN);
    }
    if bits & MOD_ALT != 0 {
        flags |= event_flag(sys::cef_event_flags_t::EVENTFLAG_ALT_DOWN);
    }
    if bits & MOD_CMD != 0 {
        flags |= event_flag(sys::cef_event_flags_t::EVENTFLAG_COMMAND_DOWN);
    }
    flags
}

/// An Edit menu command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEdit {
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
}

impl MenuEdit {
    /// Carries the command out in `frame`.
    pub fn apply(self, frame: &cef::Frame) {
        use cef::ImplFrame as _;
        match self {
            Self::SelectAll => frame.select_all(),
            Self::Copy => frame.copy(),
            Self::Cut => frame.cut(),
            Self::Paste => frame.paste(),
            Self::Undo => frame.undo(),
            Self::Redo => frame.redo(),
        }
    }
}

/// What ⌘ with `key` edits. On macOS a page leaves these keys to the app's Edit menu, which a page
/// drawn off screen has none of; on other systems the page handles them itself.
pub fn menu_edit(key: &str, modifiers: u32) -> Option<MenuEdit> {
    let held = |flag| modifiers & event_flag(flag) != 0;
    let shift = held(sys::cef_event_flags_t::EVENTFLAG_SHIFT_DOWN);
    let other =
        held(sys::cef_event_flags_t::EVENTFLAG_CONTROL_DOWN) || held(sys::cef_event_flags_t::EVENTFLAG_ALT_DOWN);
    if !cfg!(target_os = "macos") || other || !held(sys::cef_event_flags_t::EVENTFLAG_COMMAND_DOWN) {
        return None;
    }
    match (key.to_ascii_lowercase().as_str(), shift) {
        ("a", false) => Some(MenuEdit::SelectAll),
        ("c", false) => Some(MenuEdit::Copy),
        ("x", false) => Some(MenuEdit::Cut),
        ("v", false) => Some(MenuEdit::Paste),
        ("z", false) => Some(MenuEdit::Undo),
        ("z", true) => Some(MenuEdit::Redo),
        _ => None,
    }
}

pub fn send_key(host: &BrowserHost, down: bool, text: Option<&str>, named: Option<&str>, modifiers: u32) {
    if let Some(s) = text {
        for ch in s.chars() {
            let vk = ascii_vk(ch);
            let mc = native_key_code(vk, mac_key_code(ch));
            if down {
                let raw_down = KeyEvent {
                    type_: KeyEventType::from(sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN),
                    modifiers,
                    windows_key_code: vk,
                    native_key_code: mc,
                    character: ch as u16,
                    unmodified_character: ch.to_ascii_lowercase() as u16,
                    ..Default::default()
                };
                host.send_key_event(Some(&raw_down));
                let chr = KeyEvent {
                    type_: KeyEventType::from(sys::cef_key_event_type_t::KEYEVENT_CHAR),
                    modifiers,
                    windows_key_code: ch as i32,
                    native_key_code: mc,
                    character: ch as u16,
                    unmodified_character: ch.to_ascii_lowercase() as u16,
                    ..Default::default()
                };
                host.send_key_event(Some(&chr));
            } else {
                let up = KeyEvent {
                    type_: KeyEventType::from(sys::cef_key_event_type_t::KEYEVENT_KEYUP),
                    modifiers,
                    windows_key_code: vk,
                    native_key_code: mc,
                    character: ch as u16,
                    unmodified_character: ch.to_ascii_lowercase() as u16,
                    ..Default::default()
                };
                host.send_key_event(Some(&up));
            }
        }
        return;
    }
    let Some(name) = named else { return };
    let Some((vk, mc, ch)) = named_codes(name) else { return };
    let mc = native_key_code(vk, mc);
    let ty =
        if down { sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN } else { sys::cef_key_event_type_t::KEYEVENT_KEYUP };
    // macOS builds an NSEvent from these fields; a key-up with no characters comes back to the page
    // as a second keydown, so function keys carry their AppKit characters (NSUpArrowFunctionKey...).
    let key_char = ch.or_else(|| native_key_character(name)).unwrap_or(0);
    let ev = KeyEvent {
        type_: KeyEventType::from(ty),
        modifiers,
        windows_key_code: vk,
        native_key_code: mc,
        character: key_char,
        unmodified_character: key_char,
        ..Default::default()
    };
    host.send_key_event(Some(&ev));
    if down && let Some(c) = ch {
        let chr = KeyEvent {
            type_: KeyEventType::from(sys::cef_key_event_type_t::KEYEVENT_CHAR),
            modifiers,
            windows_key_code: vk,
            native_key_code: mc,
            character: c,
            unmodified_character: c,
            ..Default::default()
        };
        host.send_key_event(Some(&chr));
    }
}

/// The AppKit character of a named key (`NS*FunctionKey`, `NSDeleteCharacter`, tab, escape).
#[cfg(target_os = "macos")]
fn native_key_character(name: &str) -> Option<u16> {
    Some(match name {
        "ArrowUp" => 0xF700,
        "ArrowDown" => 0xF701,
        "ArrowLeft" => 0xF702,
        "ArrowRight" => 0xF703,
        "Delete" => 0xF728,
        "Home" => 0xF729,
        "End" => 0xF72B,
        "PageUp" => 0xF72C,
        "PageDown" => 0xF72D,
        "Backspace" => 0x7F,
        "Tab" => 0x09,
        "Escape" => 0x1B,
        _ => {
            let n: u16 = name.strip_prefix('F')?.parse().ok().filter(|n| (1..=12).contains(n))?;
            0xF703 + n
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn native_key_character(_name: &str) -> Option<u16> {
    None
}

#[cfg(target_os = "macos")]
fn native_key_code(_vk: i32, mac: i32) -> i32 {
    mac
}

#[cfg(not(target_os = "macos"))]
fn native_key_code(vk: i32, _mac: i32) -> i32 {
    vk
}

fn ascii_vk(ch: char) -> i32 {
    match ch {
        'a'..='z' | 'A'..='Z' => ch.to_ascii_uppercase() as i32,
        '0'..='9' => ch as i32,
        ' ' => 0x20,
        '-' | '_' => 0xBD,
        '=' | '+' => 0xBB,
        '[' | '{' => 0xDB,
        ']' | '}' => 0xDD,
        '\\' | '|' => 0xDC,
        ';' | ':' => 0xBA,
        '\'' | '"' => 0xDE,
        ',' | '<' => 0xBC,
        '.' | '>' => 0xBE,
        '/' | '?' => 0xBF,
        '`' | '~' => 0xC0,
        _ => ch as i32,
    }
}

fn mac_key_code(ch: char) -> i32 {
    match ch.to_ascii_lowercase() {
        'a' => 0,
        's' => 1,
        'd' => 2,
        'f' => 3,
        'h' => 4,
        'g' => 5,
        'z' => 6,
        'x' => 7,
        'c' => 8,
        'v' => 9,
        'b' => 11,
        'q' => 12,
        'w' => 13,
        'e' => 14,
        'r' => 15,
        'y' => 16,
        't' => 17,
        '1' | '!' => 18,
        '2' | '@' => 19,
        '3' | '#' => 20,
        '4' | '$' => 21,
        '6' | '^' => 22,
        '5' | '%' => 23,
        '=' | '+' => 24,
        '9' | '(' => 25,
        '7' | '&' => 26,
        '-' | '_' => 27,
        '8' | '*' => 28,
        '0' | ')' => 29,
        ']' | '}' => 30,
        'o' => 31,
        'u' => 32,
        '[' | '{' => 33,
        'i' => 34,
        'p' => 35,
        'l' => 37,
        'j' => 38,
        '\'' | '"' => 39,
        'k' => 40,
        ';' | ':' => 41,
        '\\' | '|' => 42,
        ',' | '<' => 43,
        '/' | '?' => 44,
        'n' => 45,
        'm' => 46,
        '.' | '>' => 47,
        ' ' => 49,
        '`' | '~' => 50,
        _ => 0,
    }
}

fn named_codes(name: &str) -> Option<(i32, i32, Option<u16>)> {
    match name {
        "Enter" => Some((0x0D, 36, Some('\r' as u16))),
        "Backspace" => Some((0x08, 51, None)),
        "Delete" => Some((0x2E, 117, None)),
        "Tab" => Some((0x09, 48, None)),
        "Escape" => Some((0x1B, 53, None)),
        "ArrowLeft" => Some((0x25, 123, None)),
        "ArrowRight" => Some((0x27, 124, None)),
        "ArrowDown" => Some((0x28, 125, None)),
        "ArrowUp" => Some((0x26, 126, None)),
        "Home" => Some((0x24, 115, None)),
        "End" => Some((0x23, 119, None)),
        "PageUp" => Some((0x21, 116, None)),
        "PageDown" => Some((0x22, 121, None)),
        "F1" => Some((0x70, 122, None)),
        "F2" => Some((0x71, 120, None)),
        "F3" => Some((0x72, 99, None)),
        "F4" => Some((0x73, 118, None)),
        "F5" => Some((0x74, 96, None)),
        "F6" => Some((0x75, 97, None)),
        "F7" => Some((0x76, 98, None)),
        "F8" => Some((0x77, 100, None)),
        "F9" => Some((0x78, 101, None)),
        "F10" => Some((0x79, 109, None)),
        "F11" => Some((0x7A, 103, None)),
        "F12" => Some((0x7B, 111, None)),
        _ => None,
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn the_edit_menus_keys_edit_the_page_and_other_chords_do_not() {
        let edit = |key, bits| menu_edit(key, cef_mods(bits));
        assert_eq!(edit("a", MOD_CMD), Some(MenuEdit::SelectAll));
        assert_eq!(edit("z", MOD_CMD), Some(MenuEdit::Undo));
        assert_eq!(edit("Z", MOD_CMD | MOD_SHIFT), Some(MenuEdit::Redo));
        assert_eq!(edit("a", 0), None);
        assert_eq!(edit("a", MOD_CTRL), None);
        assert_eq!(edit("v", MOD_CMD | MOD_ALT), None);
        assert_eq!(edit("b", MOD_CMD), None);
    }
}
