//! Subagent supervisor: launch budgets, safe UUID allocation, shared reply clock / tree
//! deadlines (chat 24h & bot 60m), concurrency slots & queued stops, per-child model selection,
//! shared tree usage budgets with fair sibling shares & renewal, nested depth-2 delegation,
//! forked context capture & batch prepare barriers, user guidance stops, `SubagentStop` hooks,
//! analytics, transcript recordings & bounded flush, and bounded fair result aggregation
//! (1:1 port of `subagent-supervisor.ts` and `subagent-supervisor-core.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use aiden_core::{Clock, SystemClock};
use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::authority_v2::SubagentAuthorityV2;
use crate::child_runtime::SubagentExecuteNestedFn;
use crate::contracts::{
    MAX_SUBAGENT_LAUNCHES_PER_GENERATION, MAX_SUBAGENT_TOOL_RESULT_CHARS, SubagentManagementToolAction,
    SubagentRequestedCapabilities, SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus, SubagentToolRequest,
};
use crate::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, RegisterSubagentRunModel, SubagentEventProjector,
};
use crate::follow_up::LoadedHelperConversation;
use crate::forked_context::SubagentContextCapture;
use crate::nesting_core::{
    SubagentDeploymentLane, SubagentTreeAdmissionV2, SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2,
    SubagentTreeExecutionLeaseV2, SubagentTreeSchedulerV2, create_foreground_subagent_tree_v2,
    create_subagent_tree_descendant_v2, subagent_logical_tool_ceiling_v2,
};
use crate::role_catalog::SUBAGENT_PARENT_SECURITY_GUIDANCE;
use crate::run_store_v2::SubagentPrivateRunManifestV2;
use crate::safe_text::is_safe_subagent_identifier;
use crate::transcript_store::{
    SubagentTranscriptFinishStatus, SubagentTranscriptRecorder, SubagentTranscriptRecordings,
};
use crate::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentModelSelectionSource, SubagentRole, SubagentRunSnapshot,
    SubagentRunState, SubagentTranscriptUpdateV1,
};

mod stage_child;
pub use stage_child::{SupervisorStageAgent, SupervisorStageBinding, SupervisorStageRun, SupervisorStageUsage};

pub const DEFAULT_TREE_DEADLINE_MS: u64 = 86_400_000;
pub const BOT_TREE_DEADLINE_MS: u64 = 60 * 60_000;
/// How long a settled turn waits for its helpers' last transcript saves.
pub const SUBAGENT_TRANSCRIPT_TURN_END_WAIT_MS: u64 = 250;
pub const BOT_SUBAGENT_LIMIT_REACHED_RESULT: &str = "Helpers can't start again in this reply because the 60-minute limit for Bot replies was reached. Finish the work yourself or tell the person.";
const BOT_STOPPED_AT_LIMIT_WARNING: &str = "Stopped at the 60-minute limit for Bot replies.";
const GUIDANCE_STOP_WARNING: &str = "Stopped because the user sent new guidance. Read it before relaunching this task.";
const MAX_SAFE_UUID_RETRIES: usize = 64;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubagentTimeLimit {
    #[default]
    Chat,
    Bot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRunIdentity {
    pub run_id: String,
    pub group_id: String,
    pub child_id: String,
}

/// Children of one supervisor that may run at once (the run-slot semaphore).
const SUPERVISOR_RUN_SLOTS: usize = 2;

pub trait SupervisorHealthMetricsSink: Send + Sync {
    fn started(&self, active_concurrency: usize);
    fn terminal(&self, state: SubagentRunState);
    fn cleanup_failed(&self) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorStopHookEvent {
    pub event: String,
    pub agent_id: String,
    pub role: SubagentRole,
    pub label: String,
    pub status: String,
    pub session_id: String,
    pub cwd: String,
    pub last_assistant_message: String,
    pub idempotency_key: String,
    pub include_workspace_scope: bool,
}

pub trait SupervisorStopHooks: Send + Sync {
    fn on_subagent_stop(&self, event: SupervisorStopHookEvent);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorAnalyticsEvent {
    pub event: String,
    pub role: SubagentRole,
    pub execution: SubagentExecutionModeV2,
}

pub trait SupervisorAnalyticsSink: Send + Sync {
    fn record(&self, event: SupervisorAnalyticsEvent);
}

#[derive(Debug, Clone)]
pub struct ResolvedSupervisorChildModel {
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: String,
    pub selection_source: SubagentModelSelectionSource,
    pub context_window: Option<u64>,
}

pub trait SupervisorModelSelector: Send + Sync {
    fn select<'a>(&'a self, task: SubagentTaskRequest) -> BoxFuture<'a, Result<ResolvedSupervisorChildModel, String>>;
}

pub trait SupervisorHelperContextLoader: Send + Sync {
    fn load<'a>(&'a self, previous_run_id: String) -> BoxFuture<'a, Result<LoadedHelperConversation, String>>;
}

pub type TranscriptFactoryFn = Arc<dyn Fn(&str, &SubagentTaskRequest) -> Arc<SubagentTranscriptRecorder> + Send + Sync>;

/// Shared wall-clock anchor for a parent reply's subagent tree deadline (`SubagentReplyClock`).
#[derive(Debug, Default)]
pub struct SubagentReplyClock {
    started_at_ms: Mutex<Option<f64>>,
    limit_reached: AtomicBool,
}

impl SubagentReplyClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn start(&self, now_ms: f64) -> f64 {
        let mut guard = self.started_at_ms.lock().await;
        match *guard {
            Some(existing) => existing,
            None => {
                *guard = Some(now_ms);
                now_ms
            }
        }
    }

    pub async fn remaining_ms(&self, now_ms: f64, tree_deadline_ms: u64) -> u64 {
        let start = self.start(now_ms).await;
        let elapsed = (now_ms - start).max(0.0);
        let remaining = (tree_deadline_ms as f64) - elapsed;
        if remaining <= 0.0 { 0 } else { remaining.floor() as u64 }
    }

    pub fn mark_limit_reached(&self) {
        self.limit_reached.store(true, Ordering::Release);
    }

    pub fn is_limit_reached(&self) -> bool {
        self.limit_reached.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone)]
pub struct SupervisorPolicy {
    pub launch_budget: usize,
    pub tree_deadline_ms: u64,
    pub reply_clock: Arc<SubagentReplyClock>,
    pub default_max_turns: u32,
}

