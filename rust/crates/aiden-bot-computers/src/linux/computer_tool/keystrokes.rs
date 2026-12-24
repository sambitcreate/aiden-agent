//! The keys a Bot's `type`, `key` and held modifiers press (`computer-keystrokes.ts`).

use aiden_computer_use::safety::parse_computer_use_key_chord;
use aiden_json::Value as AidenValue;
use serde_json::Value;

use crate::keysyms::{KeyStroke, chord_key_strokes, text_key_strokes, xk};

const CONTROL_CHARACTER: &str = "Control characters can't be typed; send Return or Tab with key.";

/// Error from the type/key keystroke helpers (`BotComputerKeyError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotComputerKeyError(pub String);

impl std::fmt::Display for BotComputerKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for BotComputerKeyError {}

fn key_error(message: String) -> BotComputerKeyError {
    if message.starts_with("Control characters") {
        BotComputerKeyError(CONTROL_CHARACTER.to_owned())
    } else {
        BotComputerKeyError(message)
    }
}

/// Each character down then up, with Shift held around shifted ones; refuses line breaks and tabs.
pub fn bot_computer_text_strokes(text: &str) -> Result<Vec<KeyStroke>, BotComputerKeyError> {
    if text.contains('\n') || text.contains('\r') || text.contains('\t') {
        return Err(BotComputerKeyError(
            "Typed text can't contain line breaks or tabs: type each line, then send Return or Tab with key."
                .to_owned(),
        ));
    }
    text_key_strokes(text).map_err(key_error)
}

const MODIFIER_ORDER: &[&str] = &["ctrl", "option", "shift", "cmd"];

/// Keysyms to hold for a click or drag's modifiers, in a fixed order.
pub fn bot_computer_modifier_keysyms(modifiers: Option<&Vec<Value>>) -> Result<Vec<u32>, BotComputerKeyError> {
    let Some(modifiers) = modifiers else {
        return Ok(Vec::new());
    };
    if modifiers.is_empty() {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = Vec::new();
    for raw in modifiers {
        let raw = raw.as_str().unwrap_or("").trim().to_lowercase();
        let alias = match raw.as_str() {
            "command" => "cmd",
            "control" => "ctrl",
            "alt" => "option",
            other => other,
        };
        if !names.iter().any(|n| n == alias) {
            names.push(alias.to_owned());
        }
    }
    names.sort_by_key(|name| MODIFIER_ORDER.iter().position(|m| m == name).unwrap_or(MODIFIER_ORDER.len()));
    let mut keysyms = Vec::with_capacity(names.len());
    for modifier in names {
        let keysym = match modifier.as_str() {
            "ctrl" => xk::Control_L,
            "option" => xk::Alt_L,
            "shift" => xk::Shift_L,
            // Command is Ctrl on a Linux computer.
            "cmd" => xk::Control_L,
            "win" => xk::Super_L,
            _ => return Err(BotComputerKeyError(format!("The {modifier} key can't be sent to a Bot computer."))),
        };
        if !keysyms.contains(&keysym) {
            keysyms.push(keysym);
        }
    }
    Ok(keysyms)
}

/// A chord such as `ctrl+shift+t` or `return`: modifiers down in order, the key down and up, then
/// the modifiers up in reverse. Command (`cmd`) is Ctrl.
pub fn bot_computer_chord_strokes(chord: &str) -> Result<Vec<KeyStroke>, BotComputerKeyError> {
    chord_key_strokes(chord).map_err(key_error)
}

fn caret_edit(chord: &str) -> Option<&'static str> {
    let parsed = parse_computer_use_key_chord(Some(&AidenValue::from(chord))).ok()?;
    if !parsed.modifiers.iter().all(|m| m == "shift") {
        return None;
    }
    if parsed.key.chars().count() == 1 {
        return Some("types");
    }
    if matches!(parsed.key.as_str(), "backspace" | "delete" | "del" | "forwarddelete") {
        return Some("erases");
    }
    None
}

/// Whether a chord only edits text at the caret, with no modifier but Shift.
pub fn bot_computer_chord_edits_text(chord: &str) -> bool {
    caret_edit(chord).is_some()
}

/// Whether a chord is a plain Backspace or Delete (Shift aside).
pub fn bot_computer_chord_erases(chord: &str) -> bool {
    caret_edit(chord) == Some("erases")
}
