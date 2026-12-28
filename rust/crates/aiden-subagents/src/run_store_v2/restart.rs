//! What a restart does to a saved workflow (`reconcileWorkflowRunAfterRestart`,
//! `main/services/subagents/workflow-reuse-core.ts`).

use super::{SubagentRunStoreError, SubagentRunStoreV2, WORKFLOW_AUTO_RESUME_SCAN_LIMIT, WorkflowRunRecordV2};

impl SubagentRunStoreV2 {
    /// `listInterruptedWorkflowRuns`: the workflows a restart cut off, newest progress first, ties
    /// by workflow id.
    pub async fn list_interrupted_workflow_runs(
        &self,
        limit: usize,
    ) -> Result<Vec<WorkflowRunRecordV2>, SubagentRunStoreError> {
        let mut guard = self.inner.lock().await;
        Self::require_initialized(&guard)?;
        self.read_inner(&mut guard, false).await?;
        let saved = guard.cache.as_ref().and_then(|cached| cached.database.workflows.as_deref()).unwrap_or(&[]);
        let mut list: Vec<WorkflowRunRecordV2> = saved
            .iter()
            .filter(|w| w.state == "interrupted" && !guard.deleted_chats.contains(&w.chat_id))
            .cloned()
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.workflow_id.cmp(&b.workflow_id)));
        list.truncate(limit.clamp(1, WORKFLOW_AUTO_RESUME_SCAN_LIMIT));
        Ok(list)
    }
}

/// A workflow the closed app was still running becomes `interrupted`, and no claim of the closed
/// app survives. `updated_at` stays the time of its last real progress: the 24-hour automatic
/// resume counts from there, so a workflow that stopped weeks ago never looks fresh.
pub(super) fn workflow_after_restart(record: &WorkflowRunRecordV2, restart_time: i64) -> WorkflowRunRecordV2 {
    let mut next = record.clone();
    next.active_claim = None;
    if matches!(next.state.as_str(), "queued" | "running" | "starting") {
        "interrupted".clone_into(&mut next.state);
        next.extra.insert("finishedAt".to_owned(), next.updated_at.max(restart_time).into());
    }
    next
}