impl Default for SupervisorPolicy {
    fn default() -> Self {
        Self {
            launch_budget: MAX_SUBAGENT_LAUNCHES_PER_GENERATION,
            tree_deadline_ms: DEFAULT_TREE_DEADLINE_MS,
            reply_clock: Arc::new(SubagentReplyClock::new()),
            default_max_turns: 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparedRunDisposition {
    Accepted,
    Stopped,
}

pub type PreparedRunCompleteFn = Arc<dyn Fn(&SubagentTaskResult) -> PreparedRunDisposition + Send + Sync>;
pub type ConsumeNetworkOpFn = Arc<dyn Fn(&SubagentAuthorityV2) -> bool + Send + Sync>;

#[derive(Default)]
pub struct PreparedSubagentRun {
    pub authority: Option<SubagentAuthorityV2>,
    pub abort_preparation: Option<Arc<dyn Fn() + Send + Sync>>,
    pub complete: Option<PreparedRunCompleteFn>,
}

/// Awaited worktree step of a prepared run (finalize at settle, rollback before launch).
pub type PreparedWorktreeStepFn = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
pub struct PreparedSubagentRunV2 {
    pub authority: Option<SubagentAuthorityV2>,
    pub manifest: Option<SubagentPrivateRunManifestV2>,
    pub abort_preparation: Option<Arc<dyn Fn() + Send + Sync>>,
    pub complete: Option<PreparedRunCompleteFn>,
    pub consume_network_operation: Option<ConsumeNetworkOpFn>,
    /// TS `preparedRun.workspaceRoot`: the isolated managed worktree root the child runs in.
    pub workspace_root: Option<String>,
    /// TS `worktreeWarning`: non-fatal fallback warning appended to the child's result.
    pub worktree_warning: Option<String>,
    /// TS `hasAllocatedWorktree`.
    pub has_allocated_worktree: bool,
    /// TS `worktreeSummary` (initial, `active`).
    pub worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    /// TS `markDetached()`: hands worktree finalization ownership to the background runtime.
    pub mark_detached: Option<Arc<dyn Fn() + Send + Sync>>,
    /// TS persistence `complete` -> `finalizeWorktree(runId)`: awaited once the run settles in
    /// the foreground (never after a detach).
    pub settle_worktree: Option<PreparedWorktreeStepFn>,
    /// TS `abortPreparation` -> `rollbackPreLaunch(runId)`: awaited when the batch fails before
    /// launch.
    pub rollback_worktree: Option<PreparedWorktreeStepFn>,
    /// TS `recordAcceptanceProgress`: the gate's `verifying` milestone and acceptance / watchdog
    /// status onto the run's foreground V2 snapshot and manifest.
    pub record_acceptance_progress: Option<RecordAcceptanceProgressFn>,
}

/// TS `preparedRun.recordAcceptanceProgress(update)`.
pub type RecordAcceptanceProgressFn =
    Arc<dyn Fn(crate::foreground_persistence::SubagentAcceptanceProgressUpdate) + Send + Sync>;

/// Aborts a prepared run that never launched (`abortPreparation`), rolling back its worktree.
async fn abort_prepared_run(prep: &PreparedSubagentRunV2) {
    if let Some(abort) = prep.abort_preparation.as_ref() {
        abort();
    }
    if let Some(rollback) = prep.rollback_worktree.as_ref() {
        rollback().await;
    }
}

impl From<PreparedSubagentRun> for PreparedSubagentRunV2 {
    fn from(p: PreparedSubagentRun) -> Self {
        Self {
            authority: p.authority,
            manifest: None,
            abort_preparation: p.abort_preparation,
            complete: p.complete,
            consume_network_operation: None,
            ..Self::default()
        }
    }
}

#[derive(Clone)]
pub struct PrepareSupervisorRunInput {
    pub identity: SubagentRunIdentity,
    pub task: SubagentTaskRequest,
    pub requested_capabilities: Option<SubagentRequestedCapabilities>,
    pub context_mode: SubagentContextModeV2,
    pub context_revision: String,
    pub deadline_ms: u64,
    pub parent_authority: Option<SubagentAuthorityV2>,
    pub resolved_model: Option<ResolvedSupervisorChildModel>,
    pub stop_fn: Arc<dyn Fn(String) + Send + Sync>,
    /// TS `batchConcurrentWriters`: implementers and write/shell tasks in this batch.
    pub batch_concurrent_writers: usize,
}

/// Shared per-generation tree budget tracker enforcing turns, tool calls, output chars, and
/// tokens across all foreground/nested batches, plus fair per-child token share.
struct SharedTreeBudget {
    max_turns: Mutex<Option<u32>>,
    max_tool_calls: Mutex<Option<u32>>,
    max_output_chars: Mutex<Option<u64>>,
    max_tokens: Mutex<Option<u64>>,
    turns_used: AtomicU64,
    tool_calls_used: AtomicU64,
    output_chars_used: AtomicU64,
    tokens_used: AtomicU64,
    sealed_reason: std::sync::Mutex<Option<String>>,
    exhausted_label: std::sync::Mutex<Option<String>>,
}

impl Default for SharedTreeBudget {
    fn default() -> Self {
        Self {
            max_turns: Mutex::new(None),
            max_tool_calls: Mutex::new(None),
            max_output_chars: Mutex::new(None),
            max_tokens: Mutex::new(None),
            turns_used: AtomicU64::new(0),
            tool_calls_used: AtomicU64::new(0),
            output_chars_used: AtomicU64::new(0),
            tokens_used: AtomicU64::new(0),
            sealed_reason: std::sync::Mutex::new(None),
            exhausted_label: std::sync::Mutex::new(None),
        }
    }
}

impl SharedTreeBudget {
    async fn adopt_authority_limits(&self, auth: &SubagentAuthorityV2, is_nested: bool) {
        if !is_nested {
            let mut mt = self.max_turns.lock().await;
            if mt.is_none() {
                // Tree turn ceiling: allow multiple children up to 256 turns unless authority
                // specifies a tight single-run test ceiling.
                *mt = Some(auth.budgets.max_turns.max(256));
            }
            let mut mtc = self.max_tool_calls.lock().await;
            if mtc.is_none() {
                *mtc = Some(auth.budgets.max_tool_calls);
            }
            let mut moc = self.max_output_chars.lock().await;
            if moc.is_none() {
                *moc = Some(u64::from(auth.budgets.max_output_chars));
            }
            let mut mtok = self.max_tokens.lock().await;
            if mtok.is_none() {
                *mtok = Some(auth.budgets.max_tokens);
            }
        }
    }

    fn is_sealed(&self) -> Option<String> {
        self.sealed_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn reset_for_renewal(&self) {
        *self.sealed_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        *self.exhausted_label.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.turns_used.store(0, Ordering::Release);
        self.tool_calls_used.store(0, Ordering::Release);
        self.output_chars_used.store(0, Ordering::Release);
        self.tokens_used.store(0, Ordering::Release);
    }

    fn seal(&self, dimension_label: &str) {
        let mut r = self.sealed_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if r.is_none() {
            *r = Some(
                "Subagent generation tree budget exhausted; start a new parent turn with narrower tasks.".to_owned(),
            );
            *self.exhausted_label.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(dimension_label.to_owned());
        }
    }

    fn exhausted_dimension(&self) -> Option<String> {
        self.exhausted_label.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn check_limits_sync(&self) -> Option<String> {
        if let Some(reason) = self.is_sealed() {
            return Some(reason);
        }
        if let Ok(g) = self.max_tool_calls.try_lock()
            && let Some(lim) = *g
            && self.tool_calls_used.load(Ordering::Acquire) >= u64::from(lim)
        {
            self.seal("tool calls");
            return self.is_sealed();
        }
        if let Ok(g) = self.max_output_chars.try_lock()
            && let Some(lim) = *g
            && self.output_chars_used.load(Ordering::Acquire) > lim
        {
            self.seal("output characters");
            return self.is_sealed();
        }
        if let Ok(g) = self.max_tokens.try_lock()
            && let Some(lim) = *g
            && self.tokens_used.load(Ordering::Acquire) >= lim
        {
            self.seal("tokens");
            return self.is_sealed();
        }
        None
    }
}

/// A batch's cancellation: cancelling it cancels every child signal synchronously except the
/// children that detached into background execution (TS `abortExecution` skips
/// `detachedChildren`).
#[derive(Default)]
struct BatchCancel {
    token: CancellationToken,
    children: std::sync::Mutex<Vec<(CancellationToken, Arc<AtomicBool>)>>,
}

impl BatchCancel {
    /// A child signal that follows this batch until `detached` is set.
    fn child(&self, detached: Arc<AtomicBool>) -> CancellationToken {
        let token = CancellationToken::new();
        if self.token.is_cancelled() {
            token.cancel();
        }
        self.children.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((token.clone(), detached));
        token
    }

    fn cancel(&self) {
        let children = self.children.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        for (child, detached) in children {
            if !detached.load(Ordering::Acquire) {
                child.cancel();
            }
        }
        self.token.cancel();
    }
}

/// Telemetry bridge passed to each child run so turns/tools/output/tokens debit the shared tree
/// budget and trigger fair per-child or tree-wide aborts.
#[derive(Clone)]
pub struct SupervisorChildTelemetry {
    budget: Arc<SharedTreeBudget>,
    child_tokens: Arc<AtomicU64>,
    child_token_share: Option<u64>,
    child_signal: CancellationToken,
    batch_signal: Arc<BatchCancel>,
    shared_ceiling_hit: Arc<AtomicBool>,
    child_share_hit: Arc<AtomicBool>,
    projector: Option<Arc<Mutex<SubagentEventProjector>>>,
    run_id: String,
    /// Set once the run detached: it no longer debits or seals the foreground tree budget.
    detached: Arc<AtomicBool>,
    /// The child runner's own limits (TS `runChild({ policy: { maxTokens: tokenShare,
    /// timeLimit } })`, `maxToolCalls` defaulting to `MAX_SUBAGENT_CHILD_TOOL_CALLS`).
    child_limits: SupervisorChildLimits,
}

/// The limits a supervisor hands one child's runner (TS `RunSubagentChildInput.policy`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SupervisorChildLimits {
    /// TS `maxTokens: tokenShare` (`floor(tree.maxTokens / tasks.length)`); `None` without a tree.
    pub max_tokens: Option<u64>,
    /// TS `maxToolCalls`; `None` = the caller's own default.
    pub max_tool_calls: Option<u32>,
    /// TS `timeLimit: this.timeLimit`.
    pub time_limit: SubagentTimeLimit,
}

impl SupervisorChildTelemetry {
    /// Telemetry for one run outside a supervisor batch (the background runtime's own children:
    /// TS `runProductionSubagentChild` from `background-subagent-runtime-core.ts`). The run's
    /// authority budgets bound it in the child runtime; there is no shared foreground tree budget.
    pub fn standalone(run_id: &str, child_signal: CancellationToken) -> Self {
        Self {
            budget: Arc::new(SharedTreeBudget::default()),
            child_tokens: Arc::new(AtomicU64::new(0)),
            child_token_share: None,
            batch_signal: {
                let batch = BatchCancel::default();
                batch
                    .children
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((child_signal.clone(), Arc::new(AtomicBool::new(false))));
                Arc::new(batch)
            },
            child_signal,
            shared_ceiling_hit: Arc::new(AtomicBool::new(false)),
            child_share_hit: Arc::new(AtomicBool::new(false)),
            projector: None,
            run_id: run_id.to_owned(),
            detached: Arc::new(AtomicBool::new(false)),
            child_limits: SupervisorChildLimits::default(),
        }
    }

    /// The child runner's limits (token share, tool calls, time limit) from its supervisor.
    pub fn child_limits(&self) -> SupervisorChildLimits {
        self.child_limits
    }

    fn is_detached(&self) -> bool {
        self.detached.load(Ordering::Acquire)
    }

    pub fn turn_started(&self) {
        if self.is_detached() {
            return;
        }
        self.budget.turns_used.fetch_add(1, Ordering::AcqRel);
        if let Some(ref p) = self.projector
            && let Ok(guard) = p.try_lock()
        {
            guard.record_turn_usage(&self.run_id, 1, 0);
        }
    }

    pub fn tool_started(&self, tool_name: &str) {
        if self.is_detached() {
            return;
        }
        let used = self.budget.tool_calls_used.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(ref p) = self.projector
            && let Ok(guard) = p.try_lock()
        {
            guard.record_tool_start(&self.run_id, tool_name);
        }
        if let Ok(g) = self.budget.max_tool_calls.try_lock()
            && let Some(lim) = *g
            && used > u64::from(lim)
        {
            self.budget.seal("tool calls");
            self.shared_ceiling_hit.store(true, Ordering::Release);
            self.batch_signal.cancel();
        }
    }

    pub fn text_delta(&self, delta: &str) {
        if self.is_detached() {
            return;
        }
        let used = self.budget.output_chars_used.fetch_add(delta.chars().count() as u64, Ordering::AcqRel)
            + delta.chars().count() as u64;
        if let Ok(g) = self.budget.max_output_chars.try_lock()
            && let Some(lim) = *g
            && used > lim
        {
            self.budget.seal("output characters");
            self.shared_ceiling_hit.store(true, Ordering::Release);
            self.batch_signal.cancel();
        }
    }

    pub fn usage(&self, total_tokens: u64) {
        if self.is_detached() {
            return;
        }
        let child_tot = self.child_tokens.fetch_add(total_tokens, Ordering::AcqRel) + total_tokens;
        let tree_tot = self.budget.tokens_used.fetch_add(total_tokens, Ordering::AcqRel) + total_tokens;
        if let Ok(g) = self.budget.max_tokens.try_lock()
            && let Some(lim) = *g
            && tree_tot >= lim
        {
            self.budget.seal("tokens");
            self.shared_ceiling_hit.store(true, Ordering::Release);
            self.batch_signal.cancel();
            return;
        }
        if let Some(share) = self.child_token_share
            && child_tot > share
        {
            self.child_share_hit.store(true, Ordering::Release);
            self.child_signal.cancel();
        }
    }
}

#[derive(Clone)]
pub struct SupervisorChildInput {
    pub identity: SubagentRunIdentity,
    pub request: SubagentTaskRequest,
    pub context: SubagentContextCapture,
    pub max_turns: u32,
    pub deadline_ms: u64,
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: String,
    pub authority: Option<SubagentAuthorityV2>,
    pub stop_flag: Arc<AtomicBool>,
    pub signal: CancellationToken,
    pub cancel_reason: Arc<std::sync::Mutex<Option<String>>>,
    pub compaction_engine: Option<String>,
    pub workspace_root: String,
    pub permission: String,
    pub telemetry: Arc<SupervisorChildTelemetry>,
    pub consume_network_operation: Option<ConsumeNetworkOpFn>,
    pub execute_nested: Option<SubagentExecuteNestedFn>,
    pub transcript: Option<Arc<SubagentTranscriptRecorder>>,
    pub on_cleanup_failure: Arc<dyn Fn() + Send + Sync>,
    pub model_selection: Option<SubagentModelSelectionSource>,
    /// The run's live steering hook (TS `liveChildren.get(runId).steer`): the child runner
    /// installs its session's steer while the session runs.
    pub steer_slot: ChildSteerSlot,
    /// TS `customAgent` (`{ name, promptBody }`): the approved custom agent this child runs as.
    pub custom_agent: Option<SupervisorDetachCustomAgent>,
    /// TS `watchdog: watchdogController.childHook` (mid-run checks; depth-1 non-Bot runs only).
    pub watchdog: Option<Arc<dyn crate::acceptance::SubagentChildWatchdogHook>>,
    /// TS `inheritedCeiling: narrowed.readToolCeiling`: a custom agent's narrowed read tools
    /// (`None` = the supervisor's inherited ceiling).
    pub read_tool_ceiling: Option<Vec<String>>,
    /// TS `customAgentAllowedWriteTools: narrowed.allowedWriteTools`: the write tools a custom
    /// agent that declares `tools` may use (`None` = every write tool the authority grants).
    pub allowed_write_tools: Option<Vec<String>>,
    /// The agent profile the run's memory / refinement context resolves for (TS
    /// `resolveAgentProfileContext` params); `None` from callers that resolve none.
    pub agent_profile: Option<SupervisorAgentProfile>,
    /// TS `acceptanceAttestationRequired = shouldRunForegroundAcceptance && (mode === "attested"
    /// || mode === "checked")`: the child's role prompt asks for an acceptance attestation.
    pub acceptance_attestation_required: bool,
    /// TS `contactSupervisor: (hooks) => createContactSupervisorTool(...)`: set only when the
    /// supervisor has an escalation registry, the run is not a Bot run, and it is prepared with
    /// an authority. The child runner passes its hooks and mounts the tool.
    pub contact_supervisor: Option<crate::child_runtime::SubagentContactSupervisorFactory>,
    /// TS `context.cachedFork.prefix`: the parent's warm prompt-cache prefix a cached "full"
    /// fork extends byte for byte (`None` for fresh, pruned, and legacy contexts).
    pub cached_fork: Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>,
}

/// TS `treePauseDepth` / `treePausedAt` / `totalTreePausedMs`: while a helper's question waits
/// the tree deadline stops, within the run's total pause allowance.
#[derive(Default)]
struct TreeDeadlinePause {
    state: std::sync::Mutex<TreeDeadlinePauseState>,
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct TreeDeadlinePauseState {
    depth: u32,
    paused_at: Option<tokio::time::Instant>,
    total_paused: std::time::Duration,
}

impl TreeDeadlinePause {
    fn lock(&self) -> std::sync::MutexGuard<'_, TreeDeadlinePauseState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// TS `pauseTreeDeadline()`.
    fn pause(&self) {
        let mut st = self.lock();
        if st.depth == 0 {
            st.paused_at = Some(tokio::time::Instant::now());
        }
        st.depth += 1;
        drop(st);
        self.changed.notify_waiters();
    }

    /// TS `resumeTreeDeadline()`.
    fn resume(&self) {
        let mut st = self.lock();
        if st.depth == 0 {
            return;
        }
        st.depth -= 1;
        if st.depth == 0 {
            if let Some(at) = st.paused_at.take() {
                let cap = std::time::Duration::from_millis(
                    u64::try_from(crate::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS).unwrap_or(0),
                );
                let allowance = cap.saturating_sub(st.total_paused);
                st.total_paused += tokio::time::Instant::now().saturating_duration_since(at).min(allowance);
            }
            drop(st);
            self.changed.notify_waiters();
        }
    }

    /// Waits until the tree deadline (`remaining` of active time from `start`) elapses.
    async fn elapsed(&self, start: tokio::time::Instant, remaining: std::time::Duration) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let (depth, total) = {
                let st = self.lock();
                (st.depth, st.total_paused)
            };
            if depth > 0 {
                changed.await;
                continue;
            }
            let due = start + remaining + total;
            if tokio::time::Instant::now() >= due {
                return;
            }
            tokio::select! {
                () = tokio::time::sleep_until(due) => {}
                () = &mut changed => {}
            }
        }
    }
}

/// Inputs of [`contact_supervisor_factory`].
struct ContactSupervisorFactoryInput {
    registry: Arc<crate::escalation_v2::SubagentEscalationRegistryV2>,
    run_id: String,
    chat_id: String,
    workspace_id: String,
    role: crate::wire::SubagentRole,
    label: String,
    untrusted_outside_context: bool,
    projector: Option<Arc<Mutex<SubagentEventProjector>>>,
    on_live_snapshots: Option<Arc<dyn Fn(Vec<SubagentRunSnapshot>) + Send + Sync>>,
    tree_pause: Arc<TreeDeadlinePause>,
}

/// The projector updates a pending question makes, applied in order.
enum AttentionUpdate {
    Activity(String),
    NeedsAttention(String),
    Resumed,
}

/// TS `contactSupervisor: (hooks) => createContactSupervisorTool({...})` for one foreground run:
/// the question pauses the child's and the tree's deadlines and shows the run as needing
/// attention until it is answered.
fn contact_supervisor_factory(
    input: ContactSupervisorFactoryInput,
) -> crate::child_runtime::SubagentContactSupervisorFactory {
    let ContactSupervisorFactoryInput {
        registry,
        run_id,
        chat_id,
        workspace_id,
        role,
        label,
        untrusted_outside_context,
        projector,
        on_live_snapshots,
        tree_pause,
    } = input;
    // Projector writes go through one ordered queue (the projector lock is async).
    let updates: Option<tokio::sync::mpsc::UnboundedSender<AttentionUpdate>> = projector.map(|projector| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AttentionUpdate>();
        let run_id = run_id.clone();
        tokio::spawn(async move {
            while let Some(update) = rx.recv().await {
                let p = projector.lock().await;
                let changed = match update {
                    AttentionUpdate::Activity(activity) => p.activity_updated(&run_id, &activity),
                    AttentionUpdate::NeedsAttention(activity) => p.needs_attention(&run_id, Some(&activity)),
                    AttentionUpdate::Resumed => p.resumed_from_attention(&run_id),
                };
                if changed.is_some()
                    && let Some(cb) = on_live_snapshots.as_ref()
                {
                    cb(p.snapshots().into_iter().map(|s| SubagentRunSnapshot::V1(Box::new(s))).collect());
                }
            }
        });
        tx
    });
    let send = move |update: AttentionUpdate| {
        if let Some(tx) = updates.as_ref() {
            drop(tx.send(update));
        }
    };
    let send = Arc::new(send);
    Arc::new(move |hooks: crate::child_runtime::SubagentContactSupervisorHooks| {
        let (activity_send, attention_send, resumed_send) = (Arc::clone(&send), Arc::clone(&send), Arc::clone(&send));
        let (pause_tree, resume_tree) = (Arc::clone(&tree_pause), Arc::clone(&tree_pause));
        let (pause_child, resume_child) = (Arc::clone(&hooks.pause_deadline), Arc::clone(&hooks.resume_deadline));
        Some(Arc::new(crate::escalation_v2::ContactSupervisorTool::new(
            crate::escalation_v2::ContactSupervisorToolOptions {
                registry: Arc::clone(&registry),
                run_id: run_id.clone(),
                chat_id: chat_id.clone(),
                workspace_id: workspace_id.clone(),
                role,
                label: label.clone(),
                execution: SubagentExecutionModeV2::Foreground,
                untrusted_outside_context,
                is_reporting_turn: Some(Arc::clone(&hooks.is_reporting_turn)),
                on_progress_activity: Some(Arc::new(move |activity: &str| {
                    activity_send(AttentionUpdate::Activity(activity.to_owned()));
                })),
                mark_needs_attention: Arc::new(move |activity: &str| {
                    attention_send(AttentionUpdate::NeedsAttention(activity.to_owned()));
                }),
                resume_from_needs_attention: Arc::new(move || resumed_send(AttentionUpdate::Resumed)),
                pause_deadline: Some(Arc::new(move || {
                    pause_child();
                    pause_tree.pause();
                })),
                resume_deadline: Some(Arc::new(move || {
                    resume_child();
                    resume_tree.resume();
                })),
                without_inference_lease: Some(Arc::clone(&hooks.without_inference_lease)),
                on_post_parent_notice: None,
                timeout_ms: None,
            },
        )))
    })
}

/// A launched slot's approved custom agent: its detach metadata, narrowed read tools, agent
/// profile, and narrowed write tools (TS `resolvedCustomAgents.get(index)`).
type SlotCustomAgent = (SupervisorDetachCustomAgent, Vec<String>, SupervisorAgentProfile, Option<Vec<String>>);

/// TS `resolveAgentProfileContext` params: the custom agent's name, or the role for a built-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorAgentProfile {
    pub agent_name: String,
    pub source: crate::refinements::SubagentAgentProfileSource,
    pub custom_agent_memory_enabled: bool,
}

/// Delivers sanitized live guidance to a running child session.
pub type ChildSteerFn = Arc<dyn Fn(String) + Send + Sync>;

/// A live child's steering hook (TS `SubagentRuntimeChild.steer`), shared between the
/// supervisor (control-plane and detach steering) and the child runner that installs it.
#[derive(Clone, Default)]
pub struct ChildSteerSlot(Arc<std::sync::Mutex<Option<ChildSteerFn>>>);

impl ChildSteerSlot {
    /// Installs the running session's steer.
    pub fn install(&self, steer: ChildSteerFn) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(steer);
    }

    /// Removes the steer once the session ends.
    pub fn clear(&self) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// `child?.steer?.(instruction)`: `false` when no session is live.
    pub fn steer(&self, instruction: &str) -> bool {
        let steer = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        steer.is_some_and(|f| {
            f(instruction.to_owned());
            true
        })
    }
}

/// Approved custom Markdown agent metadata preserved across foreground -> background detach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorDetachCustomAgent {
    pub name: String,
    pub prompt_body: String,
    pub digest: String,
}

/// What a prepared foreground run adds to its detach record (TS `preparedRun.workspaceRoot`,
/// `hasAllocatedWorktree`, `worktreeSummary`, `markDetached`, resolved custom agent).
#[derive(Clone, Default)]
pub struct SupervisorDetachDetails {
    pub workspace_root: Option<String>,
    pub has_allocated_worktree: bool,
    pub worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    pub custom_agent: Option<SupervisorDetachCustomAgent>,
    /// Hands worktree finalization ownership to the background runtime.
    pub mark_detached: Option<Arc<dyn Fn() + Send + Sync>>,
    /// TS `watchdogController`: the run's live controller, shared with the background run.
    pub watchdog_controller: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

/// Settles with the detached child's final result.
pub type DetachedWaitFn = Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, SubagentTaskResult> + Send + Sync>;

/// TS `DetachableForegroundSubagentRun`: a live depth-1 foreground run that the background
/// bridge may adopt without restarting it.
#[derive(Clone)]
pub struct SupervisorDetachableRun {
    pub run_id: String,
    pub group_id: String,
    pub authority: SubagentAuthorityV2,
    pub task: SubagentTaskRequest,
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: String,
    pub workspace_root: String,
    pub details: SupervisorDetachDetails,
    /// Waits for the child's own result (aborting it when the background signal aborts), then
    /// settles its transcript and prepared run.
    pub wait_for_result: DetachedWaitFn,
    pub steer: ChildSteerFn,
    pub cancel: Arc<dyn Fn(Option<String>) + Send + Sync>,
    /// Called once background adoption succeeds so the foreground wait settles without
    /// cancelling the child.
    pub mark_detached: Arc<dyn Fn(&str) + Send + Sync>,
}

type DetachableRuns = Arc<std::sync::Mutex<HashMap<String, SupervisorDetachableRun>>>;
type LiveSteers = Arc<std::sync::Mutex<HashMap<String, ChildSteerSlot>>>;

/// Waits for a spawned child's published result.
fn transcript_finish_status(status: SubagentTaskStatus) -> SubagentTranscriptFinishStatus {
    match status {
        SubagentTaskStatus::Completed => SubagentTranscriptFinishStatus::Completed,
        SubagentTaskStatus::Failed => SubagentTranscriptFinishStatus::Failed,
        SubagentTaskStatus::TimedOut | SubagentTaskStatus::Interrupted => SubagentTranscriptFinishStatus::Cancelled,
    }
}

async fn await_child_result(
    mut rx: tokio::sync::watch::Receiver<Option<Result<SubagentTaskResult, String>>>,
) -> Result<SubagentTaskResult, String> {
    loop {
        if let Some(r) = rx.borrow_and_update().clone() {
            return r;
        }
        if rx.changed().await.is_err() {
            return rx
                .borrow()
                .clone()
                .unwrap_or_else(|| Err("Subagent child task ended without a result.".to_owned()));
        }
    }
}

/// Collaborators of the foreground acceptance gate (`evaluateSubagentAcceptanceGate` call in
/// `SubagentSupervisor.execute`).
#[derive(Clone, Default)]
pub struct SupervisorAcceptanceDependencies {
    pub host_verifier: Option<Arc<dyn crate::acceptance::SubagentAcceptanceHostVerifier>>,
    pub run_reviewer: Option<Arc<dyn crate::acceptance::SubagentAcceptanceReviewerRunnerV2>>,
    /// Never set for Bots or depth-2 runs.
    pub watchdog_boundary: Option<Arc<dyn crate::acceptance::SubagentAcceptanceWatchdogRunner>>,
    pub on_acceptance_status: Option<crate::acceptance::AcceptanceStatusFn>,
    pub on_watchdog_status: Option<crate::acceptance::AcceptanceWatchdogStatusFn>,
    pub on_verifying: Option<crate::acceptance::AcceptanceMilestoneFn>,
    pub record_acceptance: Option<crate::acceptance::AcceptanceRecordFn>,
    pub worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    /// `AIDEN_SUBAGENT_ACCEPTANCE_GATES_ENABLED` (default on).
    pub gates_disabled: bool,
    /// `subagentChildShellEnabled()`.
    pub shell_enabled: bool,
    /// `lspPrepassEnabled !== false && subagentLspPrepassEnabled()`.
    pub lsp_prepass_disabled: bool,
}

pub trait SupervisorHooks: Send + Sync {
    fn load_persisted_chat_messages_for_fork<'a>(&'a self) -> BoxFuture<'a, Result<Option<Vec<Value>>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn prepare_run<'a>(
        &'a self,
        _identity: SubagentRunIdentity,
        _task: SubagentTaskRequest,
        _context_revision: String,
        _deadline_ms: u64,
        _stop_fn: Arc<dyn Fn(String) + Send + Sync>,
    ) -> BoxFuture<'a, Result<PreparedSubagentRun, String>> {
        Box::pin(async { Ok(PreparedSubagentRun::default()) })
    }

    fn prepare_run_v2<'a>(
        &'a self,
        input: PrepareSupervisorRunInput,
    ) -> BoxFuture<'a, Result<PreparedSubagentRunV2, String>> {
        Box::pin(async move {
            let p = self
                .prepare_run(input.identity, input.task, input.context_revision, input.deadline_ms, input.stop_fn)
                .await?;
            Ok(p.into())
        })
    }

    fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>>;

    /// The acceptance-gate collaborators for one prepared foreground run (TS `preparedRun.
    /// acceptanceHostShell`, `runAcceptanceReviewer`, `createWatchdogController(...).boundaryRunner`,
    /// `recordAcceptance`/`recordAcceptanceProgress`). Default: none, so only an explicit
    /// acceptance spec runs the gate (and fails closed where a collaborator is missing).
    fn acceptance_dependencies(
        &self,
        _identity: &SubagentRunIdentity,
        _task: &SubagentTaskRequest,
        _authority: &SubagentAuthorityV2,
    ) -> SupervisorAcceptanceDependencies {
        SupervisorAcceptanceDependencies::default()
    }

    fn launch_background_batch<'a>(&'a self, _request: SubagentToolRequest) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async { Err("Background subagent execution is unavailable in this supervisor.".to_owned()) })
    }

    fn manage_action<'a>(&'a self, _action: SubagentManagementToolAction) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async { Err("Subagent management actions are unavailable in this supervisor.".to_owned()) })
    }

    /// TS `createWatchdogController({ runId, childId, generationId, role, label, task,
    /// workspaceRoot, childRuntime, childThinkingLevel, depth })`: called once per prepared
    /// depth-1 run before the child starts (never for Bots). Default: no watchdog.
    fn create_watchdog_controller(
        &self,
        _identity: &SubagentRunIdentity,
        _task: &SubagentTaskRequest,
        _authority: &SubagentAuthorityV2,
        _child_model: &ResolvedSupervisorChildModel,
    ) -> Option<crate::acceptance::SupervisorWatchdogController> {
        None
    }

    /// TS `resolveCustomAgent(agentName, workspaceRoot)`: the TOCTOU disk resolution of an
    /// approved custom Markdown agent at launch. Default: custom agents are unavailable.
    fn resolve_custom_agent<'a>(
        &'a self,
        _agent_name: &'a str,
        _workspace_root: &'a str,
    ) -> BoxFuture<'a, Result<crate::agent_discovery::ResolvedApprovedCustomSubagent, String>> {
        Box::pin(async { Err("Custom subagents are unavailable for this run.".to_owned()) })
    }

    /// A workflow stage was prepared outside [`Self::prepare_run_v2`]: its child runs through
    /// [`Self::run_child`] under this grant, in this folder, and publishes as this run.
    fn stage_prepared(&self, _stage: &SupervisorStageBinding) {}

    /// The detach record additions for one prepared foreground run. Default: the supervisor's
    /// workspace root, no worktree, no custom agent.
    fn detach_details(&self, _identity: &SubagentRunIdentity) -> SupervisorDetachDetails {
        SupervisorDetachDetails::default()
    }
}

