//! What the turn that starts helpers may do itself (`generationPermission` in main's
//! `llm-client.ts`): its workspace's permission, never more than the limit a lead chat put on a
//! chat it started. Helpers, background helpers, retries and workflow stages get no more than this.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass, effective_approval_mode, workspace_approval_policy};
use aiden_approvals::run_approval::{ApprovalCeiling, with_approval_ceiling};
use aiden_chat_orchestration::child_chats::links::ChatLinkStore;
use aiden_config::PortableConfigStores;
use aiden_json::Value;
use aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission;
use aiden_subagents::capability_profile::inherited_subagent_read_tool_ceiling;

use super::DesktopSubagentRuntime;
use super::supervisor_bridge::workspace_permission_str;
use crate::turns::tools::WorkspaceTools;

/// The limits of the chats' turns.
#[derive(Default)]
pub(super) struct TurnPermissions {
    /// Which chats another chat started, and with which limit.
    links: OnceLock<Arc<ChatLinkStore>>,
    /// Chat id -> its current turn, and what that turn was allowed when it began.
    turns: Mutex<HashMap<String, (String, WorkspacePermission)>>,
}

/// `legacyAccessOf(policy)`: a workspace's policy as the permission helpers know. Never ask with
/// both Mac grants is full access; everything else asks.
pub(crate) fn permission_under(
    workspace: Option<&Value>,
    settings: Option<&Value>,
    limit: Option<&ApprovalCeiling>,
) -> WorkspacePermission {
    let mode = effective_approval_mode(settings, true);
    let policy = with_approval_ceiling(workspace_approval_policy(workspace, mode), limit);
    if policy.chat_only {
        WorkspacePermission::Read
    } else if policy.mode == ApprovalMode::Never
        && policy.mac_grants.contains(&MacGrantClass::Files)
        && policy.mac_grants.contains(&MacGrantClass::Shell)
    {
        WorkspacePermission::Full
    } else {
        WorkspacePermission::Ask
    }
}

/// The lower of two permissions.
pub(crate) fn lower(a: WorkspacePermission, b: WorkspacePermission) -> WorkspacePermission {
    match (a, b) {
        (WorkspacePermission::Read, _) | (_, WorkspacePermission::Read) => WorkspacePermission::Read,
        (WorkspacePermission::Ask, _) | (_, WorkspacePermission::Ask) => WorkspacePermission::Ask,
        (WorkspacePermission::Full, WorkspacePermission::Full) => WorkspacePermission::Full,
    }
}

/// `permission` as a launch saved it. A value this app does not know allows nothing.
pub(crate) fn saved_permission(permission: &str) -> WorkspacePermission {
    match permission {
        "full" => WorkspacePermission::Full,
        "ask" => WorkspacePermission::Ask,
        _ => WorkspacePermission::Read,
    }
}

impl DesktopSubagentRuntime {
    /// Connects what helpers share with chats: the record of chats that other chats started, whose
    /// limit binds their helpers, and the chats' web search.
    pub fn attach_chats(
        &self,
        links: &Arc<ChatLinkStore>,
        tools: &Arc<WorkspaceTools>,
        stores: &Arc<PortableConfigStores>,
    ) {
        drop(self.turn_permissions.links.set(Arc::clone(links)));
        self.subagent_tools.follow_web_search(tools, stores);
    }

    /// Notes what the turn now starting in `chat_id` may do. A lead that allows more while the turn
    /// runs does not widen it.
    pub(super) fn note_turn_permission(&self, chat_id: &str, generation_id: &str, workspace_id: &str) {
        let now = self.chat_permission(chat_id, workspace_id);
        let mut turns = self.turn_permissions.turns.lock().unwrap_or_else(PoisonError::into_inner);
        match turns.get_mut(chat_id) {
            Some((turn, allowed)) if turn == generation_id => *allowed = lower(*allowed, now),
            _ => drop(turns.insert(chat_id.to_owned(), (generation_id.to_owned(), now))),
        }
    }

    /// What the helpers of `generation_id` in `chat_id` may do at most, read when they start.
    pub(crate) fn turn_permission(
        &self,
        chat_id: &str,
        generation_id: &str,
        workspace_id: &str,
    ) -> WorkspacePermission {
        let now = self.chat_permission(chat_id, workspace_id);
        let turns = self.turn_permissions.turns.lock().unwrap_or_else(PoisonError::into_inner);
        match turns.get(chat_id) {
            Some((turn, allowed)) if turn == generation_id => lower(*allowed, now),
            _ => now,
        }
    }

    /// What `chat_id` may do in its workspace now, for a re-run that no turn of the chat starts.
    pub(super) fn chat_permission_limit(&self, chat_id: &str, workspace_id: Option<String>) -> String {
        let workspace_id = workspace_id.as_deref().unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID);
        workspace_permission_str(self.chat_permission(chat_id, workspace_id)).to_owned()
    }

    /// TS `inheritedSubagentReadToolCeiling(options.excludeToolNames)`: the read tools a chat's
    /// turn has itself, so its helpers get no more.
    pub(super) fn turn_read_tools(&self, chat_id: &str) -> Vec<String> {
        let excluded = self.turn_audiences().of(chat_id).excluded_tool_names.into_iter().collect();
        inherited_subagent_read_tool_ceiling(Some(&excluded)).into_iter().map(str::to_owned).collect()
    }

    /// What `chat_id` may do in `workspace_id` now, whichever turn asks.
    pub(crate) fn chat_permission(&self, chat_id: &str, workspace_id: &str) -> WorkspacePermission {
        let stores = self.subagent_tools.config_stores();
        let limit =
            self.turn_permissions.links.get().and_then(|links| {
                crate::child_chats::started_chat_approval_ceiling(links, &self.chats, stores, chat_id)
            });
        let settings = stores.settings.load().ok();
        let local = stores.local.load().ok();
        let workspace = local
            .as_ref()
            .and_then(|doc| doc.get("workspaces"))
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|ws| ws.get("id").and_then(Value::as_str) == Some(workspace_id)));
        permission_under(workspace, settings.as_ref().and_then(|doc| doc.get("settings")), limit.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use aiden_approvals::run_approval::ApprovalCeiling;

    use super::*;

    #[test]
    fn a_leads_limit_lowers_what_helpers_may_do_and_never_raises_it() {
        let full = aiden_json::json!({ "id": "ws", "permission": "full" });
        let limit = |mode, mac_grants, chat_only| ApprovalCeiling { mode, mac_grants, chat_only };
        let both = vec![MacGrantClass::Shell, MacGrantClass::Files];
        let under = |limit: &ApprovalCeiling| permission_under(Some(&full), None, Some(limit));

        assert_eq!(permission_under(Some(&full), None, None), WorkspacePermission::Full);
        assert_eq!(under(&limit(ApprovalMode::Never, both.clone(), false)), WorkspacePermission::Full);
        assert_eq!(under(&limit(ApprovalMode::Ask, both.clone(), false)), WorkspacePermission::Ask);
        assert_eq!(under(&limit(ApprovalMode::Never, vec![MacGrantClass::Files], false)), WorkspacePermission::Ask);
        assert_eq!(under(&limit(ApprovalMode::Never, both.clone(), true)), WorkspacePermission::Read);

        let ask = aiden_json::json!({ "id": "ws", "permission": "ask" });
        let widest = limit(ApprovalMode::Never, both, false);
        assert_eq!(permission_under(Some(&ask), None, Some(&widest)), WorkspacePermission::Ask);
        assert_eq!(saved_permission("something-new"), WorkspacePermission::Read);
    }
}
