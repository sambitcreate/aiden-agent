//! TS `background-subagent-runtime-core.ts` `manageForChat({ action: "discard_worktree" })` and
//! `readWorktreeDiff(scope, runId)`: a background run reads or discards only the managed worktree
//! it owns. A run with no worktree record of its own falls back to an ancestor's record only when
//! it carries an explicit `worktreeOwnerRunId` (a detached foreground run) whose record is in the
//! same chat and workspace and on the branch its own summary names; a resumed run that merely
//! descends from the ancestor never reaches it.

use std::sync::Arc;

use aiden_subagents::background_runtime::{BackgroundSubagentLifecycleV2, background_status_proof};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::wire::{SubagentRunSnapshotV2, SubagentWorktreeDisposition, SubagentWorktreeSummary};
use futures_util::future::BoxFuture;

use crate::worktree_manager::{SubagentWorktreeDiff, SubagentWorktreeManager};

/// TS `MAX_MANAGEMENT_CAS_ATTEMPTS`.
const MAX_MANAGEMENT_CAS_ATTEMPTS: usize = 3;

/// The ownership fields of one managed worktree record (TS `getRecord(runId)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWorktreeRecordView {
    pub chat_id: String,
    pub workspace_id: String,
    pub branch: String,
}

/// TS `dependencies.worktreeManager` as the background runtime uses it.
pub trait BackgroundWorktreeManagerPort: Send + Sync {
    fn get_record<'a>(&'a self, run_id: &'a str)
    -> BoxFuture<'a, Result<Option<BackgroundWorktreeRecordView>, String>>;
    fn read_worktree_diff<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
        workspace_id: &'a str,
    ) -> BoxFuture<'a, Result<SubagentWorktreeDiff, String>>;
    fn discard_worktree<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
        workspace_id: &'a str,
        confirmed: bool,
    ) -> BoxFuture<'a, Result<SubagentWorktreeSummary, String>>;
}

impl BackgroundWorktreeManagerPort for SubagentWorktreeManager {
    fn get_record<'a>(
        &'a self,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<BackgroundWorktreeRecordView>, String>> {
        Box::pin(async move {
            Ok(self.get_record(run_id).await?.map(|record| BackgroundWorktreeRecordView {
                chat_id: record.chat_id,
                workspace_id: record.workspace_id,
                branch: record.managed_worktree.branch,
            }))
        })
    }

    fn read_worktree_diff<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
        workspace_id: &'a str,
    ) -> BoxFuture<'a, Result<SubagentWorktreeDiff, String>> {
        Box::pin(self.read_worktree_diff(run_id, chat_id, workspace_id))
    }

    fn discard_worktree<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
        workspace_id: &'a str,
        confirmed: bool,
    ) -> BoxFuture<'a, Result<SubagentWorktreeSummary, String>> {
        Box::pin(self.discard_worktree(run_id, chat_id, workspace_id, confirmed))
    }
}

/// `(chatId, workspaceId)` of the requesting chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWorktreeScope {
    pub chat_id: String,
    pub workspace_id: String,
}

fn in_scope(run: &BackgroundSubagentRunV2, scope: &BackgroundWorktreeScope) -> bool {
    run.manifest.authority.chat_id == scope.chat_id && run.manifest.authority.workspace_id == scope.workspace_id
}

/// The explicit detach owner's record, when it is in scope and on the run's own branch.
async fn detached_owner(
    manager: &dyn BackgroundWorktreeManagerPort,
    run: &BackgroundSubagentRunV2,
    scope: &BackgroundWorktreeScope,
) -> Result<Option<String>, String> {
    let Some(owner) = run.worktree_owner_run_id.as_deref().filter(|id| is_safe_subagent_identifier(id)) else {
        return Ok(None);
    };
    let Some(record) = manager.get_record(owner).await? else { return Ok(None) };
    let branch = run.snapshot.worktree_summary.as_ref().map(|summary| summary.branch.as_str());
    Ok((record.chat_id == scope.chat_id
        && record.workspace_id == scope.workspace_id
        && Some(record.branch.as_str()) == branch)
        .then(|| owner.to_owned()))
}

