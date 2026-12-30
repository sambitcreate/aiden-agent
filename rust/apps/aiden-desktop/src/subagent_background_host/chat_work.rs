//! A started chat's background helpers, as the chat that started it waits for them and stops them.

use std::sync::PoisonError;

use aiden_chat_orchestration::child_chats::work_ledger::ChildChatHelper;
use aiden_subagents::control_v2::SubagentControlChatScope;
use aiden_subagents::wire::SubagentRunStateV2;

use super::DesktopBackgroundHost;

impl DesktopBackgroundHost {
    pub(crate) async fn chat_helpers(&self, chat_id: &str) -> Vec<ChildChatHelper> {
        let runs = self.lifecycle.list().await.unwrap_or_default();
        let launches = self.launches.lock().unwrap_or_else(PoisonError::into_inner);
        runs.into_iter()
            .filter(|run| run.snapshot.chat_id == chat_id)
            .map(|run| {
                let state = run.snapshot.state;
                let told = run.notice_delivered == Some(true);
                // Its end is saved a moment before its notice is owed.
                let ending = !told
                    && matches!(
                        state,
                        SubagentRunStateV2::Completed | SubagentRunStateV2::Failed | SubagentRunStateV2::TimedOut
                    )
                    && launches.contains_key(&run.snapshot.run_id);
                ChildChatHelper {
                    active: state.is_active() || ending,
                    told,
                    run_id: run.snapshot.run_id,
                    workspace_id: run.snapshot.workspace_id,
                }
            })
            .collect()
    }

    pub(crate) fn has_pending_notice(&self, chat_id: &str) -> bool {
        self.notices.has_pending(chat_id)
    }

    pub(crate) async fn mark_stopped_by_caller(&self, chat_id: &str, helper: &ChildChatHelper) {
        let scope = SubagentControlChatScope { chat_id: chat_id.to_owned(), workspace_id: helper.workspace_id.clone() };
        if let Err(error) = self.notices.mark_stopped_by_caller(&scope, &helper.run_id).await {
            eprintln!(
                "subagents: Could not take back a stopped helper's notice: {}",
                aiden_shared::redaction::redact_diagnostic_text(&error.to_string())
            );
        }
    }
}
