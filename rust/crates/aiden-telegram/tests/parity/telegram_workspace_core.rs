//! port-of: main/services/telegram/telegram-workspace-core.test.ts

use aiden_telegram::types::TelegramWorkspaceRef;
use aiden_telegram::workspace_core::{is_telegram_folder_workspace, telegram_workspace_selection_id};
use serde_json::json;

/// ts: telegramWorkspaceSelectionId trims a non-empty workspace id
#[test]
fn trims_non_empty_workspace_id() {
    assert_eq!(telegram_workspace_selection_id(Some(&json!("  workspace-a  "))), Some("workspace-a".to_owned()));
}

/// ts: telegramWorkspaceSelectionId clears non-string and blank values
#[test]
fn clears_non_string_and_blank_values() {
    assert_eq!(telegram_workspace_selection_id(None), None);
    assert_eq!(telegram_workspace_selection_id(Some(&json!("  "))), None);
    assert_eq!(telegram_workspace_selection_id(Some(&json!(12))), None);
}

/// ts: isTelegramFolderWorkspace accepts only a configured folder workspace
#[test]
fn accepts_only_configured_folder_workspace() {
    assert!(is_telegram_folder_workspace(Some(&TelegramWorkspaceRef {
        id: "w1".into(),
        name: "Aiden".into(),
        folder_path: Some("/tmp/aiden".into()),
    })));
    assert!(!is_telegram_folder_workspace(Some(&TelegramWorkspaceRef {
        id: "w2".into(),
        name: "Scratch".into(),
        folder_path: None,
    })));
    assert!(!is_telegram_folder_workspace(None));
}