/// TS `readWorktreeDiff(scope, runId)`.
pub async fn read_background_worktree_diff(
    lifecycle: &BackgroundSubagentLifecycleV2,
    manager: &dyn BackgroundWorktreeManagerPort,
    scope: &BackgroundWorktreeScope,
    run_id: &str,
) -> Result<SubagentWorktreeDiff, String> {
    if !is_safe_subagent_identifier(run_id)
        || !is_safe_subagent_identifier(&scope.chat_id)
        || !is_safe_subagent_identifier(&scope.workspace_id)
    {
        return Err("Invalid subagent worktree diff scope.".to_owned());
    }
    let mut target = run_id.to_owned();
    if manager.get_record(run_id).await?.is_none()
        && let Some(run) = lifecycle.get(run_id).await?
        && in_scope(&run, scope)
        && run.snapshot.worktree_summary.as_ref().is_some_and(|summary| {
            !matches!(
                summary.disposition,
                SubagentWorktreeDisposition::Discarded | SubagentWorktreeDisposition::Cleaned
            )
        })
        && let Some(owner) = detached_owner(manager, &run, scope).await?
    {
        target = owner;
    }
    manager.read_worktree_diff(&target, &scope.chat_id, &scope.workspace_id).await
}

/// TS `manageForChat(scope, { action: "discard_worktree", runId, confirmed })`: discards the
/// worktree the run owns and records the discarded summary on the run (status-proof CAS).
pub async fn discard_background_worktree(
    lifecycle: &BackgroundSubagentLifecycleV2,
    manager: &dyn BackgroundWorktreeManagerPort,
    scope: &BackgroundWorktreeScope,
    run_id: &str,
    confirmed: bool,
) -> Result<(SubagentRunSnapshotV2, SubagentWorktreeSummary), String> {
    let existing = lifecycle
        .get(run_id)
        .await?
        .filter(|run| in_scope(run, scope))
        .ok_or_else(|| "Subagent control authority does not match.".to_owned())?;
    if existing.snapshot.state.is_active() {
        return Err("Cannot discard the worktree of an active subagent run.".to_owned());
    }
    let mut owner_run_id = run_id.to_owned();
    let mut record = manager.get_record(&owner_run_id).await?;
    let retained = existing.snapshot.worktree_summary.as_ref().is_some_and(|summary| {
        matches!(
            summary.disposition,
            SubagentWorktreeDisposition::RetainedDirty | SubagentWorktreeDisposition::RetainedCommits
        )
    });
    if record.is_none()
        && retained
        && let Some(owner) = detached_owner(manager, &existing, scope).await?
    {
        record = manager.get_record(&owner).await?;
        owner_run_id = owner;
    }
    if !record.is_some_and(|r| r.chat_id == scope.chat_id && r.workspace_id == scope.workspace_id) {
        return Err("No managed worktree is owned by this subagent run.".to_owned());
    }
    let discarded = manager.discard_worktree(&owner_run_id, &scope.chat_id, &scope.workspace_id, confirmed).await?;
    let mut last_error = "Subagent control authority does not match.".to_owned();
    for _ in 0..MAX_MANAGEMENT_CAS_ATTEMPTS {
        let latest = lifecycle
            .get(run_id)
            .await?
            .filter(|run| in_scope(run, scope))
            .ok_or_else(|| "Subagent control authority does not match.".to_owned())?;
        match lifecycle.mark_worktree_discarded(&background_status_proof(&latest), discarded.clone()).await {
            Ok(updated) => return Ok((updated.snapshot, discarded)),
            Err(error) if error.contains("revision changed") => last_error = error,
            Err(error) => return Err(error),
        }
    }
    Err(last_error)
}

/// A shared handle the desktop host keeps for its managed worktrees.
pub type SharedBackgroundWorktreeManager = Arc<dyn BackgroundWorktreeManagerPort>;
