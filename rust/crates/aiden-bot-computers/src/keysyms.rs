//! X11 keysyms for a Bot computer's VNC session (`main/services/bot-computers/keysyms.ts`).

use aiden_computer_use::safety::parse_computer_use_key_chord;
use aiden_json::Value;

/// X11 keysym constants (`XK`).
#[allow(non_upper_case_globals)]
pub mod xk {
    pub const BackSpace: u32 = 0xff08;
    pub const Tab: u32 = 0xff09;
    pub const Return: u32 = 0xff0d;
    pub const Escape: u32 = 0xff1b;
    pub const Delete: u32 = 0xffff;
    pub const Home: u32 = 0xff50;
    pub const Left: u32 = 0xff51;
    pub const Up: u32 = 0xff52;
    pub const Right: u32 = 0xff53;
    pub const Down: u32 = 0xff54;
    pub const Page_Up: u32 = 0xff55;
    pub const Page_Down: u32 = 0xff56;
    pub const End: u32 = 0xff57;
    pub const Insert: u32 = 0xff63;
    pub const F1: u32 = 0xffbe;
    pub const Shift_L: u32 = 0xffe1;
    pub const Shift_R: u32 = 0xffe2;
    pub const Control_L: u32 = 0xffe3;
    pub const Control_R: u32 = 0xffe4;
    pub const Caps_Lock: u32 = 0xffe5;
    pub const Alt_L: u32 = 0xffe9;
    pub const Alt_R: u32 = 0xffea;
    pub const Super_L: u32 = 0xffeb;
    pub const Super_R: u32 = 0xffec;
    pub const space: u32 = 0x20;
}

/// One key down/up event (`KeyStroke`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyStroke {
    pub keysym: u32,
    pub down: bool,
}

/// One character as an unshifted US keysym and whether Shift is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharacterKey {
    pub keysym: u32,
    pub shift: bool,
}

/// Map a DOM `KeyboardEvent.code` to its USB HID keyboard usage (`hidUsageForCode`).
pub fn hid_usage_for_code(code: &str) -> Option<u32> {
    if let Some(rest) = code.strip_prefix("Key")
        && rest.len() == 1
    {
        let b = rest.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return Some(0x04 + u32::from(b - b'A'));
        }
    }
    if let Some(rest) = code.strip_prefix("Digit")
        && rest.len() == 1
    {
        let b = rest.as_bytes()[0];
        if (b'1'..=b'9').contains(&b) {
            return Some(0x1e + u32::from(b - b'1'));
        }
        if b == b'0' {
            return Some(0x27);
        }
    }
    if let Some(rest) = code.strip_prefix('F')
        && let Ok(n) = rest.parse::<u32>()
    {
        if (1..=12).contains(&n) {
            return Some(0x3a + (n - 1));
        }
        if (13..=24).contains(&n) {
            return Some(0x68 + (n - 13));
        }
    }
    match code {
        "Enter" => Some(0x28),
        "Escape" => Some(0x29),
        "Backspace" => Some(0x2a),
        "Tab" => Some(0x2b),
        "Space" => Some(0x2c),
        "Minus" => Some(0x2d),
        "Equal" => Some(0x2e),
        "BracketLeft" => Some(0x2f),
        "BracketRight" => Some(0x30),
        "Backslash" => Some(0x31),
        "Semicolon" => Some(0x33),
        "Quote" => Some(0x34),
        "Backquote" => Some(0x35),
        "Comma" => Some(0x36),
        "Period" => Some(0x37),
        "Slash" => Some(0x38),
        "CapsLock" => Some(0x39),
        "Insert" => Some(0x49),
        "Home" => Some(0x4a),
        "PageUp" => Some(0x4b),
        "Delete" => Some(0x4c),
        "End" => Some(0x4d),
        "PageDown" => Some(0x4e),
        "ArrowRight" => Some(0x4f),
        "ArrowLeft" => Some(0x50),
        "ArrowDown" => Some(0x51),
        "ArrowUp" => Some(0x52),
        "ControlLeft" => Some(0xe0),
        "ShiftLeft" => Some(0xe1),
        "AltLeft" => Some(0xe2),
        "MetaLeft" => Some(0xe3),
        "ControlRight" => Some(0xe4),
        "ShiftRight" => Some(0xe5),
        "AltRight" => Some(0xe6),
        "MetaRight" => Some(0xe7),
        _ => None,
    }
}