pub struct SubagentSupervisorConfig {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub thinking_level: String,
    pub default_execution: SubagentExecutionModeV2,
    pub policy: SupervisorPolicy,
    pub clock: Option<Arc<dyn Clock>>,
    pub now_f64: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    pub uuid_fn: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    pub projector: Option<Arc<Mutex<SubagentEventProjector>>>,
    pub health_metrics: Option<Arc<dyn SupervisorHealthMetricsSink>>,
    pub on_live_snapshots: Option<Arc<dyn Fn(Vec<SubagentRunSnapshot>) + Send + Sync>>,
    pub on_live_transcript: Option<Arc<dyn Fn(SubagentTranscriptUpdateV1) + Send + Sync>>,
}

#[derive(Clone)]
struct ActiveRunHandle {
    detached: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    signal: CancellationToken,
    cancel_reason: Arc<std::sync::Mutex<Option<String>>>,
    guidance_stopped: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SupervisorFlushOptions {
    pub transcript_wait_ms: Option<u64>,
    pub skip_transcripts: bool,
}

/// `SubagentSupervisor`: orchestrates foreground, nested, and background subagent execution.
/// Keeps a dispatched depth-1 tree run's lease reachable for its nested batch until it settles.
struct TreeLeaseRegistration {
    leases: Arc<std::sync::Mutex<HashMap<String, SubagentTreeExecutionLeaseV2>>>,
    run_id: String,
}

impl TreeLeaseRegistration {
    fn register(
        leases: &Arc<std::sync::Mutex<HashMap<String, SubagentTreeExecutionLeaseV2>>>,
        run_id: String,
        lease: SubagentTreeExecutionLeaseV2,
    ) -> Self {
        leases.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(run_id.clone(), lease);
        Self { leases: Arc::clone(leases), run_id }
    }
}

impl Drop for TreeLeaseRegistration {
    fn drop(&mut self) {
        self.leases.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.run_id);
    }
}

pub struct SubagentSupervisor {
    config: SubagentSupervisorConfig,
    hooks: Arc<dyn SupervisorHooks>,
    clock: Arc<dyn Clock>,
    launches_used: AtomicUsize,
    group_counter: AtomicUsize,
    active_runs: Mutex<HashMap<String, ActiveRunHandle>>,
    parent_cancelled: AtomicBool,
    tree_sealed_expired: AtomicBool,
    time_limit: SubagentTimeLimit,
    cancellation_grace_ms: u64,
    max_active: usize,
    compaction_engine: Option<String>,
    workspace_root: String,
    has_workspace_hooks: bool,
    permission: String,
    stop_hooks: Option<Arc<dyn SupervisorStopHooks>>,
    stop_hooks_fired: std::sync::Mutex<HashSet<String>>,
    analytics: Option<Arc<dyn SupervisorAnalyticsSink>>,
    model_selector: Option<Arc<dyn SupervisorModelSelector>>,
    helper_context_loader: Option<Arc<dyn SupervisorHelperContextLoader>>,
    transcript_factory: Option<TranscriptFactoryFn>,
    recordings: Arc<SubagentTranscriptRecordings>,
    tree_budget: Arc<SharedTreeBudget>,
    pending_guidance_fn: std::sync::Mutex<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    custom_tree_deadline: bool,
    slots: Arc<Semaphore>,
    /// Live depth-1 foreground runs eligible to detach into background execution.
    detachable_runs: DetachableRuns,
    /// Live child steer hooks for foreground control-plane steering.
    live_steers: LiveSteers,
    /// TS `forkOverflowProfileRoot`: where pruned-fork overflow sidecars are written.
    fork_overflow_profile_root: Option<std::path::PathBuf>,
    /// TS `isAttendedWorkspaceChat` (cached "full" fork precondition 1).
    attended_workspace_chat: bool,
    /// TS `workspaceRevision` (cached "full" fork workspace revision precondition).
    fork_workspace_revision: Option<String>,
    /// The child model's wire API (`model.api`) for cached "full" fork preconditions.
    fork_model_api: Option<ForkModelApiFn>,
    /// TS `readParentSideCallPrefix`: the parent chat's latest warm prompt-cache prefix.
    parent_prefix_reader: Option<ParentPrefixReaderFn>,
    /// TS `inheritedCeiling` (`inheritedSubagentReadToolCeiling(excludeToolNames)`): the read
    /// tools a child may inherit from the parent turn.
    inherited_ceiling: Vec<String>,
    /// TS `escalationRegistry` (llm-client passes it only for escalation-eligible chats).
    escalation_registry: Option<Arc<crate::escalation_v2::SubagentEscalationRegistryV2>>,
    /// TS `tree.lease` per dispatched depth-1 tree run: a delegating helper's nested batch
    /// reserves its descendants through it (`lease.runDescendants`).
    tree_leases: Arc<std::sync::Mutex<HashMap<String, SubagentTreeExecutionLeaseV2>>>,
    /// Parent run ids whose nested batch failed projection durability (TS `abortTree(reason)`);
    /// every other nested failure is the helper's tool error only.
    nested_projection_failures: std::sync::Mutex<HashSet<String>>,
    /// Workflow stages between their preparation and their settled result.
    stages: std::sync::Mutex<HashMap<String, stage_child::PreparedStage>>,
}

/// Resolves a child model's wire API (`anthropic-messages`, `openai-responses`, ...) from its
/// provider and model ids.
pub type ForkModelApiFn = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// TS `readParentSideCallPrefix: () => Promise<SideCallPrefix | undefined>`.
pub type ParentPrefixReaderFn = Arc<
    dyn Fn() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>> + Send>,
        > + Send
        + Sync,
>;

/// One task's resolved fork context (TS `resolvedTaskForks` entries; a cached "full" fork needs a
/// warm parent prompt-cache prefix, which this build never records, so only pruned remains).
struct ResolvedPrunedFork {
    capture: crate::forked_context::PrunedSubagentContextCapture,
}

impl SubagentSupervisor {
    pub fn new(config: SubagentSupervisorConfig, hooks: Arc<dyn SupervisorHooks>) -> Self {
        let clock = config.clock.clone().unwrap_or_else(|| Arc::new(SystemClock::new()));
        let custom_tree_deadline = config.policy.tree_deadline_ms != DEFAULT_TREE_DEADLINE_MS;
        Self {
            config,
            hooks,
            clock,
            launches_used: AtomicUsize::new(0),
            group_counter: AtomicUsize::new(0),
            active_runs: Mutex::new(HashMap::new()),
            parent_cancelled: AtomicBool::new(false),
            tree_leases: Arc::default(),
            nested_projection_failures: std::sync::Mutex::new(HashSet::new()),
            stages: std::sync::Mutex::new(HashMap::new()),
            tree_sealed_expired: AtomicBool::new(false),
            time_limit: SubagentTimeLimit::Chat,
            cancellation_grace_ms: crate::child_runtime::DEFAULT_SUBAGENT_CANCELLATION_GRACE_MS,
            max_active: 2,
            compaction_engine: None,
            workspace_root: "/workspace".to_owned(),
            has_workspace_hooks: true,
            permission: "full".to_owned(),
            stop_hooks: None,
            stop_hooks_fired: std::sync::Mutex::new(HashSet::new()),
            analytics: None,
            model_selector: None,
            helper_context_loader: None,
            transcript_factory: None,
            recordings: Arc::new(SubagentTranscriptRecordings::new()),
            tree_budget: Arc::new(SharedTreeBudget::default()),
            pending_guidance_fn: std::sync::Mutex::new(None),
            custom_tree_deadline,
            slots: Arc::new(Semaphore::new(SUPERVISOR_RUN_SLOTS)),
            detachable_runs: Arc::new(std::sync::Mutex::new(HashMap::new())),
            live_steers: Arc::new(std::sync::Mutex::new(HashMap::new())),
            fork_overflow_profile_root: None,
            attended_workspace_chat: false,
            fork_workspace_revision: None,
            fork_model_api: None,
            parent_prefix_reader: None,
            inherited_ceiling: crate::capability_profile::SUBAGENT_READ_TOOL_NAMES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            escalation_registry: None,
        }
    }

    /// TS `escalationRegistry`: depth-1 helpers of a non-Bot run get `contact_supervisor`.
    pub fn with_escalation_registry(
        mut self,
        registry: Arc<crate::escalation_v2::SubagentEscalationRegistryV2>,
    ) -> Self {
        self.escalation_registry = Some(registry);
        self
    }

