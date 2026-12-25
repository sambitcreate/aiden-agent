//! Which computer a Bot should use, as the settings card, `update_bot` and the computer host all
//! read it (the assign-target half of `renderer/shared/bot-computers.ts`; the rest is in
//! `aiden-bot-computers`).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `BOT_COMPUTER_SHARED_ID`: the id of the computer Bots share.
pub const BOT_COMPUTER_SHARED_ID: &str = "shared";
/// `BOT_COMPUTER_SHARED_DEFAULT_NAME`: its name until someone renames it.
pub const BOT_COMPUTER_SHARED_DEFAULT_NAME: &str = "Shared computer";

/// `BotComputerKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotComputerKind {
    /// Any Bot may use it, one at a time.
    Shared,
    /// Made for one Bot.
    Dedicated,
}

/// `BotComputerAssignTarget`: which computer to put a Bot on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotComputerAssignTarget {
    /// The shared one, made first if there is none.
    Shared,
    /// One that exists.
    #[serde(rename_all = "camelCase")]
    Existing {
        /// Its id.
        computer_id: String,
    },
    /// A new one, for this Bot.
    New {
        /// Its name; one is made up without it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

/// Names JavaScript objects already answer to, which earlier files could never hold as an id.
const RESERVED_KEYS: [&str; 9] = [
    "__proto__",
    "constructor",
    "prototype",
    "tostring",
    "tolocalestring",
    "valueof",
    "hasownproperty",
    "isprototypeof",
    "propertyisenumerable",
];
static FORMATTING_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\p{Cf}").ok());

/// Whether a key read from a file names something Aiden could have written.
pub fn is_safe_bot_computer_key(key: &str) -> bool {
    !key.is_empty() && !RESERVED_KEYS.contains(&key.to_ascii_lowercase().as_str())
}

/// `parseBotComputerId`: a computer id as Aiden makes them.
pub fn parse_bot_computer_id(value: &str) -> Result<String, String> {
    let (first, rest) = value.as_bytes().split_first().map_or((b' ', &[][..]), |(first, rest)| (*first, rest));
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let shaped = plain(first) && rest.len() < 64 && rest.iter().all(|&byte| plain(byte) || matches!(byte, b'_' | b'-'));
    if shaped && is_safe_bot_computer_key(value) {
        Ok(value.to_owned())
    } else {
        Err("Invalid computer id.".to_owned())
    }
}

/// `parseBotComputerName`: a name a person gave a computer.
pub fn parse_bot_computer_name(value: &str) -> Result<String, String> {
    let name = value.trim();
    if !(1..=64).contains(&name.encode_utf16().count()) {
        return Err("Computer name must be 1–64 characters.".to_owned());
    }
    if FORMATTING_RE.as_ref().is_none_or(|formatting| formatting.is_match(name)) {
        return Err("Computer name cannot contain formatting characters.".to_owned());
    }
    if name.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err("Computer name cannot contain control characters.".to_owned());
    }
    Ok(name.to_owned())
}

/// `parseBotComputerAssignTarget`.
pub fn parse_bot_computer_assign_target(value: &Value) -> Result<BotComputerAssignTarget, String> {
    let input = value.as_object().ok_or("Computer target must be an object.")?;
    let only = |allowed: &str| input.keys().all(|key| key == "kind" || key == allowed);
    match input.get("kind").and_then(Value::as_str) {
        Some("shared") if input.len() == 1 => Ok(BotComputerAssignTarget::Shared),
        Some("shared") => Err("Shared computer target accepts no extra fields.".to_owned()),
        Some("existing") if only("computerId") => {
            let id = input.get("computerId").and_then(Value::as_str).unwrap_or_default();
            Ok(BotComputerAssignTarget::Existing { computer_id: parse_bot_computer_id(id)? })
        }
        Some("existing") => Err("Existing computer target accepts only kind and computerId.".to_owned()),
        Some("new") if only("name") => match input.get("name") {
            None => Ok(BotComputerAssignTarget::New { name: None }),
            Some(name) => {
                let name = name.as_str().ok_or("Computer name must be a string.")?;
                Ok(BotComputerAssignTarget::New { name: Some(parse_bot_computer_name(name)?) })
            }
        },
        Some("new") => Err("New computer target accepts only kind and optional name.".to_owned()),
        _ => Err("Computer target kind must be \"shared\", \"existing\", or \"new\".".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_is_one_aiden_could_have_made() {
        for id in ["shared", "a", "0-x_9", &"a".repeat(64)] {
            assert_eq!(parse_bot_computer_id(id).as_deref(), Ok(id));
        }
        for id in ["", "-a", "_a", "A", "a.b", "../a", "a b", "é", "constructor", &"a".repeat(65)] {
            assert!(parse_bot_computer_id(id).is_err(), "{id}");
        }
    }
}
