//! Computer Use key chords: the parser half of `main/services/computer-use/safety.ts`
//! (`parseComputerUseKeyChord`) that the Bot rules classifier reads.

/// One parsed key chord: exactly one non-modifier key plus its modifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKeyChord {
    /// The non-modifier key, lower-case and alias-expanded.
    pub key: String,
    /// The modifiers, in [`MODIFIER_ORDER`] order, each once.
    pub modifiers: Vec<String>,
}

/// Why a key chord was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyChordError {
    /// The chord was not a non-empty string.
    #[error("key requires a non-empty keys chord.")]
    Empty,
    /// The chord did not name exactly one non-modifier key.
    #[error("keys must contain exactly one non-modifier key.")]
    KeyCount,
    /// A blocked destructive system shortcut.
    #[error("That destructive system shortcut is blocked by Aiden.")]
    BlockedCombo,
}

/// The key-chord modifier order (`MODIFIER_ORDER`).
pub const MODIFIER_ORDER: [&str; 6] = ["ctrl", "option", "shift", "cmd", "fn", "win"];

const BLOCKED_KEY_COMBOS: &[&[&str]] = &[
    &["cmd", "q"],
    &["cmd", "shift", "backspace"],
    &["cmd", "shift", "delete"],
    &["cmd", "option", "backspace"],
    &["cmd", "ctrl", "q"],
    &["cmd", "shift", "q"],
    &["cmd", "option", "shift", "q"],
    &["win", "l"],
    &["ctrl", "option", "delete"],
    &["ctrl", "option", "del"],
    &["option", "f4"],
];

fn alias(part: &str) -> &str {
    match part {
        "command" => "cmd",
        "control" => "ctrl",
        "alt" => "option",
        "windows" | "super" | "meta" => "win",
        "⌘" => "cmd",
        "⌥" => "option",
        other => other,
    }
}

fn is_modifier(part: &str) -> bool {
    matches!(part, "cmd" | "ctrl" | "option" | "shift" | "fn" | "win")
}

fn modifier_rank(modifier: &str) -> usize {
    MODIFIER_ORDER.iter().position(|entry| *entry == modifier).unwrap_or(MODIFIER_ORDER.len())
}

/// Parse a Computer Use `keys` chord: `cmd+shift+d`, `return`, `⌘+k`.
pub fn parse_computer_use_key_chord(value: &str) -> Result<ParsedKeyChord, KeyChordError> {
    if value.trim().is_empty() {
        return Err(KeyChordError::Empty);
    }
    let parts: Vec<String> = value
        .split('+')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .map(|part| alias(&part).to_owned())
        .collect();
    let keys: Vec<&String> = parts.iter().filter(|part| !is_modifier(part)).collect();
    if keys.len() != 1 {
        return Err(KeyChordError::KeyCount);
    }
    for blocked in BLOCKED_KEY_COMBOS {
        if blocked.iter().all(|part| parts.iter().any(|candidate| candidate == part)) {
            return Err(KeyChordError::BlockedCombo);
        }
    }
    let mut modifiers: Vec<String> = Vec::new();
    for part in &parts {
        if is_modifier(part) && !modifiers.contains(part) {
            modifiers.push(part.clone());
        }
    }
    modifiers.sort_by_key(|modifier| modifier_rank(modifier));
    Ok(ParsedKeyChord { key: keys[0].clone(), modifiers })
}