    /// TS `forkOverflowProfileRoot` (`app.getPath("userData")`).
    pub fn with_fork_overflow_profile_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.fork_overflow_profile_root = Some(root.into());
        self
    }

    /// TS `isAttendedWorkspaceChat`.
    pub fn with_attended_workspace_chat(mut self, attended: bool) -> Self {
        self.attended_workspace_chat = attended;
        self
    }

    /// TS `workspaceRevision`.
    pub fn with_workspace_revision(mut self, revision: Option<String>) -> Self {
        self.fork_workspace_revision = revision;
        self
    }

    /// The child model's wire API lookup used by cached "full" fork preconditions.
    pub fn with_fork_model_api(mut self, lookup: ForkModelApiFn) -> Self {
        self.fork_model_api = Some(lookup);
        self
    }

    /// TS `readParentSideCallPrefix` (llm-client: `chatSideCallPrefixes.latest(chatId)`).
    pub fn with_parent_prefix_reader(mut self, reader: ParentPrefixReaderFn) -> Self {
        self.parent_prefix_reader = Some(reader);
        self
    }

    /// TS `inheritedCeiling`: the parent turn's read-tool ceiling (`[]` for a Bot without a
    /// home folder; the read tools the turn did not exclude otherwise).
    pub fn with_inherited_ceiling(mut self, ceiling: Vec<String>) -> Self {
        self.inherited_ceiling = ceiling;
        self
    }

    /// TS `getDetachableForegroundRun(runId)`.
    pub fn detachable_foreground_run(&self, run_id: &str) -> Option<SupervisorDetachableRun> {
        self.detachable_runs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(run_id).cloned()
    }

    /// TS `this.liveChildren.get(runId)?.steer?.(instruction)`: steers a live foreground child.
    /// `false` when the run has no live session.
    pub fn steer_live_child(&self, run_id: &str, instruction: &str) -> bool {
        let slot = self.live_steers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(run_id).cloned();
        slot.is_some_and(|s| s.steer(instruction))
    }

    pub fn with_time_limit(mut self, limit: SubagentTimeLimit) -> Self {
        self.time_limit = limit;
        if limit == SubagentTimeLimit::Bot && !self.custom_tree_deadline {
            self.config.policy.tree_deadline_ms = BOT_TREE_DEADLINE_MS;
        }
        self
    }

    pub fn with_cancellation_grace_ms(mut self, ms: u64) -> Self {
        self.cancellation_grace_ms = ms;
        self
    }

    pub fn with_max_active(mut self, max_active: usize) -> Self {
        let m = max_active.max(1);
        self.max_active = m;
        self.slots = Arc::new(Semaphore::new(m));
        self
    }

    pub fn with_local_deployment(self, local: bool) -> Self {
        if local { self.with_max_active(1) } else { self }
    }

    pub fn with_compaction_engine(mut self, engine: impl Into<String>) -> Self {
        self.compaction_engine = Some(engine.into());
        self
    }

    pub fn with_workspace_root(mut self, root: impl Into<String>, has_workspace: bool) -> Self {
        self.workspace_root = root.into();
        self.has_workspace_hooks = has_workspace;
        self
    }

    pub fn with_permission(mut self, permission: impl Into<String>) -> Self {
        self.permission = permission.into();
        self
    }

    pub fn with_stop_hooks(mut self, hooks: Arc<dyn SupervisorStopHooks>) -> Self {
        self.stop_hooks = Some(hooks);
        self
    }

    pub fn with_analytics(mut self, sink: Arc<dyn SupervisorAnalyticsSink>) -> Self {
        self.analytics = Some(sink);
        self
    }

    pub fn with_model_selector(mut self, selector: Arc<dyn SupervisorModelSelector>) -> Self {
        self.model_selector = Some(selector);
        self
    }

    pub fn with_helper_context_loader(mut self, loader: Arc<dyn SupervisorHelperContextLoader>) -> Self {
        self.helper_context_loader = Some(loader);
        self
    }

    pub fn with_transcript_factory(mut self, factory: TranscriptFactoryFn) -> Self {
        self.transcript_factory = Some(factory);
        self
    }

    pub fn observe_pending_user_guidance(&self, f: Arc<dyn Fn() -> bool + Send + Sync>) {
        *self.pending_guidance_fn.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(f);
    }

    fn has_pending_user_guidance(&self) -> bool {
        let cb = self.pending_guidance_fn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        cb.is_some_and(|f| f())
    }

    /// Stops all currently live (running + queued) children for user guidance while allowing the
    /// parent supervisor call to return normally. Returns the number of live children signalled.
    pub async fn stop_live_children_for_guidance(&self) -> usize {
        let runs: Vec<ActiveRunHandle> = self.active_runs.lock().await.values().cloned().collect();
        let mut count = 0usize;
        for h in runs {
            if h.detached.load(Ordering::Acquire) {
                continue;
            }
            if !h.guidance_stopped.swap(true, Ordering::AcqRel) {
                h.stop_flag.store(true, Ordering::Release);
                *h.cancel_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(GUIDANCE_STOP_WARNING.to_owned());
                h.signal.cancel();
                count += 1;
            }
        }
        count
    }

    /// Flushes projector/run snapshots and optionally helper transcript saves.
    pub async fn flush(&self, options: Option<SupervisorFlushOptions>) {
        if let Some(ref proj) = self.config.projector {
            proj.lock().await.flush().await;
        }
        let opts = options.unwrap_or_default();
        if !opts.skip_transcripts {
            self.recordings.flush_with_wait(opts.transcript_wait_ms).await;
        }
    }

    pub async fn flush_transcripts_only(&self, wait_ms: Option<u64>) {
        self.recordings.flush_with_wait(wait_ms).await;
    }

    fn note_nested_projection_failure(&self, parent: Option<&SubagentAuthorityV2>) {
        if let Some(p) = parent {
            self.nested_projection_failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(p.run_id.clone());
        }
    }
    fn take_nested_projection_failure(&self, parent_run_id: &str) -> bool {
        self.nested_projection_failures.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(parent_run_id)
    }
    pub fn launches_used(&self) -> usize {
        self.launches_used.load(Ordering::Acquire)
    }
    /// Charges launches spent by this generation's workflow half (`runPipeline` / `runWorkflow`).
    pub fn record_launches(&self, count: usize) {
        self.launches_used.fetch_add(count, Ordering::AcqRel);
    }
    /// The generation's launch budget (`policy.launchBudget`).
    pub fn launch_budget(&self) -> usize {
        self.config.policy.launch_budget
    }
    pub fn generation_id(&self) -> &str {
        &self.config.generation_id
    }
    pub fn chat_id(&self) -> &str {
        &self.config.chat_id
    }
    pub fn workspace_id(&self) -> &str {
        &self.config.workspace_id
    }

    fn now_ms_f64(&self) -> f64 {
        if let Some(f) = self.config.now_f64.as_ref() { f() } else { self.clock.now_ms() as f64 }
    }

    /// TS the foreground V2 batch's tree ledger + scheduler: validates the shared root, sizes
    /// the ledger from the prepared authorities, and reserves every child atomically.
    #[allow(clippy::type_complexity)]
    fn admit_foreground_tree(
        &self,
        authorities: &[(&SubagentAuthorityV2, bool)],
        task_count: usize,
    ) -> Result<(Arc<SubagentTreeBudgetLedgerV2>, Vec<SubagentTreeAdmissionV2>), String> {
        let nodes = create_foreground_subagent_tree_v2(authorities, None)?;
        let min_of = |f: &dyn Fn(&SubagentAuthorityV2) -> u64| authorities.iter().map(|(a, _)| f(a)).min().unwrap_or(1);
        let sum_of = |f: &dyn Fn(&SubagentAuthorityV2) -> u64| authorities.iter().map(|(a, _)| f(a)).sum::<u64>();
        let max_active = min_of(&|a| u64::from(a.budgets.max_active)).max(1);
        let ledger = Arc::new(SubagentTreeBudgetLedgerV2::new(
            SubagentTreeBudgetLimitsV2 {
                max_depth: 2,
                // TS `maxLaunches: remainingLaunches`: descendants spend the same generation
                // launch budget as their depth-1 parents.
                max_launches: u32::try_from(
                    self.config.policy.launch_budget.saturating_sub(self.launches_used.load(Ordering::Acquire)),
                )
                .unwrap_or(u32::MAX)
                .max(u32::try_from(task_count).unwrap_or(u32::MAX))
                .max(1),
                max_active: u32::try_from(max_active).unwrap_or(u32::MAX),
                max_queued: u32::try_from(min_of(&|a| u64::from(a.budgets.max_queued))).unwrap_or(u32::MAX),
                max_tokens: min_of(&|a| a.budgets.max_tokens),
                max_tool_calls: u32::try_from(min_of(&|a| u64::from(a.budgets.max_tool_calls))).unwrap_or(u32::MAX),
                max_turns: u32::try_from(sum_of(&|a| u64::from(a.budgets.max_turns)).clamp(1, 512)).unwrap_or(512),
                max_network_operations: u32::try_from(
                    sum_of(&|a| u64::from(a.budgets.max_network_operations)).clamp(1, 512),
                )
                .unwrap_or(512),
                max_wall_time_ms: i64::try_from(self.effective_tree_deadline_ms()).unwrap_or(i64::MAX).max(1),
                max_output_chars: min_of(&|a| u64::from(a.budgets.max_output_chars)),
            },
            None,
        )?);
        // TS `{ local: 1, hosted: 2 }`, never above this supervisor's configured run slots or
        // the ledger's active ceiling.
        let hosted = SUPERVISOR_RUN_SLOTS.min(self.max_active).min(max_active as usize).max(1);
        let scheduler = SubagentTreeSchedulerV2::new(Arc::clone(&ledger), hosted as u32, 1)?;
        let admissions = scheduler.admit(nodes.into_iter().map(|n| (n, SubagentDeploymentLane::Hosted)).collect())?;
        Ok((ledger, admissions))
    }

    fn effective_tree_deadline_ms(&self) -> u64 {
        if self.time_limit == SubagentTimeLimit::Bot && !self.custom_tree_deadline {
            BOT_TREE_DEADLINE_MS
        } else {
            self.config.policy.tree_deadline_ms
        }
    }

    fn allocate_safe_nonce(&self) -> Result<String, String> {
        for _ in 0..MAX_SAFE_UUID_RETRIES {
            let candidate = match self.config.uuid_fn.as_ref() {
                Some(f) => f(),
                None => uuid::Uuid::new_v4().to_string(),
            };
            let run_id = format!("run-{candidate}");
            let child_id = format!("child-{candidate}");
            if is_safe_subagent_identifier(&run_id) && is_safe_subagent_identifier(&child_id) {
                return Ok(candidate);
            }
        }
        Err("Failed to allocate a renderer-safe subagent run identifier.".to_owned())
    }

    fn fire_stop_hook_once(&self, run_id: &str, result: &SubagentTaskResult) {
        let Some(ref stop_hooks) = self.stop_hooks else {
            return;
        };
        {
            let mut fired = self.stop_hooks_fired.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !fired.insert(run_id.to_owned()) {
                return;
            }
        }
        let status = match result.status {
            SubagentTaskStatus::Completed => "completed",
            SubagentTaskStatus::Failed => "failed",
            SubagentTaskStatus::TimedOut => "timed_out",
            SubagentTaskStatus::Interrupted => "interrupted",
        };
        stop_hooks.on_subagent_stop(SupervisorStopHookEvent {
            event: "SubagentStop".to_owned(),
            agent_id: run_id.to_owned(),
            role: result.role,
            label: result.label.clone(),
            status: status.to_owned(),
            session_id: self.config.chat_id.clone(),
            cwd: self.workspace_root.clone(),
            last_assistant_message: result.summary.clone(),
            idempotency_key: format!("subagent-stop:{run_id}"),
            include_workspace_scope: self.has_workspace_hooks,
        });
    }

    /// Stops a single active run by `run_id`. Returns `true` if the run was active.
    pub async fn stop_run(&self, run_id: &str) -> bool {
        let handle = self.active_runs.lock().await.get(run_id).cloned();
        if let Some(h) = handle {
            h.stop_flag.store(true, Ordering::Release);
            *h.cancel_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some("STOP_CHILD:Stopped by user.".to_owned());
            h.signal.cancel();
            true
        } else {
            false
        }
    }

    /// Stops all active runs in this supervisor (parent cancellation / shutdown).
    pub async fn stop_all(&self) -> usize {
        self.parent_cancelled.store(true, Ordering::Release);
        let handles: Vec<ActiveRunHandle> = self.active_runs.lock().await.values().cloned().collect();
        for h in &handles {
            if h.detached.load(Ordering::Acquire) {
                continue;
            }
            h.stop_flag.store(true, Ordering::Release);
            h.signal.cancel();
        }
        handles.len()
    }

    /// Emits a live transcript delta to subscribers (used by `aiden-desktop` `StreamEvent::SubagentTranscript`).
    pub fn emit_transcript_update(&self, update: SubagentTranscriptUpdateV1) {
        if let Some(cb) = self.config.on_live_transcript.as_ref() {
            cb(update);
        }
    }

    /// Manages background/control actions (`status`, `wait`, `stop`, `steer`, `retry`, `resume`, `detach`).
    pub async fn manage(&self, action: SubagentManagementToolAction) -> Result<String, String> {
        self.hooks.manage_action(action).await
    }

    /// TS `execute(input)`'s parse options: Bot replies never get structured output, acceptance
    /// gates, custom agents or fork mode, whatever the caller allows.
    pub fn request_parse_options(
        &self,
        base: crate::contracts::ParseSubagentToolRequestOptions,
    ) -> crate::contracts::ParseSubagentToolRequestOptions {
        let bot = self.time_limit == SubagentTimeLimit::Bot;
        crate::contracts::ParseSubagentToolRequestOptions {
            allow_structured_output: base.allow_structured_output && !bot,
            allow_acceptance_gates: base.allow_acceptance_gates && !bot,
            allow_custom_agents: base.allow_custom_agents && !bot,
            allow_fork_mode: base.allow_fork_mode && !bot,
            ..base
        }
    }

    /// TS `execute(input: unknown)`: parses the raw tool input under [`Self::request_parse_options`]
    /// and executes it.
    pub async fn execute_input(
        &self,
        input: &Value,
        base: crate::contracts::ParseSubagentToolRequestOptions,
    ) -> Result<String, String> {
        let request = crate::contracts::parse_subagent_tool_request(input, &self.request_parse_options(base))?;
        self.execute(request).await
    }

    /// Executes a subagent tool request (foreground or background).
    pub async fn execute(&self, request: SubagentToolRequest) -> Result<String, String> {
        self.execute_inner(request, None, false, None, None, None).await
    }

    /// Executes a subagent tool request on an `Arc<SubagentSupervisor>`, enabling nested
    /// depth-2 delegation when granted.
    pub async fn execute_arc(self: &Arc<Self>, request: SubagentToolRequest) -> Result<String, String> {
        self.execute_with_options(request, None, false, None).await
    }

    /// Executes a subagent tool request with parent cancellation token, renewal credit, and
    /// optional explicit cancel reason.
    pub async fn execute_with_options(
        self: &Arc<Self>,
        request: SubagentToolRequest,
        parent_signal: Option<CancellationToken>,
        renewed: bool,
        cancel_reason: Option<String>,
    ) -> Result<String, String> {
        self.execute_inner(request, parent_signal, renewed, cancel_reason, None, Some(Arc::clone(self))).await
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_inner<'a>(
        &'a self,
        mut request: SubagentToolRequest,
        parent_signal: Option<CancellationToken>,
        renewed: bool,
        cancel_reason: Option<String>,
        nested_parent: Option<(SubagentAuthorityV2, Option<SubagentContextCapture>)>,
        self_arc: Option<Arc<Self>>,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let is_nested = nested_parent.is_some();
            let has_follow_up = request.tasks.iter().any(|t| t.previous_run_id.is_some());

            // Follow-up routing: always foreground; explicit background follow-up is rejected.
            if has_follow_up {
                if request.execution == Some(SubagentExecutionModeV2::Background) {
                    return Err(
                        "Helper follow-up runs in the foreground to preserve its saved conversation.".to_owned()
                    );
                }
                request.execution = Some(SubagentExecutionModeV2::Foreground);
            }

            // TS `executeNestedBatch` always runs its depth-2 batch in the foreground, under the
            // waiting parent's tree lease.
            let effective_execution = if is_nested {
                SubagentExecutionModeV2::Foreground
            } else {
                request.execution.unwrap_or(self.config.default_execution)
            };
            if effective_execution == SubagentExecutionModeV2::Background {
                if request.context == SubagentContextModeV2::Fork {
                    return Err("Background subagents require a fresh context.".to_owned());
                }
                return self.hooks.launch_background_batch(request).await;
            }

            let task_count = request.tasks.len();
            if task_count == 0 {
                return Err("Subagent request requires at least one task.".to_owned());
            }

            // Check Bot reply limit before anything else.
            if self.time_limit == SubagentTimeLimit::Bot {
                let now_f64 = self.now_ms_f64();
                let rem = self.config.policy.reply_clock.remaining_ms(now_f64, self.effective_tree_deadline_ms()).await;
                if self.config.policy.reply_clock.is_limit_reached() || rem == 0 {
                    self.config.policy.reply_clock.mark_limit_reached();
                    return Ok(BOT_SUBAGENT_LIMIT_REACHED_RESULT.to_owned());
                }
            }

            // Check pending user guidance before spending any launch budget.
            if !is_nested && self.has_pending_user_guidance() {
                let results: Vec<SubagentTaskResult> = request
                    .tasks
                    .iter()
                    .map(|t| {
                        make_sup_result(
                            t,
                            SubagentTaskStatus::Interrupted,
                            String::new(),
                            Some(GUIDANCE_STOP_WARNING.to_owned()),
                        )
                    })
                    .collect();
                return Ok(format_supervisor_results(
                    &results,
                    &self.config.provider_id,
                    &self.config.model_id,
                    &self.config.thinking_level,
                ));
            }

            // Check shared tree budget ceiling (only a user-renewed single follow-up may continue).
            if let Some(sealed) = self.tree_budget.check_limits_sync() {
                let single_renewed_follow_up = renewed && task_count == 1 && request.tasks[0].previous_run_id.is_some();
                if single_renewed_follow_up {
                    self.tree_budget.reset_for_renewal();
                } else {
                    return Err(sealed);
                }
            }

            // Check previously sealed expired tree deadline OR elapsed reply clock before admission.
            if self.tree_sealed_expired.load(Ordering::Acquire) {
                return Err("Subagent tree deadline elapsed.".to_owned());
            }
            let pre_rem =
                self.config.policy.reply_clock.remaining_ms(self.now_ms_f64(), self.effective_tree_deadline_ms()).await;
            // TS: once a run lifecycle (projector) is active, expiry is a pre-admission error with no
            // run; without one, step 3 below returns the legacy ordered timeout results and seals.
            if pre_rem == 0 && self.config.projector.is_some() {
                self.tree_sealed_expired.store(true, Ordering::Release);
                return Err("Subagent tree deadline elapsed before run admission.".to_owned());
            }

            // TS nested batches reserve through the parent's tree lease (`lease.runDescendants`),
            // whose ledger holds the generation's remaining launches.
            let nested_lease: Option<SubagentTreeExecutionLeaseV2> = nested_parent.as_ref().and_then(|(parent, _)| {
                self.tree_leases.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&parent.run_id).cloned()
            });
            // 1. Preflight generation launch budget without partial launches.
            let used_now = self.launches_used.load(Ordering::Acquire);
            if nested_lease.is_none() && used_now + task_count > self.config.policy.launch_budget {
                return Err(format!(
                    "Subagent launch budget exceeded ({used_now} + {task_count} > {}).",
                    self.config.policy.launch_budget
                ));
            }

            // TS `execute`: resolve each task's approved custom agent (TOCTOU disk read) and
            // narrow the task to it; an unavailable or unapproved agent fails the whole batch.
            let mut custom_agents: Vec<Option<SlotCustomAgent>> = Vec::with_capacity(task_count);
            for index in 0..task_count {
                let requested_capabilities =
                    crate::contracts::effective_subagent_task_capabilities(&request, &request.tasks[index]);
                let task = &mut request.tasks[index];
                let Some(agent_name) = task.agent.clone() else {
                    custom_agents.push(None);
                    continue;
                };
                if self.time_limit == SubagentTimeLimit::Bot || is_nested {
                    return Err("Custom subagents are unavailable for this run.".to_owned());
                }
                let resolved = self.hooks.resolve_custom_agent(&agent_name, &self.workspace_root).await?;
                let narrowed = crate::custom_agents::apply_custom_agent_narrowing(
                    crate::custom_agents::CustomAgentNarrowingInput {
                        definition: &resolved.definition,
                        requested_role: task.role,
                        requested_capabilities,
                        inherited_read_ceiling: self.inherited_ceiling.clone(),
                        requested_max_turns: task.max_turns,
                        default_max_turns: self.config.policy.default_max_turns,
                        requested_model: task.model.clone(),
                        requested_effort: task.effort.clone(),
                    },
                )?;
                task.role = narrowed.role;
                task.capabilities = Some(narrowed.capabilities);
                if task.max_turns.is_some() || resolved.definition.max_turns.is_some() {
                    task.max_turns = Some(narrowed.max_turns);
                }
                if narrowed.model.is_some() {
                    task.model = narrowed.model;
                }
                if narrowed.effort.is_some() {
                    task.effort = narrowed.effort;
                }
                task.agent = Some(resolved.definition.name.clone());
                custom_agents.push(Some((
                    SupervisorDetachCustomAgent {
                        name: resolved.definition.name.clone(),
                        prompt_body: resolved.definition.prompt_body.clone(),
                        digest: resolved.definition.digest.clone(),
                    },
                    narrowed.read_tool_ceiling,
                    SupervisorAgentProfile {
                        agent_name: resolved.definition.name.clone(),
                        source: match resolved.source {
                            crate::agent_trust_store::CustomAgentSource::Builtin => {
                                crate::refinements::SubagentAgentProfileSource::Builtin
                            }
                            crate::agent_trust_store::CustomAgentSource::User => {
                                crate::refinements::SubagentAgentProfileSource::User
                            }
                            crate::agent_trust_store::CustomAgentSource::Project => {
                                crate::refinements::SubagentAgentProfileSource::Project
                            }
                        },
                        custom_agent_memory_enabled: resolved.definition.memory_enabled == Some(true),
                    },
                    narrowed.allowed_write_tools,
                )));
            }

            // 2. Validate per-child model / effort overrides BEFORE preparing or projecting.
            let mut resolved_models: Vec<ResolvedSupervisorChildModel> = Vec::with_capacity(task_count);
            for task in &request.tasks {
                resolved_models.push(self.select_child_model(task).await?);
            }

            // 3. Check shared reply tree deadline.
            let now_f64 = self.now_ms_f64();
            let remaining_ms =
                self.config.policy.reply_clock.remaining_ms(now_f64, self.effective_tree_deadline_ms()).await;
            if remaining_ms == 0 {
                self.tree_sealed_expired.store(true, Ordering::Release);
                if let Some(hm) = self.config.health_metrics.as_ref() {
                    for _ in &request.tasks {
                        hm.terminal(SubagentRunState::TimedOut);
                    }
                }
                let results: Vec<SubagentTaskResult> = request
                    .tasks
                    .iter()
                    .map(|t| {
                        make_sup_result(
                            t,
                            SubagentTaskStatus::TimedOut,
                            "Tree deadline elapsed before child launch.".to_owned(),
                            Some("Tree deadline elapsed.".to_owned()),
                        )
                    })
                    .collect();
                return Ok(format_supervisor_results(
                    &results,
                    &self.config.provider_id,
                    &self.config.model_id,
                    &self.config.thinking_level,
                ));
            }

            // 4. Resolve helper follow-up context or forked context.
            let mut per_task_context: Vec<SubagentContextCapture> = Vec::with_capacity(task_count);
            let mut pruned_forks: Vec<Option<ResolvedPrunedFork>> = Vec::with_capacity(task_count);
            // TS `resolvedTaskForks[i].kind === "full"`: the parent prefix a task forks from.
            let mut cached_forks: Vec<Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>> =
                Vec::with_capacity(task_count);
            if has_follow_up {
                let loader = self
                    .helper_context_loader
                    .as_ref()
                    .ok_or_else(|| "Helper follow-up context loader is unavailable.".to_owned())?;
                for task in &mut request.tasks {
                    if let Some(ref prev_id) = task.previous_run_id {
                        let loaded = loader.load(prev_id.clone()).await?;
                        if loaded.role != task.role {
                            return Err("Helper follow-up must use the same role as the prior run.".to_owned());
                        }
                        task.label = loaded.label;
                        per_task_context.push(loaded.capture);
                    } else {
                        per_task_context.push(SubagentContextCapture {
                            mode: SubagentContextModeV2::Fresh,
                            revision_hash: "0".repeat(64),
                            chat_id: self.config.chat_id.clone(),
                            messages: Vec::new(),
                        });
                    }
                }
            } else if let Some((_, Some(explicit_fork))) = nested_parent.as_ref() {
                for _ in 0..task_count {
                    per_task_context.push(explicit_fork.clone());
                }
            } else if request.context == SubagentContextModeV2::Fork
                && let Some(fork_mode) = request.fork_mode.filter(|_| self.time_limit != SubagentTimeLimit::Bot)
            {
                // TS `allowForkMode`: pruned 64 KiB capture, or a cache-preserving "full" fork when
                // every cached-fork precondition holds; "auto" falls back to pruned, "full" fails closed.
                // TS `resolvedTaskForks`: `Some(revision)` marks a cached "full" task.
                let mut full_forks: Vec<Option<String>> = vec![None; task_count];
                let mut parent_prefix: Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix> = None;
                if fork_mode != crate::contracts::SubagentForkMode::Pruned {
                    // TS: the parent prefix is read once per batch, only for attended workspace chats.
                    parent_prefix = match (self.attended_workspace_chat, self.parent_prefix_reader.as_ref()) {
                        (true, Some(read)) => read().await,
                        _ => None,
                    };
                    let snapshot = match parent_prefix.as_ref() {
                        Some(prefix) => Some(crate::forked_context::cached_fork_prefix_snapshot(prefix).await),
                        None => None,
                    };
                    for (index, (task, model)) in request.tasks.iter().zip(&resolved_models).enumerate() {
                        let caps = crate::contracts::effective_subagent_task_capabilities(&request, task);
                        // TS `requiredToolsForTask(task, index)`, in its insertion order.
                        let custom = custom_agents.get(index).and_then(Option::as_ref);
                        let mut required: Vec<String> = Vec::new();
                        let mut require = |name: String| {
                            if !required.contains(&name) {
                                required.push(name);
                            }
                        };
                        if task.output_schema.is_some() {
                            require("submit_result".to_owned());
                        }
                        if custom.is_some_and(|(_, _, profile, _)| profile.custom_agent_memory_enabled)
                            && caps.workspace_write
                        {
                            require("agent_memory".to_owned());
                        }
                        if caps.workspace_read && self.permission != "none" {
                            let ceiling = custom.map_or(&self.inherited_ceiling, |(_, ceiling, _, _)| ceiling);
                            for name in ceiling {
                                require(name.clone());
                            }
                        }
                        if caps.workspace_write {
                            let default_writes = vec!["write_file".to_owned(), "edit_file".to_owned()];
                            let writes =
                                custom.and_then(|(_, _, _, allowed)| allowed.as_ref()).unwrap_or(&default_writes);
                            for name in writes {
                                require(name.clone());
                            }
                        }
                        if caps.shell == Some(true) {
                            require("run_command".to_owned());
                        }
                        if caps.web {
                            require("web_search".to_owned());
                        }
                        if caps.delegate == Some(true) {
                            require("subagent".to_owned());
                        }
                        let scopes: Vec<&crate::contracts::SubagentRequestedMcpScope> =
                            caps.mcp.iter().chain(caps.mcp_mutations.iter().flatten()).collect();
                        let mut peer_server_ids: Vec<String> = Vec::new();
                        for scope in &scopes {
                            if !peer_server_ids.contains(&scope.server_id) {
                                peer_server_ids.push(scope.server_id.clone());
                            }
                        }
                        for scope in &scopes {
                            for tool in &scope.tools {
                                require(crate::forked_context::subagent_mcp_agent_tool_name_for_binding(
                                    &scope.server_id,
                                    tool,
                                    &peer_server_ids,
                                ));
                            }
                        }
                        let api = self
                            .fork_model_api
                            .as_ref()
                            .and_then(|lookup| lookup(&model.provider_id, &model.model_id))
                            .unwrap_or_default();
                        let eligibility = crate::forked_context::evaluate_cached_fork_preconditions(
                            &crate::forked_context::EvaluateCachedForkInput {
                                chat_id: self.config.chat_id.clone(),
                                depth: 1,
                                is_attended_workspace_chat: self.attended_workspace_chat,
                                child_provider_id: model.provider_id.clone(),
                                child_model_api: api,
                                child_model_key: format!("{}/{}", model.provider_id, model.model_id),
                                child_thinking_level: model.thinking_level.clone(),
                                expected_workspace_revision: self.fork_workspace_revision.clone(),
                                prefix: snapshot.clone(),
                                required_child_tool_names: required,
                                shell_requested: caps.shell == Some(true),
                                child_tool_allowed_properties: HashMap::from([(
                                    "run_command".to_owned(),
                                    vec!["command".to_owned()],
                                )]),
                                now_ms: self.clock.now_ms(),
                            },
                        );
                        match eligibility {
                            crate::forked_context::CachedForkEligibility::Eligible { revision_hash, .. } => {
                                full_forks[index] = Some(revision_hash);
                            }
                            crate::forked_context::CachedForkEligibility::Ineligible { message, .. }
                                if fork_mode == crate::contracts::SubagentForkMode::Full =>
                            {
                                return Err(message);
                            }
                            crate::forked_context::CachedForkEligibility::Ineligible { .. } => {}
                        }
                    }
                }
                // TS `ensurePrunedCapture`: the persisted chat is loaded only when a task is pruned.
                let pruned = if full_forks.iter().any(Option::is_none) {
                    let persisted = self
                        .hooks
                        .load_persisted_chat_messages_for_fork()
                        .await?
                        .ok_or_else(|| "Forked subagent context requires a persisted chat.".to_owned())?;
                    Some(crate::forked_context::capture_pruned_subagent_context_from_raw(
                        &self.config.chat_id,
                        &persisted,
                        crate::forked_context::MAX_PRUNED_FORK_BYTES,
                        &[],
                    )?)
                } else {
                    None
                };
                let task_revisions: Vec<String> = full_forks
                    .iter()
                    .map(|full| match (full, pruned.as_ref()) {
                        (Some(revision), _) => revision.clone(),
                        (None, Some(pruned)) => pruned.capture.revision_hash.clone(),
                        (None, None) => String::new(),
                    })
                    .collect();
                // TS `batchContextRevision`: the shared revision, or a hash over every task's.
                let batch_revision = if task_revisions.iter().all(|r| *r == task_revisions[0]) {
                    task_revisions[0].clone()
                } else {
                    use sha2::Digest as _;
                    let json = serde_json::json!({ "batchForkRevisions": task_revisions }).to_string();
                    sha2::Sha256::digest(json.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
                };
                for full in &full_forks {
                    match (full, pruned.as_ref()) {
                        (Some(_), _) => {
                            per_task_context.push(SubagentContextCapture {
                                mode: SubagentContextModeV2::Fork,
                                revision_hash: batch_revision.clone(),
                                chat_id: self.config.chat_id.clone(),
                                messages: Vec::new(),
                            });
                            pruned_forks.push(None);
                            cached_forks.push(parent_prefix.clone());
                        }
                        (None, Some(pruned)) => {
                            let mut capture = pruned.capture.clone();
                            capture.revision_hash = batch_revision.clone();
                            per_task_context.push(capture);
                            pruned_forks.push(Some(ResolvedPrunedFork { capture: pruned.clone() }));
                            cached_forks.push(None);
                        }
                        (None, None) => unreachable!("a pruned capture exists whenever a task is not full"),
                    }
                }
            } else if request.context == SubagentContextModeV2::Fork {
                let persisted = self
                    .hooks
                    .load_persisted_chat_messages_for_fork()
                    .await?
                    .ok_or_else(|| "Forked subagent context requires a persisted chat.".to_owned())?;
                let cap = crate::forked_context::capture_persisted_subagent_context(
                    &self.config.chat_id,
                    0,
                    &persisted,
                    Some(32_000),
                )?;
                for _ in 0..task_count {
                    per_task_context.push(cap.clone());
                }
            } else {
                let fresh = SubagentContextCapture {
                    mode: SubagentContextModeV2::Fresh,
                    revision_hash: "0".repeat(64),
                    chat_id: self.config.chat_id.clone(),
                    messages: Vec::new(),
                };
                for _ in 0..task_count {
                    per_task_context.push(fresh.clone());
                }
            }

            // 5. Allocate identities and run all `prepare_run_v2` calls before projection/launch.
            let group_idx = self.group_counter.fetch_add(1, Ordering::AcqRel) + 1;
            let group_id = format!("{}:group-{group_idx}", self.config.generation_id);
            let mut identities = Vec::with_capacity(task_count);
            for _ in 0..task_count {
                let nonce = self.allocate_safe_nonce()?;
                identities.push(SubagentRunIdentity {
                    run_id: format!("run-{nonce}"),
                    group_id: group_id.clone(),
                    child_id: format!("child-{nonce}"),
                });
            }

            let parent_auth = nested_parent.as_ref().map(|(a, _)| a.clone());
            let batch_signal = Arc::new(BatchCancel::default());
            let parent_cancel_reason_arc = Arc::new(std::sync::Mutex::new(cancel_reason.clone()));

            struct PreparedSlot {
                identity: SubagentRunIdentity,
                task: SubagentTaskRequest,
                context: SubagentContextCapture,
                model: ResolvedSupervisorChildModel,
                prep: PreparedSubagentRunV2,
                stop_flag: Arc<AtomicBool>,
                signal: CancellationToken,
                cancel_reason: Arc<std::sync::Mutex<Option<String>>>,
                guidance_stopped: Arc<AtomicBool>,
                detached: Arc<AtomicBool>,
                /// The resolved custom agent and its narrowed read-tool ceiling.
                custom_agent: Option<SlotCustomAgent>,
                /// TS `context.cachedFork.prefix` for a cached "full" fork task.
                cached_fork: Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>,
            }

            let mut prepared_runs: Vec<PreparedSlot> = Vec::with_capacity(task_count);
            // TS `batchConcurrentWriters`: implementers and tasks requesting write or shell.
            let batch_concurrent_writers = request
                .tasks
                .iter()
                .filter(|task| {
                    let caps = crate::contracts::effective_subagent_task_capabilities(&request, task);
                    task.role == crate::wire::SubagentRole::Implementer
                        || caps.workspace_write
                        || caps.shell == Some(true)
                })
                .count();
            cached_forks.resize(task_count, None);
            for (((((identity, task), ctx), model), custom_agent), cached_fork) in identities
                .into_iter()
                .zip(request.tasks)
                .zip(per_task_context)
                .zip(resolved_models)
                .zip(custom_agents)
                .zip(cached_forks)
            {
                let stop_flag = Arc::new(AtomicBool::new(false));
                let detached = Arc::new(AtomicBool::new(false));
                let child_signal = batch_signal.child(Arc::clone(&detached));
                let child_reason = Arc::new(std::sync::Mutex::new(None));
                let sf = stop_flag.clone();
                let cs = child_signal.clone();
                let cr = child_reason.clone();
                let stop_cb: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |reason| {
                    sf.store(true, Ordering::Release);
                    *cr.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(format!("STOP_CHILD:{reason}"));
                    cs.cancel();
                });
                let eff_caps = task.capabilities.clone().or_else(|| request.capabilities.clone());
                let prep_res = self
                    .hooks
                    .prepare_run_v2(PrepareSupervisorRunInput {
                        identity: identity.clone(),
                        task: task.clone(),
                        requested_capabilities: eff_caps,
                        context_mode: ctx.mode,
                        context_revision: ctx.revision_hash.clone(),
                        deadline_ms: remaining_ms,
                        parent_authority: parent_auth.clone(),
                        resolved_model: Some(model.clone()),
                        stop_fn: stop_cb,
                        batch_concurrent_writers,
                    })
                    .await;
                match prep_res {
                    Ok(prep) => {
                        prepared_runs.push(PreparedSlot {
                            identity,
                            task,
                            context: ctx,
                            model,
                            prep,
                            stop_flag,
                            signal: child_signal,
                            cancel_reason: child_reason,
                            guidance_stopped: Arc::new(AtomicBool::new(false)),
                            detached,
                            custom_agent,
                            cached_fork,
                        });
                    }
                    Err(err) => {
                        for slot in prepared_runs {
                            abort_prepared_run(&slot.prep).await;
                        }
                        return Err(err);
                    }
                }
            }

            // Check parent cancellation right after prepare_run — abort ALL fulfilled preparations
            // without projecting, firing SubagentStop, or charging launch budget!
            let parent_aborted_during_prep = self.parent_cancelled.load(Ordering::Acquire)
                || parent_signal.as_ref().is_some_and(CancellationToken::is_cancelled);
            if parent_aborted_during_prep {
                for slot in prepared_runs {
                    abort_prepared_run(&slot.prep).await;
                }
                return Err(cancel_reason.unwrap_or_else(|| "Parent generation cancelled.".to_owned()));
            }

            // Check nested queue budget synchronously before projection (releases all preparations).
            if is_nested {
                let max_queued = prepared_runs
                    .first()
                    .and_then(|s| s.prep.authority.as_ref())
                    .map_or(8, |a| a.budgets.max_queued as usize);
                let current_active = self.active_runs.lock().await.len();
                if current_active + prepared_runs.len() > max_queued {
                    for slot in prepared_runs {
                        abort_prepared_run(&slot.prep).await;
                    }
                    return Err("Subagent queue budget exhausted.".to_owned());
                }
            }

            // Adopt shared tree budget limits from the first prepared V2 authority.
            for slot in &prepared_runs {
                if let Some(ref auth) = slot.prep.authority {
                    self.tree_budget.adopt_authority_limits(auth, is_nested).await;
                }
            }

            // TS foreground V2 batch: every prepared depth-1 authority shares one exact tree root,
            // and the children dispatch through one `SubagentTreeSchedulerV2(ledger, { local: 1,
            // hosted: 2 })` (V1 rollback and nested batches keep the flat run-slot path).
            let mut tree_admissions: Vec<Option<SubagentTreeAdmissionV2>> = Vec::new();
            let mut tree_ledger: Option<Arc<SubagentTreeBudgetLedgerV2>> = None;
            let v2_authorities: Vec<(&SubagentAuthorityV2, bool)> = prepared_runs
                .iter()
                .filter_map(|slot| slot.prep.authority.as_ref().map(|a| (a, slot.prep.workspace_root.is_some())))
                .collect();
            if !is_nested && !prepared_runs.is_empty() && v2_authorities.len() == prepared_runs.len() {
                let admitted = self.admit_foreground_tree(&v2_authorities, task_count);
                drop(v2_authorities);
                match admitted {
                    Ok((ledger, admissions)) => {
                        tree_ledger = Some(ledger);
                        tree_admissions = admissions.into_iter().map(Some).collect();
                    }
                    Err(e) => {
                        for slot in prepared_runs {
                            abort_prepared_run(&slot.prep).await;
                        }
                        return Err(e);
                    }
                }
            } else {
                drop(v2_authorities);
            }
            // TS `executeNestedBatch`: descendants of the exact live parent node, reserved
            // atomically before projection (a refused fan-out reaches the helper as its tool
            // error), then the nested turn / network-operation allowance is admitted.
            let mut nested_resume: Option<crate::nesting_core::SubagentTreeDescendantsFuture> = None;
            if let Some(lease) = nested_lease.as_ref() {
                let reserved = (|| {
                    let mut nodes = Vec::with_capacity(prepared_runs.len());
                    let mut turns = 0u32;
                    let mut network_operations = 0u32;
                    for slot in &prepared_runs {
                        let Some(auth) = slot.prep.authority.as_ref() else {
                            return Err("Nested V2 authority preparation was incomplete.".to_owned());
                        };
                        nodes.push((
                            create_subagent_tree_descendant_v2(
                                &lease.node,
                                &auth.run_id,
                                auth.capabilities.clone(),
                                subagent_logical_tool_ceiling_v2(auth),
                            )?,
                            SubagentDeploymentLane::Hosted,
                        ));
                        turns = turns.saturating_add(auth.budgets.max_turns);
                        network_operations = network_operations.saturating_add(auth.budgets.max_network_operations);
                    }
                    let (admissions, resume) = lease.admit_descendants(nodes)?;
                    lease.ledger().extend_allowance(turns, network_operations)?;
                    Ok((admissions, resume))
                })();
                match reserved {
                    Ok((admissions, resume)) => {
                        tree_ledger = Some(Arc::clone(lease.ledger()));
                        tree_admissions = admissions.into_iter().map(Some).collect();
                        nested_resume = Some(resume);
                    }
                    Err(e) => {
                        for slot in prepared_runs {
                            abort_prepared_run(&slot.prep).await;
                        }
                        return Err(e);
                    }
                }
            }

            // TS: persist credential-redacted pruned-fork overflow sidecars before projecting or
            // launching any child; fail closed on a write error.
            let mut written_overflow_run_ids: Vec<String> = Vec::new();
            if let Some(root) = self.fork_overflow_profile_root.as_ref() {
                for (slot, fork) in prepared_runs.iter().zip(&pruned_forks) {
                    let Some(fork) = fork else { continue };
                    if fork.capture.spilled_entries.is_empty() {
                        continue;
                    }
                    let payload = crate::forked_context::PrunedForkOverflowPayload {
                        version: 1,
                        chat_id: self.config.chat_id.clone(),
                        run_id: slot.identity.run_id.clone(),
                        created_at: self.clock.now_ms(),
                        total_spilled_bytes: fork.capture.spilled_entries.iter().map(|e| e.bytes).sum(),
                        entries: fork.capture.spilled_entries.clone(),
                    };
                    if let Err(err) = crate::forked_context::write_pruned_fork_overflow_sidecar(root, &payload) {
                        for run_id in &written_overflow_run_ids {
                            drop(std::fs::remove_dir_all(
                                crate::forked_context::subagent_forks_root_dir(root).join(run_id),
                            ));
                        }
                        for slot in prepared_runs {
                            abort_prepared_run(&slot.prep).await;
                        }
                        return Err(err);
                    }
                    written_overflow_run_ids.push(slot.identity.run_id.clone());
                }
            }

            // 6. Begin projection for every prepared run before launching any child.
            if let Some(proj) = self.config.projector.as_ref() {
                let p = proj.lock().await;
                for (idx, slot) in prepared_runs.iter().enumerate() {
                    let reg_res = p.register_with_model(
                        RegisterSubagentRunInput {
                            run_id: slot.identity.run_id.clone(),
                            group_id: slot.identity.group_id.clone(),
                            generation_id: self.config.generation_id.clone(),
                            child_id: slot.identity.child_id.clone(),
                            chat_id: self.config.chat_id.clone(),
                            workspace_id: self.config.workspace_id.clone(),
                            role: slot.task.role,
                            label: slot.task.label.clone(),
                            task: slot.task.task.clone(),
                            model_id: slot.model.model_id.clone(),
                            model_selection_source: Some(slot.model.selection_source),
                            context_window: slot.model.context_window,
                        },
                        Some(RegisterSubagentRunModel {
                            provider_id: slot.model.provider_id.clone(),
                            thinking_level: slot.model.thinking_level.clone(),
                        }),
                    );
                    if let Err(err) = reg_res {
                        self.note_nested_projection_failure(parent_auth.as_ref());
                        for s in prepared_runs.iter().skip(idx) {
                            abort_prepared_run(&s.prep).await;
                            // TS: sidecars of runs never projected are deleted.
                            if let Some(root) = self.fork_overflow_profile_root.as_ref()
                                && written_overflow_run_ids.contains(&s.identity.run_id)
                            {
                                drop(std::fs::remove_dir_all(
                                    crate::forked_context::subagent_forks_root_dir(root).join(&s.identity.run_id),
                                ));
                            }
                        }
                        return Err(err);
                    }
                }
                self.emit_projector_snapshots(&p);

                // TS `await this.input.projector?.flush()`: the canonical initial durability
                // barrier holds every batch (depth 1 and nested) before any child launches.
                if let Err(flush_err) = p.flush_result().await {
                    self.note_nested_projection_failure(parent_auth.as_ref());
                    for slot in &prepared_runs {
                        let res = make_sup_result(
                            &slot.task,
                            SubagentTaskStatus::Failed,
                            String::new(),
                            Some(flush_err.clone()),
                        );
                        if let Some(complete) = slot.prep.complete.as_ref() {
                            let _ = complete(&res);
                        }
                        let _ = p.finish(FinishSubagentRunInput {
                            run_id: slot.identity.run_id.clone(),
                            state: SubagentRunState::Failed,
                            report: None,
                            error: Some(flush_err.clone()),
                            warnings: Vec::new(),
                            turns: None,
                            tools: None,
                            tokens: None,
                            report_truncated: false,
                        });
                        self.fire_stop_hook_once(&slot.identity.run_id, &res);
                    }
                    self.emit_projector_snapshots(&p);
                    return Err(flush_err);
                }
            }

            // Commit launch count & record analytics once preflight & projection succeeded.
            self.launches_used.fetch_add(task_count, Ordering::AcqRel);
            if let Some(ref analytics) = self.analytics {
                for slot in &prepared_runs {
                    analytics.record(SupervisorAnalyticsEvent {
                        event: "subagent_launched".to_owned(),
                        role: slot.task.role,
                        execution: SubagentExecutionModeV2::Foreground,
                    });
                }
            }

            // Register live runs (so stop_run / stop_all / stop_live_children_for_guidance see them).
            {
                let mut active = self.active_runs.lock().await;
                for slot in &prepared_runs {
                    active.insert(
                        slot.identity.run_id.clone(),
                        ActiveRunHandle {
                            stop_flag: slot.stop_flag.clone(),
                            signal: slot.signal.clone(),
                            cancel_reason: slot.cancel_reason.clone(),
                            guidance_stopped: slot.guidance_stopped.clone(),
                            detached: slot.detached.clone(),
                        },
                    );
                }
            }

            // Wire parent_signal -> batch_signal propagation.
            let parent_cancel_watcher = parent_signal.as_ref().map(|psig| {
                let ps = psig.clone();
                let bs = batch_signal.clone();
                let active_reasons: Vec<Arc<std::sync::Mutex<Option<String>>>> =
                    prepared_runs.iter().map(|s| s.cancel_reason.clone()).collect();
                let parent_reason = parent_cancel_reason_arc.clone();
                tokio::spawn(async move {
                    ps.cancelled().await;
                    let r = parent_reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                    for cr in active_reasons {
                        let mut g = cr.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if g.is_none() {
                            *g = r.clone();
                        }
                    }
                    bs.cancel();
                })
            });

            // Compute fair per-child token share when multiple siblings share a V2 tree token budget.
            let tree_token_limit = *self.tree_budget.max_tokens.lock().await;
            let child_token_share =
                if task_count > 1 { tree_token_limit.map(|lim| lim / (task_count as u64)) } else { None };
            // TS `tokenShare = tree ? Math.floor(tree.ledger.limits.maxTokens / tasks.length)`:
            // the child runner's own allowance, which reserves its report turn before the share.
            let child_token_allowance = tree_token_limit.map(|lim| lim / (task_count.max(1) as u64));

            let shared_ceiling_hit = Arc::new(AtomicBool::new(false));
            let tree_deadline_hit = Arc::new(AtomicBool::new(false));
            let nested_fatal_error: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));

            // Optional real wall-clock timer for short tree deadlines / Bot reply limit; a helper's
            // pending question pauses it (TS `pauseTreeDeadline`).
            let tree_pause = Arc::new(TreeDeadlinePause::default());
            let deadline_timer_handle = if remaining_ms < 60_000 {
                let bs = batch_signal.clone();
                let tdh = tree_deadline_hit.clone();
                let pause = Arc::clone(&tree_pause);
                Some(tokio::spawn(async move {
                    pause.elapsed(tokio::time::Instant::now(), std::time::Duration::from_millis(remaining_ms)).await;
                    tdh.store(true, Ordering::Release);
                    bs.cancel();
                }))
            } else {
                None
            };

            // 7. Execute children through concurrency slots, preserving deterministic order.
            let mut join_set = tokio::task::JoinSet::new();
            let grace_ms = self.cancellation_grace_ms;
            let time_limit = self.time_limit;
            let reply_clock = self.config.policy.reply_clock.clone();
            let effective_deadline_ms = self.effective_tree_deadline_ms();
            let now_f64_fn = self.config.now_f64.clone();
            let clock_ref = self.clock.clone();

            let mut tree_admissions = tree_admissions.into_iter();
            for (idx, slot) in prepared_runs.into_iter().enumerate() {
                let tree_admission = tree_admissions.next().flatten();
                let tree_ledger_c = tree_ledger.clone();
                let max_turns = slot
                    .prep
                    .authority
                    .as_ref()
                    .map(|a| a.budgets.max_turns)
                    .or(slot.task.max_turns)
                    .unwrap_or(self.config.policy.default_max_turns);
                let child_share_hit = Arc::new(AtomicBool::new(false));
                let telemetry = Arc::new(SupervisorChildTelemetry {
                    budget: self.tree_budget.clone(),
                    child_tokens: Arc::new(AtomicU64::new(0)),
                    child_token_share,
                    child_signal: slot.signal.clone(),
                    batch_signal: batch_signal.clone(),
                    shared_ceiling_hit: shared_ceiling_hit.clone(),
                    child_share_hit: child_share_hit.clone(),
                    projector: self.config.projector.clone(),
                    run_id: slot.identity.run_id.clone(),
                    detached: Arc::clone(&slot.detached),
                    child_limits: SupervisorChildLimits {
                        max_tokens: child_token_allowance,
                        max_tool_calls: Some(crate::child_runtime::MAX_SUBAGENT_CHILD_TOOL_CALLS),
                        time_limit,
                    },
                });
                let transcript = self.transcript_factory.as_ref().map(|f| {
                    let rec = f(&slot.identity.run_id, &slot.task);
                    self.recordings.register(slot.identity.run_id.clone(), rec.clone());
                    rec
                });

                // Wire execute_nested ONLY for depth-1 children with delegation granted.
                let execute_nested: Option<SubagentExecuteNestedFn> = if !is_nested
                    && slot.prep.authority.as_ref().is_some_and(|a| a.depth == 1 && a.capabilities.delegation)
                    && let Some(ref sup_arc) = self_arc
                    && let Some(parent_a) = slot.prep.authority.clone()
                {
                    let sup = Arc::clone(sup_arc);
                    let fatal_slot = nested_fatal_error.clone();
                    let batch_sig_for_nested = batch_signal.clone();
                    Some(Arc::new(move |nested_req, sig, fork_ctx| {
                        let sup = Arc::clone(&sup);
                        let pa = parent_a.clone();
                        let fatal_slot = fatal_slot.clone();
                        let bs = batch_sig_for_nested.clone();
                        Box::pin(async move {
                            let parent_run_id = pa.run_id.clone();
                            let res = sup
                                .execute_inner(
                                    nested_req,
                                    Some(sig),
                                    false,
                                    None,
                                    Some((pa, fork_ctx)),
                                    Some(Arc::clone(&sup)),
                                )
                                .await;
                            // TS `abortTree(reason)` only when the nested batch's projection
                            // durability failed; a refused or failed nested launch is the
                            // helper's tool error.
                            if let Err(ref e) = res
                                && sup.take_nested_projection_failure(&parent_run_id)
                            {
                                *fatal_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(e.clone());
                                bs.cancel();
                            }
                            res
                        })
                    }))
                } else {
                    None
                };

                let hm_for_cleanup = self.config.health_metrics.clone();
                let on_cleanup_failure: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    if let Some(ref h) = hm_for_cleanup {
                        h.cleanup_failed();
                    }
                });

                let hooks = self.hooks.clone();
                let accept_hooks = self.hooks.clone();
                let accept_uuid = self.config.uuid_fn.clone();
                let accept_bot = self.time_limit == SubagentTimeLimit::Bot;
                let proj = self.config.projector.clone();
                let hm = self.config.health_metrics.clone();
                let on_snaps = self.config.on_live_snapshots.clone();
                let slots_sem = self.slots.clone();
                let recordings = self.recordings.clone();
                let compaction_engine = self.compaction_engine.clone();
                // TS `preparedRun.workspaceRoot ?? this.input.workspaceRoot`.
                let workspace_root = slot.prep.workspace_root.clone().unwrap_or_else(|| self.workspace_root.clone());
                let workspace_root_for_accept = workspace_root.clone();
                let permission = self.permission.clone();
                let inherited_ceiling = self.inherited_ceiling.clone();
                let tdh = tree_deadline_hit.clone();
                let sch = shared_ceiling_hit.clone();
                let budget_ref = self.tree_budget.clone();
                let reply_clock_c = reply_clock.clone();
                let now_f64_c = now_f64_fn.clone();
                let clock_c = clock_ref.clone();
                let parent_sig_c = parent_signal.clone();
                let stop_hooks_c = self.stop_hooks.clone();
                let fired_set =
                    Arc::new(self.stop_hooks_fired.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone());
                let _ = fired_set;
                let chat_id_c = self.config.chat_id.clone();
                let has_ws_hooks = self.has_workspace_hooks;
                let detachable_runs = Arc::clone(&self.detachable_runs);
                let live_steers = Arc::clone(&self.live_steers);
                let escalation_registry = self.escalation_registry.clone();
                let workspace_id_c = self.config.workspace_id.clone();
                let tree_pause_c = Arc::clone(&tree_pause);
                // TS `createWatchdogController(...)` per prepared depth-1 run (never Bots).
                let watchdog_ctrl =
                    if self.time_limit == SubagentTimeLimit::Bot {
                        None
                    } else {
                        slot.prep.authority.as_ref().filter(|a| a.depth == 1).and_then(|a| {
                            self.hooks.create_watchdog_controller(&slot.identity, &slot.task, a, &slot.model)
                        })
                    };
                // TS `acceptanceAttestationRequired` (top-level foreground runs; never Bots).
                let acceptance_attestation_required = !accept_bot
                    && slot.prep.authority.as_ref().is_some_and(|authority| {
                        let mut deps = self.hooks.acceptance_dependencies(&slot.identity, &slot.task, authority);
                        if deps.watchdog_boundary.is_none() {
                            deps.watchdog_boundary = watchdog_ctrl.as_ref().and_then(|c| c.boundary_runner.clone());
                        }
                        acceptance_attestation_required(
                            &deps,
                            SubagentExecutionModeV2::Foreground,
                            &slot.task,
                            authority,
                        )
                    });
                let detach_details = if is_nested {
                    None
                } else {
                    let mut details = self.hooks.detach_details(&slot.identity);
                    if let Some(ctrl) = watchdog_ctrl.as_ref() {
                        details.watchdog_controller = Some(Arc::clone(&ctrl.controller));
                    }
                    // The prepared run's isolated worktree travels with a detach.
                    if details.workspace_root.is_none() {
                        details.workspace_root.clone_from(&slot.prep.workspace_root);
                    }
                    if slot.prep.has_allocated_worktree {
                        details.has_allocated_worktree = true;
                    }
                    if details.worktree_summary.is_none() {
                        details.worktree_summary.clone_from(&slot.prep.worktree_summary);
                    }
                    if details.mark_detached.is_none() {
                        details.mark_detached.clone_from(&slot.prep.mark_detached);
                    }
                    if details.custom_agent.is_none() {
                        details.custom_agent = slot.custom_agent.as_ref().map(|(agent, _, _, _)| agent.clone());
                    }
                    Some(details)
                };

                // Acquire a semaphore permit inside the task so queued children can be stopped while waiting!
                let _ = stop_hooks_c;
                let tree_leases_c = Arc::clone(&self.tree_leases);
                join_set.spawn(async move {
                    // Depth-2 runs execute while their depth-1 parent waits, so don't deadlock on depth-1 slot.
                    let permit_res = if let Some(admission) = tree_admission {
                        // TS `scheduler.run(...)`: wait for the scheduler to dispatch this child;
                        // the guard holds its slot until the child settles.
                        tokio::select! {
                            biased;
                            _ = slot.signal.cancelled() => Err(()),
                            guard = admission.dispatched() => guard.map(|g| (None, Some(g))).ok_or(()),
                        }
                    } else if is_nested {
                        Ok((None, None))
                    } else {
                        let acq = slots_sem.clone().acquire_owned();
                        tokio::select! {
                            biased;
                            _ = slot.signal.cancelled() => Err(()),
                            p = acq => Ok((p.ok(), None)),
                        }
                    };

                    let _permit = match permit_res {
                        Ok((permit, guard)) => {
                            // A dispatched depth-1 tree run's lease is where its nested batch
                            // reserves descendants, until the run settles.
                            let registration = guard.as_ref().filter(|_| !is_nested).map(|guard| {
                                TreeLeaseRegistration::register(
                                    &tree_leases_c,
                                    slot.identity.run_id.clone(),
                                    guard.lease.clone(),
                                )
                            });
                            (permit, guard, registration)
                        }
                        Err(()) => {
                            // Interrupted while queued before starting!
                            let warn = if slot.guidance_stopped.load(Ordering::Acquire) {
                                GUIDANCE_STOP_WARNING.to_owned()
                            } else if tdh.load(Ordering::Acquire) {
                                if time_limit == SubagentTimeLimit::Bot {
                                    BOT_STOPPED_AT_LIMIT_WARNING.to_owned()
                                } else {
                                    "Tree deadline elapsed.".to_owned()
                                }
                            } else {
                                "Stopped before starting.".to_owned()
                            };
                            let status = if tdh.load(Ordering::Acquire) {
                                SubagentTaskStatus::TimedOut
                            } else {
                                SubagentTaskStatus::Interrupted
                            };
                            let res = make_sup_result(&slot.task, status, String::new(), Some(warn));
                            let disposition =
                                slot.prep.complete.as_ref().map_or(PreparedRunDisposition::Accepted, |c| c(&res));
                            let term_state = task_status_to_run_state(res.status);
                            if transcript.is_some() {
                                recordings.settle(&slot.identity.run_id, SubagentTranscriptFinishStatus::Cancelled);
                            }
                            if let Some(p_lock) = proj.as_ref() {
                                let p = p_lock.lock().await;
                                if disposition != PreparedRunDisposition::Stopped
                                    && let Err(err) = p.finish_result(FinishSubagentRunInput {
                                        run_id: slot.identity.run_id.clone(),
                                        state: term_state,
                                        report: None,
                                        error: None,
                                        warnings: res.warning.clone().into_iter().collect(),
                                        turns: None,
                                        tools: None,
                                        tokens: None,
                                        report_truncated: false,
                                    })
                                {
                                    return (idx, slot.identity.run_id, Err(err), slot.model);
                                }
                                if let Some(cb) = on_snaps.as_ref() {
                                    cb(p.snapshots()
                                        .into_iter()
                                        .map(|s| SubagentRunSnapshot::V1(Box::new(s)))
                                        .collect());
                                }
                            }
                            if term_state != SubagentRunState::Interrupted
                                && let Some(h) = hm.as_ref()
                            {
                                h.terminal(term_state);
                            }
                            return (idx, slot.identity.run_id, Ok(res), slot.model);
                        }
                    };

                    // Compute child dispatch deadline: Chat gets full 24h window per child; Bot gets
                    // remaining time in the 60-minute reply window.
                    let dispatch_now = now_f64_c.as_ref().map_or_else(|| clock_c.now_ms() as f64, |f| f());
                    let dispatch_deadline_ms = if time_limit == SubagentTimeLimit::Bot {
                        reply_clock_c.remaining_ms(dispatch_now, effective_deadline_ms).await
                    } else {
                        effective_deadline_ms
                    };

                    if let Some(h) = hm.as_ref() {
                        // TS `healthMetrics.started(concurrency.activeCount)`: the children holding a
                        // run slot now (this one included).
                        let active = tree_ledger_c.as_ref().map_or_else(
                            || SUPERVISOR_RUN_SLOTS.saturating_sub(slots_sem.available_permits()),
                            |ledger| ledger.snapshot().active as usize,
                        );
                        h.started(active.max(1));
                    }
                    if let Some(p_lock) = proj.as_ref() {
                        let p = p_lock.lock().await;
                        let _ = p.mark_running(&slot.identity.run_id);
                        if let Some(cb) = on_snaps.as_ref() {
                            cb(p.snapshots().into_iter().map(|s| SubagentRunSnapshot::V1(Box::new(s))).collect());
                        }
                    }

                    // The child runs on the slot's signal; batch aborts skip it once it detached.
                    let run_signal = slot.signal.clone();
                    let detach_token = CancellationToken::new();
                    let steer_slot = ChildSteerSlot::default();
                    live_steers
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(slot.identity.run_id.clone(), steer_slot.clone());
                    let detached_flag = Arc::clone(&telemetry.detached);

                    // TS `contactSupervisor` (escalationRegistry && timeLimit !== "bot" && authority).
                    let contact_supervisor = match (escalation_registry.clone(), slot.prep.authority.as_ref()) {
                        (Some(registry), Some(authority)) if time_limit != SubagentTimeLimit::Bot => {
                            Some(contact_supervisor_factory(ContactSupervisorFactoryInput {
                                registry,
                                run_id: slot.identity.run_id.clone(),
                                chat_id: chat_id_c.clone(),
                                workspace_id: workspace_id_c.clone(),
                                role: slot.task.role,
                                label: slot.task.label.clone(),
                                untrusted_outside_context: authority.capabilities.web
                                    || !authority.capabilities.mcp.is_empty(),
                                projector: proj.clone(),
                                on_live_snapshots: on_snaps.clone(),
                                tree_pause: Arc::clone(&tree_pause_c),
                            }))
                        }
                        _ => None,
                    };
                    let child_input = SupervisorChildInput {
                        identity: slot.identity.clone(),
                        request: slot.task.clone(),
                        context: slot.context.clone(),
                        max_turns,
                        deadline_ms: dispatch_deadline_ms,
                        provider_id: slot.model.provider_id.clone(),
                        model_id: slot.model.model_id.clone(),
                        thinking_level: slot.model.thinking_level.clone(),
                        authority: slot.prep.authority.clone(),
                        stop_flag: slot.stop_flag.clone(),
                        signal: run_signal.clone(),
                        cancel_reason: slot.cancel_reason.clone(),
                        compaction_engine,
                        workspace_root: workspace_root.clone(),
                        permission,
                        telemetry,
                        consume_network_operation: slot.prep.consume_network_operation.clone(),
                        execute_nested,
                        transcript: transcript.clone(),
                        on_cleanup_failure,
                        model_selection: Some(slot.model.selection_source),
                        steer_slot: steer_slot.clone(),
                        custom_agent: slot.custom_agent.as_ref().map(|(agent, _, _, _)| agent.clone()),
                        watchdog: watchdog_ctrl.as_ref().and_then(|c| c.child_hook.clone()),
                        // TS `inheritedCeiling: narrowed?.readToolCeiling ?? this.input.inheritedCeiling`.
                        read_tool_ceiling: Some(
                            slot.custom_agent.as_ref().map_or(inherited_ceiling, |(_, ceiling, _, _)| ceiling.clone()),
                        ),
                        // TS `customAgentAllowedWriteTools: narrowed.allowedWriteTools`.
                        allowed_write_tools: slot.custom_agent.as_ref().and_then(|(_, _, _, write)| write.clone()),
                        // TS `resolveAgentProfileContext({ agentName: customName ?? role,
                        // source: customSource ?? "builtin", customAgentMemoryEnabled })`.
                        agent_profile: Some(slot.custom_agent.as_ref().map_or_else(
                            || SupervisorAgentProfile {
                                agent_name: slot.task.role.as_str().to_owned(),
                                source: crate::refinements::SubagentAgentProfileSource::Builtin,
                                custom_agent_memory_enabled: false,
                            },
                            |(_, _, profile, _)| profile.clone(),
                        )),
                        acceptance_attestation_required,
                        contact_supervisor,
                        cached_fork: slot.cached_fork.clone(),
                    };

                    let (result_tx, result_rx) =
                        tokio::sync::watch::channel::<Option<Result<SubagentTaskResult, String>>>(None);
                    let settled_registry = escalation_registry.clone();
                    let settled_run_id = slot.identity.run_id.clone();
                    tokio::spawn(async move {
                        let r = hooks.run_child(child_input).await;
                        // TS `finally { escalationRegistry?.cancelRun(identity.runId) }`.
                        if let Some(registry) = settled_registry {
                            registry.cancel_run(&settled_run_id, "Subagent run stopped.");
                        }
                        let _sent = result_tx.send(Some(r));
                    });

                    // TS `detachableRuns.set(identity.runId, ...)` for prepared depth-1 runs.
                    let detached_run_id: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
                    if let (Some(details), Some(auth)) = (detach_details, slot.prep.authority.clone()) {
                        let rx = result_rx.clone();
                        let rs = run_signal.clone();
                        let reason = slot.cancel_reason.clone();
                        let recordings_d = recordings.clone();
                        let has_transcript = transcript.is_some();
                        let complete = slot.prep.complete.clone();
                        let run_id_w = slot.identity.run_id.clone();
                        let task_w = slot.task.clone();
                        let wait_for_result: DetachedWaitFn = Arc::new(move |bg: CancellationToken| {
                            let rx = rx.clone();
                            let rs = rs.clone();
                            let reason = reason.clone();
                            let recordings_d = recordings_d.clone();
                            let complete = complete.clone();
                            let run_id_w = run_id_w.clone();
                            let task_w = task_w.clone();
                            Box::pin(async move {
                                let forward = {
                                    let rs = rs.clone();
                                    let reason = reason.clone();
                                    tokio::spawn(async move {
                                        bg.cancelled().await;
                                        if !rs.is_cancelled() {
                                            let mut g =
                                                reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                            if g.is_none() {
                                                *g = Some("STOP_CHILD:Background subagent stopped.".to_owned());
                                            }
                                            drop(g);
                                            rs.cancel();
                                        }
                                    })
                                };
                                let settled = await_child_result(rx).await;
                                forward.abort();
                                // Never leak raw exception text into the background report.
                                let result = settled.unwrap_or_else(|_| {
                                    make_sup_result(
                                        &task_w,
                                        SubagentTaskStatus::Failed,
                                        String::new(),
                                        Some("Subagent failed unexpectedly.".to_owned()),
                                    )
                                });
                                if has_transcript {
                                    recordings_d.settle(&run_id_w, transcript_finish_status(result.status));
                                }
                                if let Some(c) = complete.as_ref() {
                                    let _disposition = c(&result);
                                }
                                result
                            })
                        });
                        let steer_d = steer_slot.clone();
                        let rs_cancel = run_signal.clone();
                        let reason_cancel = slot.cancel_reason.clone();
                        let dt = detach_token.clone();
                        let registry_d = Arc::clone(&detachable_runs);
                        let run_id_d = slot.identity.run_id.clone();
                        let detached_id_slot = Arc::clone(&detached_run_id);
                        let details_mark = details.mark_detached.clone();
                        let flag = Arc::clone(&detached_flag);
                        let record = SupervisorDetachableRun {
                            run_id: slot.identity.run_id.clone(),
                            group_id: slot.identity.group_id.clone(),
                            authority: auth,
                            task: slot.task.clone(),
                            provider_id: slot.model.provider_id.clone(),
                            model_id: slot.model.model_id.clone(),
                            thinking_level: slot.model.thinking_level.clone(),
                            workspace_root: details.workspace_root.clone().unwrap_or_else(|| workspace_root.clone()),
                            details,
                            wait_for_result,
                            steer: Arc::new(move |instruction: String| {
                                steer_d.steer(&instruction);
                            }),
                            cancel: Arc::new(move |why: Option<String>| {
                                if !rs_cancel.is_cancelled() {
                                    let mut g = reason_cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    if g.is_none() {
                                        *g = Some(format!(
                                            "STOP_CHILD:{}",
                                            why.unwrap_or_else(|| "Background subagent stopped.".to_owned())
                                        ));
                                    }
                                    drop(g);
                                    rs_cancel.cancel();
                                }
                            }),
                            mark_detached: Arc::new(move |detached_id: &str| {
                                flag.store(true, Ordering::Release);
                                *detached_id_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(detached_id.to_owned());
                                registry_d.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&run_id_d);
                                if let Some(mark) = details_mark.as_ref() {
                                    mark();
                                }
                                dt.cancel();
                            }),
                        };
                        detachable_runs
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(slot.identity.run_id.clone(), record);
                    }

                    enum ChildOutcome {
                        Settled(Box<Result<SubagentTaskResult, String>>),
                        Sealed,
                        Detached,
                    }
                    let outcome = tokio::select! {
                        biased;
                        () = detach_token.cancelled() => ChildOutcome::Detached,
                        r = await_child_result(result_rx.clone()) => ChildOutcome::Settled(Box::new(r)),
                        () = slot.signal.cancelled() => {
                            // Give child bounded cancellation grace to return partial work cleanly.
                            let grace = std::time::Duration::from_millis(grace_ms.max(1));
                            tokio::select! {
                                biased;
                                () = detach_token.cancelled() => ChildOutcome::Detached,
                                r = tokio::time::timeout(grace, await_child_result(result_rx.clone())) => match r {
                                    Ok(r) => ChildOutcome::Settled(Box::new(r)),
                                    Err(_) => ChildOutcome::Sealed,
                                },
                            }
                        }
                    };
                    live_steers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&slot.identity.run_id);
                    let detached_into = match outcome {
                        ChildOutcome::Detached => {
                            detached_run_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
                        }
                        _ => {
                            detachable_runs
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .remove(&slot.identity.run_id);
                            None
                        }
                    };
                    let raw_outcome: Result<Result<SubagentTaskResult, String>, ()> = match outcome {
                        ChildOutcome::Settled(r) => Ok(*r),
                        ChildOutcome::Sealed => Err(()),
                        ChildOutcome::Detached => Ok(Ok(make_sup_result(
                            &slot.task,
                            SubagentTaskStatus::Completed,
                            format!("Detached into background run {}.", detached_into.clone().unwrap_or_default()),
                            None,
                        ))),
                    };

                    let mut result = match raw_outcome {
                        Ok(Ok(mut r)) => {
                            if sch.load(Ordering::Acquire) {
                                let dim = budget_ref.exhausted_dimension().unwrap_or_else(|| "shared".to_owned());
                                r.status = SubagentTaskStatus::Interrupted;
                                r.warning = Some(format!("The shared {dim} allowance was exhausted."));
                            } else if slot.guidance_stopped.load(Ordering::Acquire)
                                && r.status == SubagentTaskStatus::Interrupted
                            {
                                let mut w = GUIDANCE_STOP_WARNING.to_owned();
                                if let Some(prev) = r.warning.as_deref()
                                    && prev.contains("incomplete, unverified partial findings")
                                {
                                    w.push_str(" These are incomplete, unverified partial findings.");
                                }
                                r.warning = Some(w);
                            } else if tdh.load(Ordering::Acquire) && r.status != SubagentTaskStatus::Completed {
                                r.status = SubagentTaskStatus::TimedOut;
                                if time_limit == SubagentTimeLimit::Bot {
                                    r.warning = Some(BOT_STOPPED_AT_LIMIT_WARNING.to_owned());
                                }
                            }
                            r
                        }
                        Ok(Err(_raw_err)) => {
                            // Never leak raw exception text (may contain private paths/secrets) into parent result!
                            let (status, warn) = if tdh.load(Ordering::Acquire) {
                                (
                                    SubagentTaskStatus::TimedOut,
                                    if time_limit == SubagentTimeLimit::Bot {
                                        BOT_STOPPED_AT_LIMIT_WARNING.to_owned()
                                    } else {
                                        "Tree deadline elapsed.".to_owned()
                                    },
                                )
                            } else if slot.guidance_stopped.load(Ordering::Acquire) {
                                (SubagentTaskStatus::Interrupted, GUIDANCE_STOP_WARNING.to_owned())
                            } else if slot.stop_flag.load(Ordering::Acquire)
                                || parent_sig_c.as_ref().is_some_and(CancellationToken::is_cancelled)
                                || slot.signal.is_cancelled()
                            {
                                (SubagentTaskStatus::Interrupted, "Subagent was interrupted.".to_owned())
                            } else {
                                (SubagentTaskStatus::Failed, "Subagent failed unexpectedly.".to_owned())
                            };
                            make_sup_result(&slot.task, status, String::new(), Some(warn))
                        }
                        Err(()) => {
                            // Child did not settle within cancellation grace.
                            let (status, warn) = if tdh.load(Ordering::Acquire) {
                                (
                                    SubagentTaskStatus::TimedOut,
                                    if time_limit == SubagentTimeLimit::Bot {
                                        BOT_STOPPED_AT_LIMIT_WARNING.to_owned()
                                    } else {
                                        "Tree deadline elapsed.".to_owned()
                                    },
                                )
                            } else if slot.guidance_stopped.load(Ordering::Acquire) {
                                (SubagentTaskStatus::Interrupted, GUIDANCE_STOP_WARNING.to_owned())
                            } else {
                                (
                                    SubagentTaskStatus::Interrupted,
                                    "Subagent did not settle before cancellation grace elapsed.".to_owned(),
                                )
                            };
                            make_sup_result(&slot.task, status, String::new(), Some(warn))
                        }
                    };

                    // TS `preparedRun.worktreeWarning` joins the child's warning once.
                    if let Some(w) = slot.prep.worktree_warning.as_ref()
                        && !result.warning.as_deref().is_some_and(|cur| cur.contains(w.as_str()))
                    {
                        result.warning = Some(match result.warning.take() {
                            Some(cur) => format!("{cur} {w}"),
                            None => w.clone(),
                        });
                    }
                    // Foreground acceptance gate (TS `shouldRunForegroundAcceptance`): never for Bots;
                    // runs before the transcript settles so a rejection is what the transcript records.
                    if !accept_bot
                        && detached_into.is_none()
                        && let Some(authority) = slot.prep.authority.as_ref()
                    {
                        result = run_foreground_acceptance_gate(
                            accept_hooks.as_ref(),
                            AcceptanceProgressSinks {
                                prepared: slot.prep.record_acceptance_progress.clone(),
                                projector: proj.clone(),
                            },
                            watchdog_ctrl.as_ref().and_then(|c| c.boundary_runner.clone()),
                            slot.prep.worktree_summary.clone(),
                            &slot.identity,
                            &slot.task,
                            authority,
                            result,
                            workspace_root_for_accept.clone(),
                            slot.signal.clone(),
                            Arc::clone(&clock_c),
                            accept_uuid.clone(),
                        )
                        .await;
                    }

                    // Settle transcript asynchronously (NEVER blocks returning child result!). A
                    // detached run's transcript and prepared run settle from its background wait.
                    if transcript.is_some() && detached_into.is_none() {
                        let tr_status = match result.status {
                            SubagentTaskStatus::Completed => SubagentTranscriptFinishStatus::Completed,
                            SubagentTaskStatus::Failed => SubagentTranscriptFinishStatus::Failed,
                            SubagentTaskStatus::TimedOut | SubagentTaskStatus::Interrupted => {
                                SubagentTranscriptFinishStatus::Cancelled
                            }
                        };
                        recordings.settle(&slot.identity.run_id, tr_status);
                    }

                    let disposition = if detached_into.is_some() {
                        PreparedRunDisposition::Accepted
                    } else {
                        slot.prep.complete.as_ref().map_or(PreparedRunDisposition::Accepted, |c| c(&result))
                    };
                    // TS persistence `complete` -> `finalizeWorktree(runId)` (a detached run's
                    // worktree is finalized by the background runtime).
                    if detached_into.is_none()
                        && let Some(settle) = slot.prep.settle_worktree.as_ref()
                    {
                        settle().await;
                    }
                    let terminal_state = task_status_to_run_state(result.status);

                    if let Some(p_lock) = proj.as_ref() {
                        let p = p_lock.lock().await;
                        if disposition != PreparedRunDisposition::Stopped
                            && let Err(proj_err) = p.finish_result(FinishSubagentRunInput {
                                run_id: slot.identity.run_id.clone(),
                                state: terminal_state,
                                report: if result.summary.is_empty() { None } else { Some(result.summary.clone()) },
                                error: if result.status == SubagentTaskStatus::Failed {
                                    result.warning.clone()
                                } else {
                                    None
                                },
                                warnings: result.warning.clone().into_iter().collect(),
                                turns: None,
                                tools: None,
                                tokens: None,
                                report_truncated: result.summary_truncated == Some(true),
                            })
                        {
                            // Projection failure MUST NOT publish a false terminal health outcome!
                            return (idx, slot.identity.run_id, Err(proj_err), slot.model);
                        }
                        if let Some(cb) = on_snaps.as_ref() {
                            cb(p.snapshots().into_iter().map(|s| SubagentRunSnapshot::V1(Box::new(s))).collect());
                        }
                    }

                    // Record ONLY canonical non-interrupted terminal outcomes in health metrics.
                    if terminal_state != SubagentRunState::Interrupted
                        && let Some(h) = hm.as_ref()
                    {
                        h.terminal(terminal_state);
                    }

                    let _ = (chat_id_c, has_ws_hooks, &mut result);
                    (idx, slot.identity.run_id, Ok(result), slot.model)
                });
            }

            let mut indexed: Vec<(usize, String, Result<SubagentTaskResult, String>, ResolvedSupervisorChildModel)> =
                Vec::with_capacity(task_count);
            while let Some(joined) = join_set.join_next().await {
                if let Ok(item) = joined {
                    indexed.push(item);
                }
            }
            // TS `runDescendants` settles once every descendant did and the waiting parent holds
            // its resume slot again.
            if let Some(resume) = nested_resume.take() {
                drop(resume.await);
            }
            if let Some(h) = parent_cancel_watcher {
                h.abort();
            }
            if let Some(h) = deadline_timer_handle {
                h.abort();
            }
            indexed.sort_by_key(|(idx, _, _, _)| *idx);

            let mut results: Vec<(SubagentTaskResult, ResolvedSupervisorChildModel)> =
                Vec::with_capacity(indexed.len());
            let mut first_proj_err: Option<String> = None;
            {
                let mut active = self.active_runs.lock().await;
                for (_, run_id, res, model) in indexed {
                    active.remove(&run_id);
                    match res {
                        Ok(r) => {
                            self.fire_stop_hook_once(&run_id, &r);
                            results.push((r, model));
                        }
                        Err(e) => {
                            if first_proj_err.is_none() {
                                first_proj_err = Some(e);
                            }
                        }
                    }
                }
            }

            if tree_deadline_hit.load(Ordering::Acquire) {
                self.tree_sealed_expired.store(true, Ordering::Release);
                if self.time_limit == SubagentTimeLimit::Bot {
                    self.config.policy.reply_clock.mark_limit_reached();
                }
            }

            if self.parent_cancelled.load(Ordering::Acquire)
                || parent_signal.as_ref().is_some_and(CancellationToken::is_cancelled)
            {
                return Err(cancel_reason.unwrap_or_else(|| "Parent generation cancelled.".to_owned()));
            }
            if let Some(fatal) = nested_fatal_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                return Err(fatal);
            }
            if let Some(proj_err) = first_proj_err {
                return Err(proj_err);
            }

            Ok(format_supervisor_results_with_models(&results))
        })
    }

    fn emit_projector_snapshots(&self, projector: &SubagentEventProjector) {
        if let Some(cb) = self.config.on_live_snapshots.as_ref() {
            let snaps: Vec<SubagentRunSnapshot> =
                projector.snapshots().into_iter().map(|s| SubagentRunSnapshot::V1(Box::new(s))).collect();
            cb(snaps);
        }
    }
}

