//! What a person, at the window or on a paired phone, reads and answers of a chat's helpers: the
//! durable run list, the pending questions and a kept worktree.

use std::sync::Arc;

use aiden_json::Value;

use super::{DesktopSubagentRuntime, SubagentRunSnapshot, control_plane, snapshot_fields};

impl DesktopSubagentRuntime {
    /// The workspace, with its permission (`None` without a folder record), of a chat whose helpers
    /// a person answers: never a Bot's, an owned or an ephemeral chat.
    pub(crate) fn person_chat_workspace(&self, chat_id: &str) -> Option<(String, Option<String>)> {
        let meta = self.chats.get_meta(chat_id).ok().flatten()?;
        let text = |key: &str| meta.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
        let ephemeral = meta.get("ephemeral").and_then(Value::as_bool) == Some(true);
        let owned = meta.get("owner").is_some_and(|owner| !owner.is_null());
        if text("botId").is_some() || ephemeral || owned {
            return None;
        }
        let workspace_id = text("workspaceId").unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID).to_owned();
        let permission = self.workspace_permission(&workspace_id);
        Some((workspace_id, permission))
    }

    /// TS `subagents:escalations`: the chat's pending helper questions (none for a Bot,
    /// ephemeral or owned chat, or a workspace without access).
    pub fn pending_escalations(
        &self,
        chat_id: &str,
    ) -> Vec<aiden_subagents::escalation_v2::SubagentPendingEscalationView> {
        match self.person_chat_workspace(chat_id) {
            Some((workspace_id, permission)) if permission.as_deref() != Some("none") => {
                self.escalation_registry().list_pending_for_scope(chat_id, &workspace_id)
            }
            _ => Vec::new(),
        }
    }

    /// TS `subagents:answerEscalation` → `answerByHuman`: `Ok(true)` when the helper got the
    /// reply, `Ok(false)` when the question is no longer waiting.
    pub fn answer_escalation(
        &self,
        chat_id: &str,
        run_id: &str,
        escalation_id: &str,
        reply: &str,
    ) -> Result<bool, String> {
        let (workspace_id, permission) =
            self.person_chat_workspace(chat_id).ok_or_else(|| "Subagent chat is unavailable.".to_owned())?;
        if permission.is_none_or(|permission| permission == "none") {
            return Err("Workspace access is unavailable.".to_owned());
        }
        if aiden_subagents::escalation_v2::parse_subagent_escalation_reply(reply).is_none() {
            return Err("Reply must be 1..8,000 non-empty characters.".to_owned());
        }
        Ok(self.escalation_registry().answer_human(chat_id, &workspace_id, run_id, escalation_id, reply).is_ok())
    }

    /// `stopForChat(owner, runId)`: a Stop that comes from outside the window. A V2 run stops through
    /// the control plane, as the panel's own Stop does; an older one through [`Self::manage_stop`].
    pub(crate) async fn stop_for_chat(self: &Arc<Self>, chat_id: &str, run_id: &str) -> Result<(), String> {
        if control_plane::is_v2_run(self, chat_id, run_id) && control_plane::control_for(self).is_some() {
            let request = serde_json::json!({ "version": 2, "action": "stop", "runId": run_id });
            return control_plane::manage(self, chat_id, request).await.map(drop);
        }
        self.manage_stop(chat_id, run_id).map(drop)
    }

    /// `subagents:manage` `{ action: "discard_worktree" }`: removes a finished helper's kept worktree.
    pub(crate) async fn manage_discard_worktree(
        self: &Arc<Self>,
        chat_id: &str,
        run_id: &str,
        confirmed: bool,
    ) -> Result<(), String> {
        let request =
            serde_json::json!({ "version": 2, "action": "discard_worktree", "runId": run_id, "confirmed": confirmed });
        control_plane::manage(self, chat_id, request).await.map(drop)
    }

    /// `subagentWorkflowResumeEnabled()`.
    pub(crate) fn workflow_resume_enabled(&self) -> bool {
        aiden_subagents::feature_flag::subagent_workflow_resume_enabled(self.subagent_tools.env_map())
    }

    /// `subagentRunStore.listByChat(chatId)`, with each run as it is now: a live run's saved row
    /// is written once per state, and its snapshot here is newer.
    pub(crate) async fn saved_runs(&self, chat_id: &str) -> Result<Vec<SubagentRunSnapshot>, String> {
        let mut runs = match self.run_writer() {
            Some(core) => core.runs_by_chat(chat_id).await?,
            None => Vec::new(),
        };
        for live in self.snapshots_for_chat(chat_id) {
            let id = snapshot_fields(&live).run_id.to_owned();
            match runs.iter_mut().find(|run| snapshot_fields(run).run_id == id) {
                Some(saved) if snapshot_fields(&live).revision >= snapshot_fields(saved).revision => *saved = live,
                Some(_) => {}
                None => runs.push(live),
            }
        }
        Ok(runs)
    }
}
