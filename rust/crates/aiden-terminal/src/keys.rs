//! Keyboard input for the terminal: which chords belong to the host, and the bytes a key press
//! sends (`renderer/lib/ghostty-terminal/{core,keyCodes,surface}.ts`, whose encoder is Ghostty's:
//! the xterm forms, and the kitty keyboard protocol once a program asks for it).

use aiden_core::Platform;

/// How far past the edge a drag scrolls at full speed, in points (`SELECTION_AUTOSCROLL_RAMP_PX`).
const SELECTION_AUTOSCROLL_RAMP_PX: f32 = 50.0;
/// Rows per step at full speed (`SELECTION_AUTOSCROLL_MAX_ROWS`).
const SELECTION_AUTOSCROLL_MAX_ROWS: f32 = 15.0;
/// How often a drag held past the edge scrolls (`surface.ts` `setSelectionAutoscroll`).
pub const SELECTION_AUTOSCROLL_MS: i64 = 80;

const DISAMBIGUATE: u8 = 1;
const ALTERNATE_KEYS: u8 = 4;
const REPORT_ALL: u8 = 8;
const ASSOCIATED_TEXT: u8 = 16;

/// One key press, named as a browser's `KeyboardEvent` names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyPress<'a> {
    /// The character typed, or the key's name (`"ArrowUp"`, `"Enter"`, `"F5"`).
    pub key: &'a str,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Command on macOS, Super elsewhere.
    pub meta: bool,
}

/// The terminal modes that change what a key sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM.
    pub application_cursor: bool,
    /// The kitty keyboard flags in force; 0 keeps the xterm encoding.
    pub kitty_flags: u8,
}

/// The one character `key` is, or `None` for a named key.
fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// The modifiers the typed character already used up: a lone Shift that produced a character
/// (`ghosttyConsumedMods`, as Ghostty's bit set).
pub fn consumed_mods(key: &KeyPress<'_>) -> u8 {
    u8::from(key.shift && !key.ctrl && !key.alt && !key.meta && single_char(key.key).is_some())
}

/// The character the key types without Shift (`ghosttyUnshiftedCodepoint`), or 0 when there is
/// none or it cannot be known.
pub fn unshifted_codepoint(key: &KeyPress<'_>) -> u32 {
    let Some(ch) = single_char(key.key) else { return 0 };
    if ch.is_ascii_uppercase() {
        return u32::from(ch.to_ascii_lowercase());
    }
    if !key.shift {
        return u32::from(ch);
    }
    let unshifted = match ch {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '~' => '`',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        _ => {
            let mut lower = ch.to_lowercase();
            return match (lower.next(), lower.next()) {
                (Some(low), None) if low != ch => u32::from(low),
                // Without layout data the unshifted form is unknowable; the shifted character
                // in its place would corrupt kitty alternate keys.
                _ => 0,
            };
        }
    };
    u32::from(unshifted)
}

/// How a named key is written: a letter final (`CSI A`), or a number with a tilde (`CSI 5 ~`).
enum Named {
    Letter(char),
    Tilde(u16),
}

fn named_key(key: &str) -> Option<Named> {
    Some(match key {
        "ArrowUp" => Named::Letter('A'),
        "ArrowDown" => Named::Letter('B'),
        "ArrowRight" => Named::Letter('C'),
        "ArrowLeft" => Named::Letter('D'),
        "End" => Named::Letter('F'),
        "Home" => Named::Letter('H'),
        "F1" => Named::Letter('P'),
        "F2" => Named::Letter('Q'),
        // Modified, `CSI 1 ; m R` would read as a cursor position report.
        "F3" => Named::Tilde(13),
        "F4" => Named::Letter('S'),
        "F5" => Named::Tilde(15),
        "F6" => Named::Tilde(17),
        "F7" => Named::Tilde(18),
        "F8" => Named::Tilde(19),
        "F9" => Named::Tilde(20),
        "F10" => Named::Tilde(21),
        "F11" => Named::Tilde(23),
        "F12" => Named::Tilde(24),
        "Insert" => Named::Tilde(2),
        "Delete" => Named::Tilde(3),
        "PageUp" => Named::Tilde(5),
        "PageDown" => Named::Tilde(6),
        _ => return None,
    })
}