/// The X11 keysym for a USB HID keyboard usage (`keysymForHidUsage`).
pub fn keysym_for_hid_usage(usage: u32) -> Option<u32> {
    if (0x04..=0x1d).contains(&usage) {
        return Some(0x61 + (usage - 0x04));
    }
    if (0x1e..=0x26).contains(&usage) {
        return Some(0x31 + (usage - 0x1e));
    }
    if usage == 0x27 {
        return Some(0x30);
    }
    if (0x3a..=0x45).contains(&usage) {
        return Some(xk::F1 + (usage - 0x3a));
    }
    if (0x68..=0x73).contains(&usage) {
        return Some(xk::F1 + 12 + (usage - 0x68));
    }
    match usage {
        0x28 => Some(xk::Return),
        0x29 => Some(xk::Escape),
        0x2a => Some(xk::BackSpace),
        0x2b => Some(xk::Tab),
        0x2c => Some(xk::space),
        0x39 => Some(xk::Caps_Lock),
        0x49 => Some(xk::Insert),
        0x4a => Some(xk::Home),
        0x4b => Some(xk::Page_Up),
        0x4c => Some(xk::Delete),
        0x4d => Some(xk::End),
        0x4e => Some(xk::Page_Down),
        0x4f => Some(xk::Right),
        0x50 => Some(xk::Left),
        0x51 => Some(xk::Down),
        0x52 => Some(xk::Up),
        0xe0 => Some(xk::Control_L),
        0xe1 => Some(xk::Shift_L),
        0xe2 => Some(xk::Alt_L),
        0xe3 => Some(xk::Super_L),
        0xe4 => Some(xk::Control_R),
        0xe5 => Some(xk::Shift_R),
        0xe6 => Some(xk::Alt_R),
        0xe7 => Some(xk::Super_R),
        0x2d => Some(u32::from(b'-')),
        0x2e => Some(u32::from(b'=')),
        0x2f => Some(u32::from(b'[')),
        0x30 => Some(u32::from(b']')),
        0x31 => Some(u32::from(b'\\')),
        0x33 => Some(u32::from(b';')),
        0x34 => Some(u32::from(b'\'')),
        0x35 => Some(u32::from(b'`')),
        0x36 => Some(u32::from(b',')),
        0x37 => Some(u32::from(b'.')),
        0x38 => Some(u32::from(b'/')),
        _ => None,
    }
}

fn shifted_base(ch: char) -> Option<u32> {
    let base = match ch {
        '!' => b'1',
        '@' => b'2',
        '#' => b'3',
        '$' => b'4',
        '%' => b'5',
        '^' => b'6',
        '&' => b'7',
        '*' => b'8',
        '(' => b'9',
        ')' => b'0',
        '_' => b'-',
        '+' => b'=',
        '{' => b'[',
        '}' => b']',
        '|' => b'\\',
        ':' => b';',
        '"' => b'\'',
        '<' => b',',
        '>' => b'.',
        '?' => b'/',
        '~' => b'`',
        _ => return None,
    };
    Some(u32::from(base))
}

/// One character as a US key and whether Shift is held (`characterKey`).
pub fn character_key(character: &str) -> Result<CharacterKey, String> {
    let mut chars = character.chars();
    let Some(ch) = chars.next() else {
        return Err("Pass exactly one character.".to_owned());
    };
    if chars.next().is_some() {
        return Err("Pass exactly one character.".to_owned());
    }
    if ch == '\n' || ch == '\r' {
        return Ok(CharacterKey { keysym: xk::Return, shift: false });
    }
    if ch == '\t' {
        return Ok(CharacterKey { keysym: xk::Tab, shift: false });
    }
    if ch.is_ascii_uppercase() {
        return Ok(CharacterKey { keysym: u32::from(ch.to_ascii_lowercase() as u8), shift: true });
    }
    if let Some(base) = shifted_base(ch) {
        return Ok(CharacterKey { keysym: base, shift: true });
    }
    let cp = u32::from(ch);
    if (0x20..=0x7e).contains(&cp) {
        return Ok(CharacterKey { keysym: cp, shift: false });
    }
    if cp < 0x20 || (0x7f..0xa0).contains(&cp) {
        return Err("Control characters can't be typed.".to_owned());
    }
    Ok(CharacterKey { keysym: 0x0100_0000 + cp, shift: false })
}

