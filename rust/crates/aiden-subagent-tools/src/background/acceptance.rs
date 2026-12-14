//! The background runtime's acceptance gate (`background-subagent-runtime-core.ts` `runChild`):
//! after a background child settles and before its worktree is finalized,
//! `evaluateSubagentAcceptanceGate` runs with the background-resolved policy, and each gate step
//! lands on the run through `coordinator.recordVerificationProgress` (the `verifying` milestone,
//! `pending` / `pending_review` with their activity, the watchdog status), in order, before the
//! run completes. The terminal verdict rides on the snapshot and the run (`Acceptance: <status>.`
//! in the parent's notice).

use std::sync::Arc;

use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::background_runtime::{BackgroundSubagentCoordinatorV2, BackgroundVerificationProgress};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
use aiden_subagents::supervisor::{
    SubagentRunIdentity, SupervisorAcceptanceDependencies, evaluate_supervisor_background_acceptance,
};
use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentMilestoneKind};
use tokio_util::sync::CancellationToken;

/// Runs one settled background child's acceptance gate and returns the gated result.
/// `deps` carries the host verifier (with the launch's pre-granted shell grant), the reviewer
/// runner, the watchdog boundary and `recordAcceptance`; its status callbacks are replaced here.
#[allow(clippy::too_many_arguments, reason = "one argument per TS gate input the runtime owns")]
pub async fn run_background_acceptance_gate(
    coordinator: Arc<BackgroundSubagentCoordinatorV2>,
    mut deps: SupervisorAcceptanceDependencies,
    identity: &SubagentRunIdentity,
    request: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    raw: SubagentTaskResult,
    workspace_root: String,
    signal: CancellationToken,
) -> SubagentTaskResult {
    // Each gate step takes its place in the run's write order when it happens (TS awaits
    // `recordVerificationProgress` before the next step), so a host-verify approval's
    // needs-attention write always lands after the `pending` status that preceded it.
    let run_id = identity.run_id.clone();
    let (verifying_coordinator, verifying_run) = (Arc::clone(&coordinator), run_id.clone());
    deps.on_verifying = Some(Arc::new(move || {
        verifying_coordinator.enqueue_verification_progress(
            &verifying_run,
            BackgroundVerificationProgress {
                milestone: Some(SubagentMilestoneKind::Verifying),
                activity: Some("Verifying acceptance checks.".to_owned()),
                ..BackgroundVerificationProgress::default()
            },
        );
    }));
    let (status_coordinator, status_run) = (Arc::clone(&coordinator), run_id.clone());
    deps.on_acceptance_status = Some(Arc::new(move |status: SubagentAcceptanceStatus| {
        let activity = match status {
            SubagentAcceptanceStatus::PendingReview => "Waiting for independent review.",
            SubagentAcceptanceStatus::Pending => "Verifying acceptance checks.",
            _ => return,
        };
        status_coordinator.enqueue_verification_progress(
            &status_run,
            BackgroundVerificationProgress {
                acceptance_status: Some(status),
                activity: Some(activity.to_owned()),
                ..BackgroundVerificationProgress::default()
            },
        );
    }));
    let (watchdog_coordinator, watchdog_run) = (Arc::clone(&coordinator), run_id.clone());
    deps.on_watchdog_status = Some(Arc::new(move |status| {
        watchdog_coordinator.enqueue_verification_progress(
            &watchdog_run,
            BackgroundVerificationProgress {
                watchdog_status: Some(status),
                ..BackgroundVerificationProgress::default()
            },
        );
    }));
    let result =
        evaluate_supervisor_background_acceptance(deps, identity, request, authority, raw, workspace_root, signal)
            .await;
    // TS `complete(..., { acceptanceStatus })`: the terminal verdict rides on the snapshot.
    if let Some(status) = result.acceptance_status {
        coordinator.enqueue_verification_progress(
            &run_id,
            BackgroundVerificationProgress {
                acceptance_status: Some(status),
                ..BackgroundVerificationProgress::default()
            },
        );
    }
    coordinator.flush_verification_progress(&run_id).await;
    result
}

/// TS runtime-core `activeAuthorities`: the authority of every background run whose child is
/// live. Stopping a run (`stopChild`) or settling it removes the entry, so collaborators that
/// read authority through [`BackgroundLiveAuthorities::live_current_authority`] (the acceptance
/// host shell's `currentAuthority`) see the run revoked even while their own closure would still
/// return the stale authority: a verify command approved after a Stop never dispatches.
#[derive(Default)]
pub struct BackgroundLiveAuthorities {
    active: std::sync::Mutex<std::collections::HashMap<String, SubagentAuthorityV2>>,
}

