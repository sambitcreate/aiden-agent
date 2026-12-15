//! Port of `main/services/telegram/telegram-workspace-core.ts`.

use serde_json::Value;

use crate::types::TelegramWorkspaceRef;

/// Normalize an optional persisted Telegram workspace selection.
pub fn telegram_workspace_selection_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.is_empty() { None } else { Some(text.to_owned()) }
}

/// A Telegram project turn requires a workspace with a real folder root.
pub fn is_telegram_folder_workspace(workspace: Option<&TelegramWorkspaceRef>) -> bool {
    workspace.and_then(|w| w.folder_path.as_deref()).is_some_and(|p| !p.is_empty())
}
