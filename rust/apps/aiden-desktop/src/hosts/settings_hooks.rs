//! What Settings → Hooks asks of the hook service.

use crate::app::App;

impl App {
    /// The Settings → Hooks requests, over this window's service and workspaces.
    pub(super) fn hook_handlers(&self) -> aiden_hooks::HookHandlers {
        let service = self.hooks.clone();
        let workspaces: Vec<aiden_hooks::HooksWorkspaceLabel> = self
            .workspaces
            .iter()
            .filter_map(|w| {
                let root = w.folder_path.as_ref()?;
                if w.no_workspace || w.managed_worktree {
                    return None;
                }
                Some(aiden_hooks::HooksWorkspaceLabel { workspace_root: root.clone(), name: w.name.clone() })
            })
            .collect();
        let mut env = std::collections::BTreeMap::new();
        if let Some(v) = self.env.env_snapshot.get("AIDEN_HOOKS") {
            env.insert("AIDEN_HOOKS".to_owned(), v.to_owned());
        }
        aiden_hooks::HookHandlers::new(aiden_hooks::HookHandlerDeps {
            service: std::sync::Arc::new(move || Some(service.clone())),
            workspaces: std::sync::Arc::new(move || workspaces.clone()),
            broadcast: std::sync::Arc::new(|_| crate::chat_hooks::invalidate_overview()),
            env,
            hooks_supported: std::sync::Arc::new(super::settings::hooks_supported),
            require_sender: std::sync::Arc::new(|| Ok(())),
        })
    }
}

/// Whether a request that answers `{ ok, reason }` was accepted.
pub(super) fn accepted(value: &serde_json::Value) -> Result<(), String> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(value.get("reason").and_then(serde_json::Value::as_str).unwrap_or("Invalid hooks request.").to_owned())
    }
}
