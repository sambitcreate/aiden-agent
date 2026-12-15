//! Port of `renderer/lib/telegram-workspace-options.ts`.

use crate::types::TelegramWorkspaceRef;

/// Sentinel value representing assistant-only mode (no project workspace).
pub const TELEGRAM_ASSISTANT_ONLY_VALUE: &str = "__none__";

/// One option in the Telegram Settings workspace picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramWorkspaceOption {
    pub value: String,
    pub label: String,
    pub unavailable: bool,
}

/// Build the workspace selector options for Telegram settings, retaining an
/// unavailable saved selection so the user can see and change it.
pub fn telegram_workspace_options(
    workspaces: &[TelegramWorkspaceRef],
    selected_id: Option<&str>,
) -> Vec<TelegramWorkspaceOption> {
    let mut options = Vec::with_capacity(workspaces.len() + 2);
    options.push(TelegramWorkspaceOption {
        value: TELEGRAM_ASSISTANT_ONLY_VALUE.to_owned(),
        label: "Assistant-only mode".to_owned(),
        unavailable: false,
    });
    for workspace in workspaces {
        if let Some(folder_path) = workspace.folder_path.as_deref().filter(|p| !p.is_empty()) {
            options.push(TelegramWorkspaceOption {
                value: workspace.id.clone(),
                label: format!("{} — {folder_path}", workspace.name),
                unavailable: false,
            });
        }
    }

    if let Some(selected) = selected_id.filter(|s| !s.is_empty())
        && !options.iter().any(|option| option.value == selected)
    {
        options.push(TelegramWorkspaceOption {
            value: selected.to_owned(),
            label: "Selected workspace is unavailable".to_owned(),
            unavailable: true,
        });
    }

    options
}
