//! port-of: renderer/lib/command-palette-recent.test.ts

use aiden_keymap::CommandId;
use aiden_shell_core::command_palette_recent::{
    COMMAND_PALETTE_RECENT_LIMIT, normalize_recent_commands, persist_recent_commands, record_recent_command,
};
use serde_json::json;

/// ts: recent palette history keeps only unique command ids and no user text
#[test]
fn recent_palette_history_keeps_only_unique_command_ids_and_no_user_text() {
    assert_eq!(
        normalize_recent_commands(&json!([
            "chat.new",
            "not-a-command",
            "settings.open",
            "chat.new",
            { "query": "private workspace name" }
        ])),
        vec![CommandId::ChatNew, CommandId::SettingsOpen],
    );
}

/// ts: recording promotes a command and caps local history
#[test]
fn recording_promotes_a_command_and_caps_local_history() {
    let mut recent = normalize_recent_commands(&json!(["chat.new", "settings.open", "terminal.toggle"]));
    recent = record_recent_command(&recent, CommandId::SettingsOpen);
    assert_eq!(&recent[..3], &[CommandId::SettingsOpen, CommandId::ChatNew, CommandId::TerminalToggle],);

    let jumps = [
        CommandId::ChatJump1,
        CommandId::ChatJump2,
        CommandId::ChatJump3,
        CommandId::ChatJump4,
        CommandId::ChatJump5,
        CommandId::ChatJump6,
        CommandId::ChatJump7,
        CommandId::ChatJump8,
        CommandId::ChatJump9,
    ];
    for id in jumps {
        recent = record_recent_command(&recent, id);
    }
    assert!(recent.len() <= COMMAND_PALETTE_RECENT_LIMIT);
}

/// ts: unavailable local storage cannot block a palette command
#[test]
fn unavailable_local_storage_cannot_block_a_palette_command() {
    persist_recent_commands(
        |_key, _value| Err::<(), _>("QuotaExceededError: Storage is full"),
        &[CommandId::SettingsOpen],
    );
}