/// Where the supervisor reports the gate's progress besides the host's own collaborators (TS
/// `onMilestone` -> `preparedRun.recordAcceptanceProgress({ milestone })` +
/// `projector.verifying(runId)`; `onAcceptanceStatus` / `onWatchdogStatus` ->
/// `recordAcceptanceProgress`).
struct AcceptanceProgressSinks {
    prepared: Option<RecordAcceptanceProgressFn>,
    projector: Option<Arc<Mutex<SubagentEventProjector>>>,
}

impl AcceptanceProgressSinks {
    fn install(self, deps: &mut SupervisorAcceptanceDependencies, run_id: &str) {
        use crate::foreground_persistence::SubagentAcceptanceProgressUpdate as Update;
        let Self { prepared, projector } = self;
        let host_milestone = deps.on_verifying.take();
        let milestone_prepared = prepared.clone();
        let milestone_run = run_id.to_owned();
        deps.on_verifying = Some(Arc::new(move || {
            if let Some(record) = milestone_prepared.as_ref() {
                record(Update { milestone: Some(crate::wire::SubagentMilestoneKind::Verifying), ..Update::default() });
            }
            if let Some(projector) = projector.as_ref() {
                let projector = Arc::clone(projector);
                let run_id = milestone_run.clone();
                if let Ok(p) = projector.try_lock() {
                    drop(p.verifying(&run_id, None));
                } else {
                    drop(tokio::spawn(async move {
                        drop(projector.lock().await.verifying(&run_id, None));
                    }));
                }
            }
            if let Some(host) = host_milestone.as_ref() {
                host();
            }
        }));
        let host_status = deps.on_acceptance_status.take();
        let status_prepared = prepared.clone();
        deps.on_acceptance_status = Some(Arc::new(move |status| {
            if let Some(record) = status_prepared.as_ref() {
                record(Update { acceptance_status: Some(status), ..Update::default() });
            }
            if let Some(host) = host_status.as_ref() {
                host(status);
            }
        }));
        let host_watchdog = deps.on_watchdog_status.take();
        deps.on_watchdog_status = Some(Arc::new(move |status| {
            if let Some(record) = prepared.as_ref() {
                record(Update { watchdog_status: Some(status), ..Update::default() });
            }
            if let Some(host) = host_watchdog.as_ref() {
                host(status);
            }
        }));
    }
}