impl BackgroundLiveAuthorities {
    pub fn new() -> Self {
        Self::default()
    }

    fn map(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, SubagentAuthorityV2>> {
        self.active.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// TS `activeAuthorities.set(runId, prepared.authority)` at launch.
    pub fn register(&self, authority: &SubagentAuthorityV2) {
        self.map().insert(authority.run_id.clone(), authority.clone());
    }

    /// TS `activeAuthorities.delete(runId)` (stop, settle, launch failure).
    pub fn revoke(&self, run_id: &str) {
        self.map().remove(run_id);
    }

    pub fn get(&self, run_id: &str) -> Option<SubagentAuthorityV2> {
        self.map().get(run_id).cloned()
    }

    pub fn is_live(&self, run_id: &str) -> bool {
        self.map().contains_key(run_id)
    }

    /// TS `liveAcceptanceHostShell.currentAuthority`: `activeAuthorities.has(id) ?
    /// inner(id) ?? activeAuthorities.get(id) : undefined`.
    pub fn live_current_authority(
        self: &Arc<Self>,
        inner: crate::shell::broker::ShellCurrentAuthorityFn,
    ) -> crate::shell::broker::ShellCurrentAuthorityFn {
        let live = Arc::clone(self);
        Arc::new(move |run_id: &str| {
            if !live.is_live(run_id) {
                return None;
            }
            inner(run_id).or_else(|| live.get(run_id))
        })
    }
}

/// Wraps a background child driver with the runtime's live-authority bookkeeping: the run's
/// authority is live from `create_child` until its child settles or is stopped
/// (`stopChild` deletes it before cancelling the child, as TS does).
pub struct LiveAuthorityDriver {
    inner: Arc<dyn aiden_subagents::background_runtime::BackgroundChildDriver>,
    live: Arc<BackgroundLiveAuthorities>,
}

impl LiveAuthorityDriver {
    pub fn new(
        inner: Arc<dyn aiden_subagents::background_runtime::BackgroundChildDriver>,
        live: Arc<BackgroundLiveAuthorities>,
    ) -> Self {
        Self { inner, live }
    }

    pub fn live_authorities(&self) -> Arc<BackgroundLiveAuthorities> {
        Arc::clone(&self.live)
    }
}

impl aiden_subagents::background_runtime::BackgroundChildDriver for LiveAuthorityDriver {
    fn create_child(&self, run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) -> Result<(), String> {
        self.live.register(&run.manifest.authority);
        let created = self.inner.create_child(run);
        if created.is_err() {
            self.live.revoke(&run.snapshot.run_id);
        }
        created
    }

    fn start_child<'a>(
        &'a self,
        run: aiden_subagents::run_store_v2::BackgroundSubagentRunV2,
        full_task: String,
        safe_boundary: Arc<dyn Fn() -> aiden_subagents::background_runtime::BoxFuture<'static, ()> + Send + Sync>,
    ) -> aiden_subagents::background_runtime::BoxFuture<
        'a,
        Result<aiden_subagents::background_runtime::BackgroundChildCompletion, String>,
    > {
        Box::pin(async move {
            let run_id = run.snapshot.run_id.clone();
            let result = self.inner.start_child(run, full_task, safe_boundary).await;
            // TS `finally { activeAuthorities.delete(handle.runId) }`.
            self.live.revoke(&run_id);
            result
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        self.inner.deliver_steer(run_id, instruction);
    }

    fn stop_child(&self, run_id: &str, reason: &str) {
        self.live.revoke(run_id);
        self.inner.stop_child(run_id, reason);
    }

    fn on_terminal(&self, run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) {
        self.live.revoke(&run.snapshot.run_id);
        self.inner.on_terminal(run);
    }

    fn on_needs_attention(&self, run: &aiden_subagents::run_store_v2::BackgroundSubagentRunV2) {
        self.inner.on_needs_attention(run);
    }

    fn on_snapshot(&self, snapshot: &aiden_subagents::wire::SubagentRunSnapshotV2) {
        self.inner.on_snapshot(snapshot);
    }

    fn on_launched_analytics(&self, role: aiden_subagents::wire::SubagentRole) {
        self.inner.on_launched_analytics(role);
    }

    fn take_worktree_summary(&self, run_id: &str) -> Option<aiden_subagents::wire::SubagentWorktreeSummary> {
        self.inner.take_worktree_summary(run_id)
    }
}
