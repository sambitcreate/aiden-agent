//! macOS virtual key codes for the non-modifier key of an accelerator
//! (`main/services/dictation-keycode.ts`).

fn is_modifier(part: &str) -> bool {
    matches!(
        part.to_ascii_lowercase().as_str(),
        "command" | "cmd" | "meta" | "control" | "ctrl" | "option" | "alt" | "altgr" | "shift" | "super"
    )
}

fn named_code(key_lower: &str) -> Option<u8> {
    match key_lower {
        "space" => Some(0x31),
        "return" | "enter" => Some(0x24),
        "tab" => Some(0x30),
        "escape" => Some(0x35),
        _ => None,
    }
}

fn single_char_code(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match ch.to_ascii_lowercase() {
        'a' => Some(0x00),
        's' => Some(0x01),
        'd' => Some(0x02),
        'f' => Some(0x03),
        'h' => Some(0x04),
        'g' => Some(0x05),
        'z' => Some(0x06),
        'x' => Some(0x07),
        'c' => Some(0x08),
        'v' => Some(0x09),
        'b' => Some(0x0b),
        'q' => Some(0x0c),
        'w' => Some(0x0d),
        'e' => Some(0x0e),
        'r' => Some(0x0f),
        'y' => Some(0x10),
        't' => Some(0x11),
        'o' => Some(0x1f),
        'u' => Some(0x20),
        'i' => Some(0x22),
        'p' => Some(0x23),
        'l' => Some(0x25),
        'j' => Some(0x26),
        'k' => Some(0x28),
        'n' => Some(0x2d),
        'm' => Some(0x2e),
        '1' => Some(0x12),
        '2' => Some(0x13),
        '3' => Some(0x14),
        '4' => Some(0x15),
        '5' => Some(0x17),
        '6' => Some(0x16),
        '7' => Some(0x1a),
        '8' => Some(0x1c),
        '9' => Some(0x19),
        '0' => Some(0x1d),
        _ => None,
    }
}

/// Primary (non-modifier) macOS virtual key code for an Electron accelerator, or `None`.
#[must_use]
pub fn accelerator_primary_mac_key_code(accelerator: Option<&str>) -> Option<u8> {
    let accel = accelerator?;
    let key = accel.split('+').map(str::trim).rfind(|part| !part.is_empty() && !is_modifier(part))?;
    let lower = key.to_ascii_lowercase();
    if let Some(code) = named_code(&lower) {
        return Some(code);
    }
    single_char_code(key)
}
