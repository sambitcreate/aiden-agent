//! port-of: renderer/lib/telegram-workspace-options.test.ts

use aiden_telegram::types::TelegramWorkspaceRef;
use aiden_telegram::workspace_options::{
    TELEGRAM_ASSISTANT_ONLY_VALUE, TelegramWorkspaceOption, telegram_workspace_options,
};

/// ts: Telegram workspace options include assistant-only and configured folders
#[test]
fn telegram_workspace_options_include_assistant_only_and_configured_folders() {
    let workspaces = vec![
        TelegramWorkspaceRef { id: "folder".into(), name: "Aiden".into(), folder_path: Some("/tmp/aiden".into()) },
        TelegramWorkspaceRef { id: "scratch".into(), name: "Scratch".into(), folder_path: None },
    ];
    assert_eq!(
        telegram_workspace_options(&workspaces, None),
        vec![
            TelegramWorkspaceOption {
                value: TELEGRAM_ASSISTANT_ONLY_VALUE.into(),
                label: "Assistant-only mode".into(),
                unavailable: false,
            },
            TelegramWorkspaceOption {
                value: "folder".into(), label: "Aiden — /tmp/aiden".into(), unavailable: false
            },
        ]
    );
}

/// ts: Telegram workspace options retain an unavailable saved selection
#[test]
fn telegram_workspace_options_retain_unavailable_saved_selection() {
    assert_eq!(
        telegram_workspace_options(&[], Some("missing")),
        vec![
            TelegramWorkspaceOption {
                value: TELEGRAM_ASSISTANT_ONLY_VALUE.into(),
                label: "Assistant-only mode".into(),
                unavailable: false,
            },
            TelegramWorkspaceOption {
                value: "missing".into(),
                label: "Selected workspace is unavailable".into(),
                unavailable: true,
            },
        ]
    );
}
