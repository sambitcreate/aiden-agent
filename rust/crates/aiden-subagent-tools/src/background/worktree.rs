//! The background runtime's managed-worktree duties (`background-subagent-runtime-core.ts`):
//! `execution.hasAllocatedWorktree && worktreeManager.finalizeWorktree(worktreeRunId)` once the
//! child settles (detached runs included, keyed by the foreground owner's run id), and
//! `chatDeleted` -> `worktreeManager.tombstoneChatWorktrees(chatId)`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundAcceptanceReceipt, BackgroundChildCompletion, BackgroundChildDriver,
    BackgroundManifestMetadata, BackgroundSubagentCoordinatorV2, BoxFuture,
};
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::wire::{SubagentRole, SubagentRunSnapshotV2, SubagentWorktreeSummary};

use crate::worktree_manager::SubagentWorktreeManager;

/// Resolves the app's worktree manager (installed after the runtime may already exist).
pub type ResolveWorktreeManagerFn = Arc<dyn Fn() -> Option<SubagentWorktreeManager> + Send + Sync>;

/// Wraps a [`BackgroundChildDriver`] with the runtime's worktree finalization: a run registered
/// with an allocated worktree has it finalized right after its child settles (a clean worktree
/// is removed, a dirty or committed one is retained), and the summary is handed to the
/// coordinator's terminal snapshot through `take_worktree_summary`.
pub struct WorktreeFinalizingDriver {
    inner: Arc<dyn BackgroundChildDriver>,
    manager: ResolveWorktreeManagerFn,
    /// Run id -> worktree owner run id (TS `detachedRunner?.worktreeOwnerRunId ?? runId`).
    owners: Mutex<HashMap<String, String>>,
    summaries: Mutex<HashMap<String, SubagentWorktreeSummary>>,
}

impl WorktreeFinalizingDriver {
    pub fn new(inner: Arc<dyn BackgroundChildDriver>, manager: ResolveWorktreeManagerFn) -> Self {
        Self { inner, manager, owners: Mutex::new(HashMap::new()), summaries: Mutex::new(HashMap::new()) }
    }

    /// TS `execution.hasAllocatedWorktree` for a launch: `owner_run_id` is the run whose
    /// worktree this child works in (the detached foreground run, else `run_id`).
    pub fn register_allocated_worktree(&self, run_id: &str, owner_run_id: &str) {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.to_owned(), owner_run_id.to_owned());
    }

    /// Forgets a launch that was never accepted.
    pub fn forget(&self, run_id: &str) {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner).remove(run_id);
    }

    /// TS `backgroundRuntime.launch(input)`: registers the launch's allocated worktree
    /// (`worktree_owner_run_id`, when `hasAllocatedWorktree`) and accepts the run; a launch that
    /// fails before the run is active rolls the pre-allocated worktree back
    /// (`worktreeManager.rollbackPreLaunch(runId)`).
    pub async fn launch(
        &self,
        coordinator: &BackgroundSubagentCoordinatorV2,
        input: AcceptBackgroundRunInput,
        worktree_owner_run_id: Option<String>,
    ) -> Result<BackgroundAcceptanceReceipt, String> {
        self.launch_with_manifest(coordinator, input, BackgroundManifestMetadata::default(), worktree_owner_run_id)
            .await
    }

    /// `launch` that also records the launch's digest-only manifest metadata (TS `prepared`).
    pub async fn launch_with_manifest(
        &self,
        coordinator: &BackgroundSubagentCoordinatorV2,
        input: AcceptBackgroundRunInput,
        metadata: BackgroundManifestMetadata,
        worktree_owner_run_id: Option<String>,
    ) -> Result<BackgroundAcceptanceReceipt, String> {
        let run_id = input.snapshot.run_id.clone();
        let has_allocated_worktree = worktree_owner_run_id.is_some();
        if let Some(owner) = worktree_owner_run_id.as_deref() {
            self.register_allocated_worktree(&run_id, owner);
        }
        match coordinator.launch_with_manifest(input, metadata).await {
            Ok(receipt) => Ok(receipt),
            Err(error) => {
                if has_allocated_worktree && !coordinator.has_run(&run_id).await {
                    self.forget(&run_id);
                    if let Some(manager) = (self.manager)() {
                        drop(manager.rollback_pre_launch(&run_id).await);
                    }
                }
                Err(error)
            }
        }
    }

    async fn finalize(&self, run_id: &str) {
        let owner = self.owners.lock().unwrap_or_else(PoisonError::into_inner).remove(run_id);
        let (Some(owner), Some(manager)) = (owner, (self.manager)()) else {
            return;
        };
        // `.catch(() => undefined)`: a failed finalize leaves the summary unset.
        if let Ok(Some(summary)) = manager.finalize_worktree(&owner).await {
            self.summaries.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.to_owned(), summary);
        }
    }
}

impl BackgroundChildDriver for WorktreeFinalizingDriver {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String> {
        self.inner.create_child(run)
    }

    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        full_task: String,
        safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
        Box::pin(async move {
            let run_id = run.snapshot.run_id.clone();
            // Both the settled and the thrown child finalize (TS `try` and `catch` arms).
            let result = self.inner.start_child(run, full_task, safe_boundary).await;
            self.finalize(&run_id).await;
            result
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        self.inner.deliver_steer(run_id, instruction);
    }

    fn stop_child(&self, run_id: &str, reason: &str) {
        self.inner.stop_child(run_id, reason);
    }

    fn on_terminal(&self, run: &BackgroundSubagentRunV2) {
        self.inner.on_terminal(run);
    }

    fn on_needs_attention(&self, run: &BackgroundSubagentRunV2) {
        self.inner.on_needs_attention(run);
    }

    fn on_snapshot(&self, snapshot: &SubagentRunSnapshotV2) {
        self.inner.on_snapshot(snapshot);
    }

    fn on_launched_analytics(&self, role: SubagentRole) {
        self.inner.on_launched_analytics(role);
    }

    fn take_worktree_summary(&self, run_id: &str) -> Option<SubagentWorktreeSummary> {
        self.summaries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(run_id)
            .or_else(|| self.inner.take_worktree_summary(run_id))
    }
}

/// TS `backgroundRuntime.chatDeleted(chatId)`: stops the chat's background runs, then
/// tombstones and removes its retained helper worktrees.
pub async fn background_chat_deleted(
    coordinator: &BackgroundSubagentCoordinatorV2,
    manager: Option<&SubagentWorktreeManager>,
    chat_id: &str,
) -> usize {
    let count = coordinator.chat_deleted(chat_id).await.unwrap_or(0);
    if let Some(manager) = manager {
        drop(manager.tombstone_chat_worktrees(chat_id).await);
    }
    count
}