/// `evaluateSubagentAcceptanceGate` call of `SubagentSupervisor.execute` for one settled child.
#[allow(clippy::too_many_arguments)]
async fn run_foreground_acceptance_gate(
    hooks: &dyn SupervisorHooks,
    sinks: AcceptanceProgressSinks,
    watchdog_boundary: Option<Arc<dyn crate::acceptance::SubagentAcceptanceWatchdogRunner>>,
    worktree_summary: Option<crate::wire::SubagentWorktreeSummary>,
    identity: &SubagentRunIdentity,
    task: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    result: SubagentTaskResult,
    workspace_root: String,
    signal: CancellationToken,
    clock: Arc<dyn Clock>,
    uuid_fn: Option<Arc<dyn Fn() -> String + Send + Sync>>,
) -> SubagentTaskResult {
    let mut deps = hooks.acceptance_dependencies(identity, task, authority);
    // `runWatchdogBoundary: watchdogController?.boundaryRunner`: the same controller the child's
    // mid-run checks used.
    if deps.watchdog_boundary.is_none() {
        deps.watchdog_boundary = watchdog_boundary;
    }
    if deps.worktree_summary.is_none() {
        deps.worktree_summary = worktree_summary;
    }
    sinks.install(&mut deps, &identity.run_id);
    run_acceptance_gate_with(
        deps,
        SubagentExecutionModeV2::Foreground,
        identity,
        task,
        authority,
        result,
        workspace_root,
        signal,
        clock,
        uuid_fn,
    )
    .await
}