/// The control byte Ctrl and `ch` send, for the characters that have one.
fn control_byte(ch: char) -> Option<u8> {
    Some(match ch {
        'a'..='z' | 'A'..='Z' => (ch.to_ascii_lowercase() as u8) & 0x1f,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '~' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// The bytes a key press sends to the program, empty when it sends none.
pub fn encode_key(key: &KeyPress<'_>, modes: KeyModes) -> Vec<u8> {
    let mods = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.ctrl) + 8 * u8::from(key.meta);
    if modes.kitty_flags != 0 {
        return encode_kitty(key, mods, modes.kitty_flags).into_bytes();
    }
    if let Some(ch) = single_char(key.key) {
        return encode_legacy_char(key, ch, mods);
    }
    let escaped = |byte: &str| if key.alt { format!("\x1b{byte}") } else { byte.to_owned() };
    let alt_only = !key.shift && !key.ctrl && !key.meta;
    let text = match key.key {
        "Enter" if alt_only => escaped("\r"),
        "Enter" => format!("\x1b[27;{mods};13~"),
        "Tab" if alt_only => escaped("\t"),
        "Tab" if key.shift && !key.ctrl && !key.meta => escaped("\x1b[Z"),
        "Tab" => format!("\x1b[27;{mods};9~"),
        "Escape" if alt_only => escaped("\x1b"),
        "Escape" => format!("\x1b[27;{mods};27~"),
        "Backspace" if key.ctrl => escaped("\x08"),
        "Backspace" => escaped("\x7f"),
        // Shift-less F3 alone keeps its single-shift form.
        "F3" if mods == 1 => "\x1bOR".to_owned(),
        name => match named_key(name) {
            Some(Named::Letter(letter)) if mods > 1 => format!("\x1b[1;{mods}{letter}"),
            Some(Named::Letter(letter)) if modes.application_cursor || name.starts_with('F') => {
                format!("\x1bO{letter}")
            }
            Some(Named::Letter(letter)) => format!("\x1b[{letter}"),
            Some(Named::Tilde(number)) if mods > 1 => format!("\x1b[{number};{mods}~"),
            Some(Named::Tilde(number)) => format!("\x1b[{number}~"),
            None => String::new(),
        },
    };
    text.into_bytes()
}

fn encode_legacy_char(key: &KeyPress<'_>, ch: char, mods: u8) -> Vec<u8> {
    let mut out = Vec::new();
    if key.ctrl {
        // Ctrl+Shift+letter has no control byte of its own, so it takes the `CSI u` form.
        let byte = if key.shift && ch.is_ascii_alphabetic() { None } else { control_byte(ch) };
        match byte {
            Some(byte) => {
                if key.alt {
                    out.push(0x1b);
                }
                out.push(byte);
            }
            None => {
                let base = match unshifted_codepoint(key) {
                    0 => u32::from(ch),
                    base => base,
                };
                out.extend_from_slice(format!("\x1b[{base};{mods}u").as_bytes());
            }
        }
        return out;
    }
    if key.alt {
        out.push(0x1b);
    }
    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
    out
}

fn encode_kitty(key: &KeyPress<'_>, mods: u8, flags: u8) -> String {
    let all = flags & REPORT_ALL != 0;
    let suffix = if mods > 1 { format!(";{mods}") } else { String::new() };
    if let Some(ch) = single_char(key.key) {
        let chord = key.ctrl || key.alt || key.meta;
        if !all && !(chord && flags & DISAMBIGUATE != 0) {
            // Flags that only add detail to `CSI u` leave plain text, and legacy chords, alone.
            return String::from_utf8(encode_legacy_char(key, ch, mods)).unwrap_or_default();
        }
        let base = match unshifted_codepoint(key) {
            0 => u32::from(ch),
            base => base,
        };
        let shifted = if flags & ALTERNATE_KEYS != 0 && key.shift && base != u32::from(ch) {
            format!(":{}", u32::from(ch))
        } else {
            String::new()
        };
        if all && flags & ASSOCIATED_TEXT != 0 && !chord && !ch.is_control() {
            let held = if mods > 1 { mods.to_string() } else { String::new() };
            return format!("\x1b[{base}{shifted};{held};{}u", u32::from(ch));
        }
        return format!("\x1b[{base}{shifted}{suffix}u");
    }
    let code = match key.key {
        "Enter" => Some((13, "\r")),
        "Tab" => Some((9, "\t")),
        "Backspace" => Some((127, "\x7f")),
        _ => None,
    };
    if let Some((code, plain)) = code {
        // These keep working at a shell prompt after a program leaves its flags behind.
        return if mods == 1 && !all { plain.to_owned() } else { format!("\x1b[{code}{suffix}u") };
    }
    if key.key == "Escape" {
        return if flags & (DISAMBIGUATE | REPORT_ALL) == 0 && mods == 1 {
            "\x1b".to_owned()
        } else {
            format!("\x1b[27{suffix}u")
        };
    }
    match named_key(key.key) {
        Some(Named::Letter(letter)) if mods > 1 => format!("\x1b[1{suffix}{letter}"),
        Some(Named::Letter(letter)) => format!("\x1b[{letter}"),
        Some(Named::Tilde(number)) => format!("\x1b[{number}{suffix}~"),
        None => String::new(),
    }
}

/// Whether `data` is only replies a terminal sends by itself (device attributes, cursor and mode
/// reports, colours, focus changes), not something the person typed (`isTerminalReport`).
pub fn is_terminal_report(data: &[u8]) -> bool {
    let mut rest = data;
    while !rest.is_empty() {
        let Some(len) = report_len(rest) else { return false };
        rest = rest.get(len..).unwrap_or_default();
    }
    !data.is_empty()
}

/// The length of the one report `data` starts with.
fn report_len(data: &[u8]) -> Option<usize> {
    let body = data.strip_prefix(b"\x1b")?;
    match body.first()? {
        b'[' => {
            let body = body.get(1..)?;
            if matches!(body.first(), Some(b'I' | b'O')) {
                return Some(3);
            }
            let marker = body.first().copied().filter(|b| matches!(b, b'?' | b'>' | b'='));
            let args = body.get(usize::from(marker.is_some())..)?;
            let digits = args.iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
            let (params, tail) = args.split_at(digits);
            let head = 2 + usize::from(marker.is_some()) + digits;
            match tail {
                [b'c' | b'n' | b'R' | b't', ..] => Some(head + 1),
                [b'$', b'y', ..] if matches!(marker, None | Some(b'?')) => Some(head + 2),
                [b'u', ..] if marker == Some(b'?') && !params.contains(&b';') => Some(head + 1),
                _ => None,
            }
        }
        b']' => {
            let end = body.iter().position(|b| matches!(b, 0x07 | 0x1b))?;
            match body.get(end..)? {
                [0x07, ..] => Some(end + 2),
                [0x1b, b'\\', ..] => Some(end + 3),
                _ => None,
            }
        }
        b'P' => {
            let end = body.iter().position(|b| *b == 0x1b)?;
            (body.get(end + 1) == Some(&b'\\')).then_some(end + 3)
        }
        _ => None,
    }
}

/// Copy: Cmd+C on macOS, Ctrl+C elsewhere (`isTerminalCopyShortcut`). It copies only while text
/// is selected; otherwise Ctrl+C stays the shell's interrupt.
pub fn is_terminal_copy_shortcut(key: &KeyPress<'_>, platform: Platform) -> bool {
    key.key.eq_ignore_ascii_case("c") && if platform == Platform::MacOs { key.meta } else { key.ctrl }
}

/// Paste: Cmd+V on macOS; Ctrl+Shift+V or Shift+Insert elsewhere (`isTerminalPasteShortcut`).
pub fn is_terminal_paste_shortcut(key: &KeyPress<'_>, platform: Platform) -> bool {
    let mac = platform == Platform::MacOs;
    if key.key == "Insert" && !mac {
        return key.shift && !key.ctrl && !key.meta;
    }
    key.key.eq_ignore_ascii_case("v") && if mac { key.meta } else { key.ctrl && key.shift }
}

/// Command chords belong to the app and the system: one the terminal has no use for must not type
/// its letter into the shell (`isTerminalHostReservedShortcut`). Ctrl chords stay terminal input.
pub fn is_terminal_host_reserved_shortcut(key: &KeyPress<'_>) -> bool {
    key.meta
}

/// Rows to scroll per step while a selection drag is held above `top` or below `bottom`: one at
/// the edge, faster with distance (`terminalSelectionAutoscrollRows`).
pub fn terminal_selection_autoscroll_rows(y: f32, top: f32, bottom: f32) -> isize {
    let distance = if y < top {
        y - top
    } else if y > bottom {
        y - bottom
    } else {
        return 0;
    };
    let ramp = (distance / SELECTION_AUTOSCROLL_RAMP_PX).clamp(-1.0, 1.0);
    (ramp.signum() + (ramp * (SELECTION_AUTOSCROLL_MAX_ROWS - 1.0)).round()) as isize
}