/// Presses and releases for typing `text` (`textKeyStrokes`).
pub fn text_key_strokes(text: &str) -> Result<Vec<KeyStroke>, String> {
    let mut strokes = Vec::new();
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let s = ch.encode_utf8(&mut buf);
        let key = character_key(s)?;
        if key.shift {
            strokes.push(KeyStroke { keysym: xk::Shift_L, down: true });
        }
        strokes.push(KeyStroke { keysym: key.keysym, down: true });
        strokes.push(KeyStroke { keysym: key.keysym, down: false });
        if key.shift {
            strokes.push(KeyStroke { keysym: xk::Shift_L, down: false });
        }
    }
    Ok(strokes)
}

fn key_name_keysym(name: &str) -> Result<CharacterKey, String> {
    let named = match name {
        "return" | "enter" => Some(xk::Return),
        "tab" => Some(xk::Tab),
        "escape" | "esc" => Some(xk::Escape),
        "space" | "spacebar" => Some(xk::space),
        "backspace" | "delete" => Some(xk::BackSpace),
        "forwarddelete" | "del" => Some(xk::Delete),
        "home" => Some(xk::Home),
        "end" => Some(xk::End),
        "pageup" | "page_up" => Some(xk::Page_Up),
        "pagedown" | "page_down" => Some(xk::Page_Down),
        "left" | "arrowleft" => Some(xk::Left),
        "right" | "arrowright" => Some(xk::Right),
        "up" | "arrowup" => Some(xk::Up),
        "down" | "arrowdown" => Some(xk::Down),
        "insert" => Some(xk::Insert),
        "capslock" => Some(xk::Caps_Lock),
        "plus" => Some(0x3d),
        "minus" => Some(0x2d),
        _ => None,
    };
    if let Some(keysym) = named {
        return Ok(CharacterKey { keysym, shift: false });
    }
    if let Some(rest) = name.strip_prefix('f')
        && let Ok(n) = rest.parse::<u32>()
        && (1..=20).contains(&n)
    {
        return Ok(CharacterKey { keysym: xk::F1 + n - 1, shift: false });
    }
    if name.chars().count() == 1 {
        return character_key(name);
    }
    Err(format!("Unknown key: {name}."))
}

/// Presses and releases for a chord like `cmd+shift+t` (`chordKeyStrokes`).
pub fn chord_key_strokes(chord: &str) -> Result<Vec<KeyStroke>, String> {
    let parsed = parse_computer_use_key_chord(Some(&Value::String(chord.into()))).map_err(|e| e.to_string())?;
    let mut modifiers = Vec::new();
    for modifier in &parsed.modifiers {
        let keysym = match modifier.as_str() {
            // Linux has no Command key: its shortcuts are Ctrl's.
            "ctrl" | "cmd" => xk::Control_L,
            "option" => xk::Alt_L,
            "shift" => xk::Shift_L,
            "win" => xk::Super_L,
            other => return Err(format!("The {other} key can't be sent to a Bot computer.")),
        };
        if !modifiers.contains(&keysym) {
            modifiers.push(keysym);
        }
    }
    let key = key_name_keysym(&parsed.key)?;
    if key.shift && !modifiers.contains(&xk::Shift_L) {
        modifiers.push(xk::Shift_L);
    }
    let mut strokes = Vec::with_capacity(modifiers.len() * 2 + 2);
    for &m in &modifiers {
        strokes.push(KeyStroke { keysym: m, down: true });
    }
    strokes.push(KeyStroke { keysym: key.keysym, down: true });
    strokes.push(KeyStroke { keysym: key.keysym, down: false });
    for &m in modifiers.iter().rev() {
        strokes.push(KeyStroke { keysym: m, down: false });
    }
    Ok(strokes)
}