/// The supervisor's foreground acceptance gate with explicit collaborators: workflow stages and
/// script children (`runPipeline` / `runWorkflow`) settle through the same gate as batches.
pub async fn evaluate_supervisor_foreground_acceptance(
    deps: SupervisorAcceptanceDependencies,
    identity: &SubagentRunIdentity,
    task: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    result: SubagentTaskResult,
    workspace_root: String,
    signal: CancellationToken,
) -> SubagentTaskResult {
    run_acceptance_gate_with(
        deps,
        SubagentExecutionModeV2::Foreground,
        identity,
        task,
        authority,
        result,
        workspace_root,
        signal,
        Arc::new(SystemClock::new()),
        None,
    )
    .await
}

/// TS background runtime `evaluateSubagentAcceptanceGate` (`background-subagent-runtime-core.ts`):
/// the same gate as the foreground supervisor, with the policy resolved for a background run
/// (background writers default to `checked` + an independent reviewer). Runs before the run's
/// worktree is finalized.
pub async fn evaluate_supervisor_background_acceptance(
    deps: SupervisorAcceptanceDependencies,
    identity: &SubagentRunIdentity,
    task: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    result: SubagentTaskResult,
    workspace_root: String,
    signal: CancellationToken,
) -> SubagentTaskResult {
    run_acceptance_gate_with(
        deps,
        SubagentExecutionModeV2::Background,
        identity,
        task,
        authority,
        result,
        workspace_root,
        signal,
        Arc::new(SystemClock::new()),
        None,
    )
    .await
}

