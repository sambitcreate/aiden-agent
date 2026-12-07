//! Port of `renderer/lib/command-palette-recent.ts`: bounded, deduplicated recent command history.

use std::collections::HashSet;

use aiden_keymap::CommandId;
use serde_json::Value;

pub const COMMAND_PALETTE_RECENT_KEY: &str = "aiden.command-palette.recent.v1";
pub const COMMAND_PALETTE_RECENT_LIMIT: usize = 12;

/// Keeps only valid, unique [`CommandId`] entries up to [`COMMAND_PALETTE_RECENT_LIMIT`].
/// Any non-array value, unknown command string, or non-string entry (e.g. user text objects) is
/// dropped.
#[must_use]
pub fn normalize_recent_commands(value: &Value) -> Vec<CommandId> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let Some(id) = CommandId::parse(raw) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        result.push(id);
        if result.len() == COMMAND_PALETTE_RECENT_LIMIT {
            break;
        }
    }
    result
}

/// Promotes `command_id` to the front of recent history and caps at [`COMMAND_PALETTE_RECENT_LIMIT`].
#[must_use]
pub fn record_recent_command(current: &[CommandId], command_id: CommandId) -> Vec<CommandId> {
    let mut next = Vec::with_capacity((current.len() + 1).min(COMMAND_PALETTE_RECENT_LIMIT));
    next.push(command_id);
    for &item in current {
        if item == command_id {
            continue;
        }
        if next.len() == COMMAND_PALETTE_RECENT_LIMIT {
            break;
        }
        next.push(item);
    }
    next
}

/// Best-effort persistence of recent command IDs. Any storage error is swallowed so unavailable
/// storage can never block a palette command.
pub fn persist_recent_commands<E>(mut set_item: impl FnMut(&str, &str) -> Result<(), E>, commands: &[CommandId]) {
    let ids: Vec<&str> = commands.iter().map(|id| id.as_str()).collect();
    if let Ok(json) = serde_json::to_string(&ids) {
        drop(set_item(COMMAND_PALETTE_RECENT_KEY, &json));
    }
}
