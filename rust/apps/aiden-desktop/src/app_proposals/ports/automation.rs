//! `aiden_propose_automation`.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_chat_orchestration::app_tools::automation::{AutomationProposePort, HookDraft, PreparedHook, SavedHook};
use aiden_chat_orchestration::app_tools::skill::FileScope;
use aiden_hooks::service::{HookOrigin, HookProposalInput};
use aiden_hooks::types::{HookScope, HookStatus, ListingEvent};
use aiden_subagent_tools::workflow::resources::is_valid_workflow_resource_name;
use aiden_subagent_tools::workflow::script_ast::validate_workflow_script_ast;

use super::super::commit::hook_scope_name;
use super::super::host::Host;
use crate::hosts::settings::run_hooks_async;

/// Hooks, agents, watchdogs and workflows, seen from one chat.
pub struct AutomationPort {
    pub host: Arc<Host>,
    pub chat_id: String,
    pub workspace_id: Option<String>,
    /// The workspace's folder, when this chat may write in it.
    pub folder: Option<PathBuf>,
}

impl AutomationPort {
    fn root(&self) -> Option<String> {
        self.folder.as_ref().map(|folder| folder.to_string_lossy().into_owned())
    }
}

impl AutomationProposePort for AutomationPort {
    fn hook(&self, id: &str) -> Result<Option<SavedHook>, String> {
        let scopes = aiden_hooks::config::hook_scopes_for(self.root().as_deref(), None, Some(&self.chat_id));
        let hooks = run_hooks_async(self.host.hooks.list_hooks(Some(&scopes)))?.hooks;
        let found = hooks.into_iter().find(|hook| hook.id == id && hook.status != HookStatus::Unsupported);
        Ok(found.map(|hook| SavedHook {
            event: match hook.event {
                ListingEvent::Known(event) => event.as_str(),
                ListingEvent::Unknown => "unknown",
            }
            .to_owned(),
            scope: hook_scope_name(&hook.scope).to_owned(),
            workspace_id: self.workspace_id.clone().filter(|_| matches!(hook.scope, HookScope::Workspace { .. })),
            id: hook.id,
            name: Some(hook.name).filter(|name| !name.is_empty()),
            matcher: Some(hook.matcher).filter(|matcher| !matcher.is_empty()),
            env_allow: hook.handler.env_allow.unwrap_or_default(),
            command: hook.handler.command,
            digest: hook.digest,
        }))
    }

    fn prepare_hook(&self, draft: &HookDraft) -> Result<PreparedHook, String> {
        let root = self.root().ok_or("Workspace-scoped hooks require an active writable folder workspace.")?;
        let mut handler = serde_json::json!({
            "type": "command",
            "command": draft.command,
            "timeout": draft.timeout_seconds,
        });
        if let Some(fail_closed) = draft.fail_closed {
            handler["failClosed"] = fail_closed.into();
        }
        let proposal = run_hooks_async(self.host.hooks.propose_hook(HookProposalInput {
            scope: HookScope::Workspace { workspace_root: root },
            event: draft.event.clone(),
            matcher: draft.matcher.clone().filter(|matcher| !matcher.is_empty()),
            handler: Some(handler),
            name: draft.name.clone().filter(|name| !name.is_empty()),
            existing_id: None,
            delete: false,
            origin: HookOrigin::Agent,
        }))?;
        Ok(PreparedHook {
            proposal_id: proposal.id,
            digest: proposal.digest,
            warnings: proposal.warnings,
            script_files: proposal.script_files.unwrap_or_default(),
        })
    }

    fn check_workflow(&self, name: &str, source: &str) -> Result<(), String> {
        if !is_valid_workflow_resource_name(name) {
            return Err(format!("Invalid workflow name \"{name}\"."));
        }
        validate_workflow_script_ast(source).map(drop).map_err(|error| error.to_string())
    }

    fn exists(&self, scope: FileScope, relative_path: &str) -> Result<bool, String> {
        let root = match scope {
            FileScope::Global => Some(self.host.home.as_path()),
            FileScope::Workspace => self.folder.as_deref(),
        };
        Ok(Host::exists(root, relative_path))
    }
}