/// TS `shouldRun(Foreground)Acceptance && (acceptancePolicy.mode === "attested" ||
/// acceptancePolicy.mode === "checked")` (supervisor and background runtime) for one prepared run.
pub fn acceptance_attestation_required(
    deps: &SupervisorAcceptanceDependencies,
    execution: SubagentExecutionModeV2,
    task: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
) -> bool {
    use crate::acceptance::{
        ParseSubagentAcceptanceOptions, ResolveAcceptancePolicyInput, SubagentAcceptanceMode,
        parse_subagent_acceptance_input, resolve_subagent_acceptance_policy,
    };
    let Ok(spec) = parse_subagent_acceptance_input(
        task.acceptance.as_ref(),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    ) else {
        return false;
    };
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: task.role,
        execution,
        workspace_write: authority.capabilities.workspace_write,
        shell: authority.capabilities.shell,
        spec: spec.as_ref(),
        enabled: !deps.gates_disabled,
    });
    let should_run = ((policy.mode != SubagentAcceptanceMode::None || policy.review_required)
        && (policy.explicit || deps.host_verifier.is_some() || deps.run_reviewer.is_some()))
        || deps.watchdog_boundary.is_some();
    should_run && matches!(policy.mode, SubagentAcceptanceMode::Attested | SubagentAcceptanceMode::Checked)
}

#[allow(clippy::too_many_arguments)]
async fn run_acceptance_gate_with(
    deps: SupervisorAcceptanceDependencies,
    execution: SubagentExecutionModeV2,
    identity: &SubagentRunIdentity,
    task: &SubagentTaskRequest,
    authority: &SubagentAuthorityV2,
    result: SubagentTaskResult,
    workspace_root: String,
    signal: CancellationToken,
    clock: Arc<dyn Clock>,
    uuid_fn: Option<Arc<dyn Fn() -> String + Send + Sync>>,
) -> SubagentTaskResult {
    use crate::acceptance::{
        EvaluateSubagentAcceptanceInput, ParseSubagentAcceptanceOptions, ResolveAcceptancePolicyInput,
        SubagentAcceptanceMode, evaluate_subagent_acceptance_gate_v2, parse_subagent_acceptance_input,
        resolve_subagent_acceptance_policy,
    };
    let enabled = !deps.gates_disabled;
    // The request was validated at parse time; a spec that no longer parses fails closed.
    let spec = match parse_subagent_acceptance_input(
        task.acceptance.as_ref(),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    ) {
        Ok(spec) => spec,
        Err(_) => {
            let mut failed = result;
            failed.status = SubagentTaskStatus::Failed;
            failed.warning = Some("Subagent acceptance policy is invalid.".to_owned());
            return failed;
        }
    };
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: task.role,
        execution,
        workspace_write: authority.capabilities.workspace_write,
        shell: authority.capabilities.shell,
        spec: spec.as_ref(),
        enabled,
    });
    let should_run = ((policy.mode != SubagentAcceptanceMode::None || policy.review_required)
        && (policy.explicit || deps.host_verifier.is_some() || deps.run_reviewer.is_some()))
        || deps.watchdog_boundary.is_some();
    if !should_run {
        return result;
    }
    let now_clock = Arc::clone(&clock);
    let uuid: Arc<dyn Fn() -> String + Send + Sync> =
        uuid_fn.unwrap_or_else(|| Arc::new(|| uuid::Uuid::new_v4().to_string()));
    let outcome = evaluate_subagent_acceptance_gate_v2(EvaluateSubagentAcceptanceInput {
        policy,
        authority: authority.clone(),
        child_id: identity.child_id.clone(),
        child_label: task.label.clone(),
        original_task: task.task.clone(),
        lsp_blocker_count: result.lsp_blocker_count,
        lsp_blockers: result.lsp_blockers.clone(),
        child_result: result,
        workspace_root,
        thinking_level: authority.thinking_level.clone(),
        worktree_summary: deps.worktree_summary.clone(),
        signal,
        host_verifier: deps.host_verifier.clone(),
        run_reviewer: deps.run_reviewer.clone(),
        run_watchdog_boundary: deps.watchdog_boundary.clone(),
        on_milestone: deps.on_verifying.clone(),
        on_acceptance_status: deps.on_acceptance_status.clone(),
        on_watchdog_status: deps.on_watchdog_status.clone(),
        record_acceptance: deps.record_acceptance.clone(),
        enabled,
        shell_enabled: deps.shell_enabled,
        lsp_prepass_enabled: !deps.lsp_prepass_disabled,
        now: Arc::new(move || now_clock.now_ms()),
        random_uuid: uuid,
    })
    .await;
    outcome.result
}

fn task_status_to_run_state(status: SubagentTaskStatus) -> SubagentRunState {
    match status {
        SubagentTaskStatus::Completed => SubagentRunState::Completed,
        SubagentTaskStatus::Failed => SubagentRunState::Failed,
        SubagentTaskStatus::TimedOut => SubagentRunState::TimedOut,
        SubagentTaskStatus::Interrupted => SubagentRunState::Interrupted,
    }
}

fn make_sup_result(
    task: &SubagentTaskRequest,
    status: SubagentTaskStatus,
    summary: String,
    warning: Option<String>,
) -> SubagentTaskResult {
    SubagentTaskResult {
        role: task.role,
        label: task.label.clone(),
        status,
        summary,
        summary_truncated: None,
        warning,
        structured_output: None,
        structured_output_status: None,
        structured_output_source: None,
        output_schema_digest: None,
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    }
}

fn quote_untrusted_lines(text: &str) -> String {
    text.split('\n').map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

fn bound_summary_preserving_tail(summary: &str, max_chars: usize) -> String {
    let count = summary.chars().count();
    if count <= max_chars {
        return summary.to_owned();
    }
    let marker = "\n… [truncated] …\n";
    let m_len = marker.chars().count();
    if max_chars <= m_len + 16 {
        return summary.chars().skip(count.saturating_sub(max_chars)).collect();
    }
    let budget = max_chars - m_len;
    let head_len = budget / 3;
    let tail_len = budget - head_len;
    let head: String = summary.chars().take(head_len).collect();
    let tail: String = summary.chars().skip(count.saturating_sub(tail_len)).collect();
    format!("{head}{marker}{tail}")
}

fn en_us_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// TS `formatResults` / `formatStructuredSectionWithinBudget`: a completed, non-rejected result's
/// valid structured output as a fenced verified JSON block (pretty, then compact), or a quoted
/// omission note when even compact JSON exceeds the section budget, never JSON clipped mid-object.
fn verified_structured_block(r: &SubagentTaskResult, budget: usize) -> Option<String> {
    use aiden_shared::follow_through::fence_as_data;
    let value = r.structured_output.as_ref()?;
    if r.status != SubagentTaskStatus::Completed
        || r.acceptance_status == Some(crate::wire::SubagentAcceptanceStatus::Rejected)
        || r.structured_output_status.as_deref() != Some("valid")
    {
        return None;
    }
    let label = "Verified structured output (JSON)";
    let pretty = fence_as_data(label, &serde_json::to_string_pretty(value).unwrap_or_default());
    if pretty.chars().count() <= budget {
        return Some(pretty);
    }
    let compact_json = value.to_string();
    let compact = fence_as_data(label, &compact_json);
    if compact.chars().count() <= budget {
        return Some(compact);
    }
    Some(quote_untrusted_lines(&format!(
        "Verified structured JSON output ({} bytes) exceeded this section's {}-character inline budget and was omitted rather than truncated mid-JSON.",
        en_us_count(compact_json.len()),
        en_us_count(budget),
    )))
}

/// TS `formatResults` header lines after `Status:` (`Acceptance: <status>`, `Structured Output
/// [(host_gate)]: <status>`).
fn acceptance_and_structured_lines(r: &SubagentTaskResult) -> String {
    let mut out = String::new();
    if let Some(status) = r.acceptance_status
        && let Ok(serde_json::Value::String(s)) = serde_json::to_value(status)
    {
        out.push_str(&format!("\nAcceptance: {s}"));
    }
    if let Some(ref status) = r.structured_output_status {
        if r.structured_output_source.as_deref() == Some("host_gate") {
            out.push_str(&format!("\nStructured Output (host_gate): {status}"));
        } else {
            out.push_str(&format!("\nStructured Output: {status}"));
        }
    }
    out
}

pub fn format_supervisor_results_with_models(results: &[(SubagentTaskResult, ResolvedSupervisorChildModel)]) -> String {
    let header = format!("SECURITY BOUNDARY: {SUBAGENT_PARENT_SECURITY_GUIDANCE}");
    if results.is_empty() {
        return header;
    }
    let n = results.len();
    let overhead = header.chars().count() + 4 + n * 240;
    let per_child_summary_budget = MAX_SUBAGENT_TOOL_RESULT_CHARS.saturating_sub(overhead) / n.max(1);

    let mut blocks = Vec::with_capacity(n);
    for (idx, (r, m)) in results.iter().enumerate() {
        let role = match r.role {
            SubagentRole::Scout => "scout",
            SubagentRole::Planner => "planner",
            SubagentRole::Reviewer => "reviewer",
            SubagentRole::Implementer => "implementer",
        };
        let status = match r.status {
            SubagentTaskStatus::Completed => "completed",
            SubagentTaskStatus::Failed => "failed",
            SubagentTaskStatus::TimedOut => "timed_out",
            SubagentTaskStatus::Interrupted => "interrupted",
        };
        let mut block = format!(
            "## {}. {}\nRole: {role}\nModel: {}/{} (effort {})\nStatus: {status}",
            idx + 1,
            r.label,
            m.provider_id,
            m.model_id,
            m.thinking_level,
        );
        block.push_str(&acceptance_and_structured_lines(r));
        if let Some(warn) = r.warning.as_ref() {
            block.push_str(&format!("\nWarning: {warn}"));
        }
        let structured = verified_structured_block(r, per_child_summary_budget);
        if !r.summary.is_empty() {
            // Preserve tail evidence fairly across siblings while staying inside the total tool cap;
            // a verified JSON block keeps its room (TS trims prose before JSON).
            let line_count = r.summary.split('\n').count();
            let raw_budget = per_child_summary_budget
                .saturating_sub(line_count * 2 + 32 + structured.as_ref().map_or(0, |b| b.chars().count()))
                .max(256);
            let bounded = bound_summary_preserving_tail(&r.summary, raw_budget);
            block.push('\n');
            block.push_str(&quote_untrusted_lines(&bounded));
        }
        if let Some(structured) = structured {
            block.push_str("\n\n");
            block.push_str(&structured);
        }
        blocks.push(block);
    }
    let mut full = format!("{header}\n\n{}", blocks.join("\n\n"));
    if full.chars().count() > MAX_SUBAGENT_TOOL_RESULT_CHARS {
        // Re-render with tighter per-child summary budget so every heading & tail survives intact.
        let tighter = (MAX_SUBAGENT_TOOL_RESULT_CHARS.saturating_sub(header.chars().count() + n * 300)) / n.max(1);
        let mut tight_blocks = Vec::with_capacity(n);
        for (idx, (r, m)) in results.iter().enumerate() {
            let role = match r.role {
                SubagentRole::Scout => "scout",
                SubagentRole::Planner => "planner",
                SubagentRole::Reviewer => "reviewer",
                SubagentRole::Implementer => "implementer",
            };
            let status = match r.status {
                SubagentTaskStatus::Completed => "completed",
                SubagentTaskStatus::Failed => "failed",
                SubagentTaskStatus::TimedOut => "timed_out",
                SubagentTaskStatus::Interrupted => "interrupted",
            };
            let mut block = format!(
                "## {}. {}\nRole: {role}\nModel: {}/{} (effort {})\nStatus: {status}",
                idx + 1,
                r.label,
                m.provider_id,
                m.model_id,
                m.thinking_level,
            );
            block.push_str(&acceptance_and_structured_lines(r));
            if let Some(warn) = r.warning.as_ref() {
                block.push_str(&format!("\nWarning: {warn}"));
            }
            let structured = verified_structured_block(r, tighter);
            if !r.summary.is_empty() {
                let reserved = structured.as_ref().map_or(0, |b| b.chars().count());
                let bounded = bound_summary_preserving_tail(&r.summary, tighter.saturating_sub(reserved).max(64));
                block.push('\n');
                block.push_str(&quote_untrusted_lines(&bounded));
            }
            if let Some(structured) = structured {
                block.push_str("\n\n");
                block.push_str(&structured);
            }
            tight_blocks.push(block);
        }
        full = format!("{header}\n\n{}", tight_blocks.join("\n\n"));
    }
    full
}

pub fn format_supervisor_results(
    results: &[SubagentTaskResult],
    provider_id: &str,
    model_id: &str,
    thinking_level: &str,
) -> String {
    let paired: Vec<(SubagentTaskResult, ResolvedSupervisorChildModel)> = results
        .iter()
        .cloned()
        .map(|r| {
            (
                r,
                ResolvedSupervisorChildModel {
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.to_owned(),
                    thinking_level: thinking_level.to_owned(),
                    selection_source: SubagentModelSelectionSource::Inherited,
                    context_window: None,
                },
            )
        })
        .collect();
    format_supervisor_results_with_models(&paired)
}
