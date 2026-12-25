//! `SubagentSupervisor.resumeWorkflow` / `runPipeline` / `validateWorkflow` / `runWorkflow`
//! (main/services/subagents/subagent-supervisor-core.ts).
//!
//! The generation's batch supervisor lives in `aiden-subagents` (`SubagentSupervisor`), below the
//! workflow layer in the crate graph, so the workflow half of the TS class lives here and shares
//! the generation's launch budget through [`WorkflowLaunchCounter`]. Child preparation and child
//! execution are host hooks exactly like TS `prepareRun` / `runChild`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::contracts::{
    SubagentRequestedCapabilities, SubagentRequestedMcpScope, SubagentTaskRequest, SubagentTaskResult,
    SubagentTaskStatus,
};
use aiden_subagents::feature_flag::{
    subagent_acceptance_gates_enabled, subagent_child_shell_enabled, subagent_child_web_enabled,
    subagent_child_write_enabled, subagent_custom_agents_enabled, subagent_pipelines_enabled,
    subagent_structured_output_enabled, subagent_workflow_resume_enabled, subagent_workflow_scripts_enabled,
    subagent_worktree_enabled,
};
use aiden_subagents::nesting_core::{
    SubagentDeploymentLane, SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2, SubagentTreeSchedulerV2,
    SubagentTreeUsageDeltaV2,
};
use aiden_subagents::supervisor::{
    ConsumeNetworkOpFn, PreparedRunDisposition, SubagentRunIdentity, SupervisorAcceptanceDependencies,
    evaluate_supervisor_foreground_acceptance,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentRole, SubagentWorkflowIsolation, SubagentWorkflowLaneStatus, SubagentWorkflowMetaV1,
    SubagentWorktreeSummary,
};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::workflow::lanes_core::{
    MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE, MAX_TOTAL_WORKFLOW_STAGES, ParseSubagentPipelineOptions,
    SubagentPipelineRequest, WorkflowRequestedCapabilities, WorkflowStageResult, effective_workflow_stage_capabilities,
    parse_subagent_pipeline_request, sanitize_workflow_handoff_text,
};
use crate::workflow::lanes_executor::{
    OnLaneWorktreeFinalizedFn, OnStageReusedFn, OnStageSettledFn, OnStageSkippedFn, PrepareStageContext,
    PreparedWorkflowStageExecution, WorkflowLaneWorktreeManager, WorkflowLanesExecutorInput, WorkflowStageExecOutput,
    WorkflowStageExecutionStatus, WorkflowStageUsage, execute_workflow_lanes, format_workflow_pipeline_tool_result,
};
use crate::workflow::resources::{WorkflowResourceTrustStore, resolve_workflow_resource};
use crate::workflow::resume_service::{
    InspectWorktreeFn, PrepareWorkflowResumeInput, PreparedWorkflowResumeV2, WorkflowExpectedStepFingerprint,
    WorkflowProcessRegistry, WorkflowResumeLiveAuthorityVerdict, WorkflowResumeMode, WorkflowResumeStorePort,
    prepare_workflow_resume_v2, read_git_head_sha,
};
use crate::workflow::reuse_core::{
    ERR_AUTHORITY_DENIED_ON_RESUME, WORKFLOW_RECORD_VERSION_V2, WorkflowDescriptorKind, WorkflowLaunchDescriptorV2,
    WorkflowResumeError, WorkflowRunRecordV2, WorkflowRunStateV2, WorkflowStepAcceptanceOutcomeV2,
    WorkflowStepCapabilitiesV2, WorkflowStepJournalEntryV2, WorkflowStepOutcomeV2, compute_workflow_definition_digest,
    compute_workflow_step_fingerprint, sanitize_workflow_descriptor_payload_json,
    sanitize_workflow_replay_structured_json, sanitize_workflow_replay_summary,
    workflow_has_uncompleted_mutating_steps,
};
use crate::workflow::script_ast::MAX_WORKFLOW_SCRIPT_CHILD_CALLS;
use crate::workflow::script_orchestrator::{
    BrokerChildCallFn, BrokerHostCommandFn, ExecuteWorkflowScriptInput, LaunchWorkflowScriptProcessFn,
    ParseWorkflowScriptRequestOptions, ValidatedWorkflowChildCall, WorkflowHostCommandResult, WorkflowScriptRequest,
    WorkflowScriptRequestKind, execute_workflow_script, format_workflow_script_tool_result,
    parse_workflow_script_request, validate_workflow_script_request,
};

/// TS `MAX_SUBAGENT_LAUNCHES_PER_GENERATION`.
pub const MAX_SUBAGENT_LAUNCHES_PER_GENERATION: usize = 8;
/// TS `MAX_SUBAGENT_CHILD_TURNS` (subagent-child-policy.ts).
pub const MAX_SUBAGENT_CHILD_TURNS: u32 = 24;
/// TS `CHAT_SUBAGENT_TIME_LIMIT_MS`.
pub const CHAT_SUBAGENT_TIME_LIMIT_MS: u64 = 24 * 60 * 60_000;
/// TS `BOT_SUBAGENT_TIME_LIMIT_MS`.
pub const BOT_SUBAGENT_TIME_LIMIT_MS: u64 = 60 * 60_000;
const MAX_SUBAGENT_V2_TREE_TURNS: u32 = 512;
const MAX_SUBAGENT_V2_TREE_NETWORK_OPERATIONS: u32 = 512;
const MAX_SUBAGENT_V2_TREE_TOOL_CALLS: u32 = 512;
const MAX_SUBAGENT_V2_TREE_OUTPUT_CHARS: u64 = 1_000_000;

/// The generation's shared launch counter (TS `this.launches`, shared by batches and workflows).
pub trait WorkflowLaunchCounter: Send + Sync {
    fn launches_used(&self) -> usize;
    fn record_launches(&self, count: usize);
}

/// A launch counter owned by one workflow supervisor (tests and supervisors with no batch half).
#[derive(Debug, Default)]
pub struct LocalWorkflowLaunchCounter(AtomicUsize);

impl WorkflowLaunchCounter for LocalWorkflowLaunchCounter {
    fn launches_used(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
    fn record_launches(&self, count: usize) {
        self.0.fetch_add(count, Ordering::AcqRel);
    }
}

/// The lane worktree a stage or workflow child runs in (TS `externalLaneWorkspace`).
#[derive(Debug, Clone)]
pub struct WorkflowExternalLaneWorkspace {
    pub workspace_root: PathBuf,
    pub summary: Option<SubagentWorktreeSummary>,
}

/// TS `prepareRun` request for one workflow stage / script child.
#[derive(Clone)]
pub struct WorkflowPrepareRunInput {
    pub identity: SubagentRunIdentity,
    pub task: SubagentTaskRequest,
    pub requested_capabilities: WorkflowRequestedCapabilities,
    pub context_mode: SubagentContextModeV2,
    pub context_revision: String,
    pub deadline_ms: u64,
    pub signal: CancellationToken,
    pub stop: Arc<dyn Fn(Option<String>) + Send + Sync>,
    pub implicit_implementer_write: bool,
    pub implicit_implementer_shell: bool,
    pub workflow_meta: SubagentWorkflowMetaV1,
    pub external_lane_workspace: Option<WorkflowExternalLaneWorkspace>,
    /// TS `customAgentName` / `customAgentDigest` of a resolved custom agent stage.
    pub custom_agent: Option<WorkflowCustomAgentBinding>,
}

/// A stage's resolved custom agent (TS `resolveCustomAgent` + `applyCustomAgentNarrowing`): the
/// identity the run records and the prompt block plus write-tool ceiling the child receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowCustomAgentBinding {
    pub name: String,
    pub digest: String,
    pub prompt_body: String,
    /// TS `narrowed.readToolCeiling`: the read tools the agent declares.
    pub read_tool_ceiling: Vec<String>,
    pub allowed_write_tools: Option<Vec<String>>,
}

/// TS `preparedRun.updateWorkflowProgress` payload.
#[derive(Debug, Clone)]
pub struct WorkflowProgressUpdate {
    pub workflow_meta: SubagentWorkflowMetaV1,
    pub milestone: &'static str,
    pub worktree_summary: Option<SubagentWorktreeSummary>,
}

pub type WorkflowPreparedCompleteFn =
    Arc<dyn Fn(SubagentTaskResult) -> BoxFuture<'static, PreparedRunDisposition> + Send + Sync>;
pub type WorkflowPreparedAbortFn = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;
pub type WorkflowProgressFn = Arc<dyn Fn(WorkflowProgressUpdate) + Send + Sync>;

/// TS `PreparedSubagentRun` as the workflow paths use it.
#[derive(Clone, Default)]
pub struct WorkflowPreparedRun {
    pub authority: Option<SubagentAuthorityV2>,
    pub workspace_root: Option<PathBuf>,
    pub complete: Option<WorkflowPreparedCompleteFn>,
    pub abort_preparation: Option<WorkflowPreparedAbortFn>,
    pub update_workflow_progress: Option<WorkflowProgressFn>,
    pub consume_network_operation: Option<ConsumeNetworkOpFn>,
    /// `acceptanceHostShell`, `runAcceptanceReviewer`, watchdog boundary and acceptance recorders.
    pub acceptance: SupervisorAcceptanceDependencies,
}

impl WorkflowPreparedRun {
    async fn abort(&self, reason: &str) {
        if let Some(abort) = self.abort_preparation.as_ref() {
            abort(reason.to_owned()).await;
        }
    }

    async fn complete(&self, result: &SubagentTaskResult) -> PreparedRunDisposition {
        match self.complete.as_ref() {
            Some(complete) => complete(result.clone()).await,
            None => PreparedRunDisposition::Accepted,
        }
    }
}

/// Per-stage usage the child reports through its telemetry (TS `stageUsage`).
#[derive(Debug, Default)]
pub struct WorkflowChildUsage {
    pub tokens: AtomicU64,
    pub tool_calls: AtomicU32,
    pub output_chars: AtomicU64,
    pub turns: AtomicU32,
    pub network_operations: AtomicU32,
}

impl WorkflowChildUsage {
    fn snapshot(&self) -> WorkflowStageUsage {
        WorkflowStageUsage {
            tokens: self.tokens.load(Ordering::Acquire),
            tool_calls: self.tool_calls.load(Ordering::Acquire),
            output_chars: self.output_chars.load(Ordering::Acquire),
            turns: self.turns.load(Ordering::Acquire),
            network_operations: self.network_operations.load(Ordering::Acquire),
        }
    }
}

/// TS `runChild` input for one foreground workflow child.
#[derive(Clone)]
pub struct WorkflowChildRunInput {
    pub identity: SubagentRunIdentity,
    pub request: SubagentTaskRequest,
    pub v2_authority: SubagentAuthorityV2,
    pub workspace_root: PathBuf,
    pub permission: String,
    pub deadline_ms: u64,
    pub max_turns: u32,
    pub signal: CancellationToken,
    pub acceptance_attestation_required: bool,
    pub consume_network_operation: Option<ConsumeNetworkOpFn>,
    pub usage: Arc<WorkflowChildUsage>,
    pub context_mode: SubagentContextModeV2,
    pub context_revision: String,
    pub workflow_meta: SubagentWorkflowMetaV1,
    /// TS `customAgent: { name, promptBody }` + `customAgentAllowedWriteTools`.
    pub custom_agent: Option<WorkflowCustomAgentBinding>,
}

/// TS `persistReusedWorkflowStage` / `persistSkippedWorkflowStage` payload.
#[derive(Debug, Clone)]
pub struct WorkflowStagePersistRecord {
    pub run_id: String,
    pub group_id: String,
    pub child_id: String,
    pub role: String,
    pub label: String,
    pub task_preview: String,
    pub activity: String,
    pub workflow_meta: SubagentWorkflowMetaV1,
}

/// `runs.host(...)` input (TS `runWorkflowHostCommand`).
#[derive(Debug, Clone)]
pub struct WorkflowHostCommandInput {
    pub workflow_id: String,
    pub resource_name: String,
    pub key: String,
    pub command: String,
    pub timeout_ms: u64,
    pub signal: CancellationToken,
    pub external_lane_workspace: Option<WorkflowExternalLaneWorkspace>,
}

/// The TS `SubagentSupervisorInput` callbacks the workflow paths use.
#[async_trait]
pub trait WorkflowSupervisorHooks: Send + Sync {
    /// TS `prepareRun` (mints the per-run V2 authority and private manifest).
    async fn prepare_run(&self, input: WorkflowPrepareRunInput) -> Result<WorkflowPreparedRun, String>;
    /// TS `runChild`.
    async fn run_child(&self, input: WorkflowChildRunInput) -> Result<SubagentTaskResult, String>;
    /// TS `readBaseGitHeadSha`.
    async fn read_base_git_head_sha(&self) -> Option<String> {
        None
    }
    /// TS `loadPersistedChatForFork` (pipelines with `context: "fork"`).
    async fn load_persisted_chat_for_fork(&self) -> Result<Option<Vec<serde_json::Value>>, String> {
        Ok(None)
    }
    /// TS `persistReusedWorkflowStage`.
    async fn persist_reused_workflow_stage(&self, _stage: WorkflowStagePersistRecord) {}
    /// TS `persistSkippedWorkflowStage`.
    async fn persist_skipped_workflow_stage(&self, _stage: WorkflowStagePersistRecord) {}
    /// TS `onWorkflowResumeClaimed`.
    fn on_workflow_resume_claimed(&self, _workflow_id: &str) {}
    /// TS `input.resolveCustomAgent(agentName, workspaceRoot)`; `None` when the host offers none
    /// (custom agents are then unavailable for workflow children).
    async fn resolve_custom_agent(
        &self,
        _agent_name: &str,
        _workspace_root: &std::path::Path,
    ) -> Option<Result<aiden_subagents::custom_agents::ParsedCustomSubagentDefinition, String>> {
        None
    }
    /// TS `finalizeLaneWorktreeSummary`.
    async fn finalize_lane_worktree_summary(&self, _owner_run_id: &str, _summary: SubagentWorktreeSummary) {}
    /// Whether TS `runWorkflowHostCommand` is wired.
    fn has_workflow_host_command(&self) -> bool {
        false
    }
    /// TS `runWorkflowHostCommand`.
    async fn run_workflow_host_command(
        &self,
        _input: WorkflowHostCommandInput,
    ) -> Result<WorkflowHostCommandResult, String> {
        Err("Workflow host commands are unavailable in this context.".to_owned())
    }
    /// TS `pendingUserGuidance`.
    fn pending_user_guidance(&self) -> bool {
        false
    }
}

/// TS `SubagentSupervisorInput` fields used by the workflow methods.
pub struct WorkflowSupervisorInput {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub workspace_root: PathBuf,
    /// `"none" | "ask" | "full"`.
    pub permission: String,
    pub env: HashMap<String, String>,
    /// `policy.timeLimit === "bot"`.
    pub bot: bool,
    /// `policy.launchBudget`.
    pub launch_budget: Option<usize>,
    /// `policy.childDeadlineMs` / `policy.treeDeadlineMs`.
    pub child_deadline_ms: Option<u64>,
    pub tree_deadline_ms: Option<u64>,
    /// `runtime.model.contextWindow`.
    pub context_window: Option<u64>,
    pub allow_pipelines: Option<bool>,
    pub allow_workflow_scripts: Option<bool>,
    pub allow_workflow_resume: Option<bool>,
    pub allow_structured_output: Option<bool>,
    pub allow_acceptance_gates: Option<bool>,
    pub allow_custom_agents: Option<bool>,
    pub allow_fork_mode: Option<bool>,
    pub workflow_store: Option<Arc<dyn WorkflowResumeStorePort>>,
    pub workflow_process_registry: Option<Arc<WorkflowProcessRegistry>>,
    pub workflow_trust_store: Option<Arc<WorkflowResourceTrustStore>>,
    pub launch_workflow_script_process: Option<LaunchWorkflowScriptProcessFn>,
    pub worktree_manager: Option<Arc<dyn WorkflowLaneWorktreeManager>>,
    pub inspect_worktree: Option<InspectWorktreeFn>,
    pub launch_counter: Arc<dyn WorkflowLaunchCounter>,
    /// TS `now` (epoch milliseconds).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl WorkflowSupervisorInput {
    pub fn new(
        generation_id: impl Into<String>,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
        permission: impl Into<String>,
    ) -> Self {
        Self {
            generation_id: generation_id.into(),
            chat_id: chat_id.into(),
            workspace_id: workspace_id.into(),
            workspace_root: workspace_root.into(),
            permission: permission.into(),
            env: HashMap::new(),
            bot: false,
            launch_budget: None,
            child_deadline_ms: None,
            tree_deadline_ms: None,
            context_window: None,
            allow_pipelines: None,
            allow_workflow_scripts: None,
            allow_workflow_resume: None,
            allow_structured_output: None,
            allow_acceptance_gates: None,
            allow_custom_agents: None,
            allow_fork_mode: None,
            workflow_store: None,
            workflow_process_registry: None,
            workflow_trust_store: None,
            launch_workflow_script_process: None,
            worktree_manager: None,
            inspect_worktree: None,
            launch_counter: Arc::new(LocalWorkflowLaunchCounter::default()),
            now: Arc::new(|| aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())),
        }
    }
}

#[derive(Default)]
struct TreeUsage {
    tokens: u64,
    tool_calls: u32,
    output_chars: u64,
    turns: u32,
    network_operations: u32,
}

/// The workflow half of TS `SubagentSupervisor` for one parent generation.
pub struct WorkflowSupervisor {
    input: WorkflowSupervisorInput,
    hooks: Arc<dyn WorkflowSupervisorHooks>,
    launch_budget: usize,
    child_deadline_ms: u64,
    tree_deadline_ms: u64,
    clock_started_at: Mutex<Option<i64>>,
    usage: Mutex<TreeUsage>,
    tree_budget_exhausted: AtomicBool,
    id_counter: AtomicU64,
    /// Resolved custom agents of prepared stages, handed to `run_child` by run id.
    custom_agents_by_run: Mutex<HashMap<String, WorkflowCustomAgentBinding>>,
}

/// `resumeOptions` of `runPipeline` / `runWorkflow`.
#[derive(Debug, Clone, Default)]
pub struct WorkflowResumeOptions {
    pub reused_steps: Option<HashMap<String, WorkflowStepJournalEntryV2>>,
    pub resume_chain_depth: Option<u32>,
}

pub fn to_requested_capabilities(caps: &WorkflowRequestedCapabilities) -> SubagentRequestedCapabilities {
    let scopes = |ids: &[String]| -> Vec<SubagentRequestedMcpScope> {
        ids.iter().map(|id| SubagentRequestedMcpScope { server_id: id.clone(), tools: Vec::new() }).collect()
    };
    SubagentRequestedCapabilities {
        workspace_read: caps.workspace_read,
        workspace_write: caps.workspace_write,
        shell: Some(caps.shell),
        delegate: Some(caps.delegate),
        web: caps.web,
        mcp: scopes(&caps.mcp),
        mcp_mutations: (!caps.mcp_mutations.is_empty()).then(|| scopes(&caps.mcp_mutations)),
    }
}

/// The workflow-side shape of narrowed `SubagentRequestedCapabilities`.
fn from_requested_capabilities(caps: &SubagentRequestedCapabilities) -> WorkflowRequestedCapabilities {
    let ids = |scopes: &[SubagentRequestedMcpScope]| scopes.iter().map(|s| s.server_id.clone()).collect::<Vec<_>>();
    WorkflowRequestedCapabilities {
        workspace_read: caps.workspace_read,
        workspace_write: caps.workspace_write,
        shell: caps.shell == Some(true),
        web: caps.web,
        delegate: caps.delegate == Some(true),
        mcp: ids(&caps.mcp),
        mcp_mutations: caps.mcp_mutations.as_deref().map(ids).unwrap_or_default(),
    }
}

fn parse_role(role: &str) -> SubagentRole {
    match role {
        "planner" => SubagentRole::Planner,
        "reviewer" => SubagentRole::Reviewer,
        "implementer" => SubagentRole::Implementer,
        _ => SubagentRole::Scout,
    }
}

/// TS `logicalToolCeiling`.
fn logical_tool_ceiling(authority: &SubagentAuthorityV2) -> Vec<String> {
    aiden_subagents::nesting_core::subagent_logical_tool_ceiling_v2(authority)
}

fn status_str(status: SubagentTaskStatus) -> &'static str {
    match status {
        SubagentTaskStatus::Completed => "completed",
        SubagentTaskStatus::Failed => "failed",
        SubagentTaskStatus::TimedOut => "timed_out",
        SubagentTaskStatus::Interrupted => "interrupted",
    }
}

fn acceptance_status_str(result: &SubagentTaskResult) -> Option<String> {
    result.acceptance_status.and_then(|s| serde_json::to_value(s).ok()).and_then(|v| v.as_str().map(str::to_owned))
}

/// `SubagentTaskResult` → executor stage result.
pub fn workflow_stage_result_from_task_result(result: &SubagentTaskResult) -> WorkflowStageResult {
    WorkflowStageResult {
        role: result.role.as_str().to_owned(),
        label: result.label.clone(),
        status: status_str(result.status).to_owned(),
        summary: result.summary.clone(),
        warning: result.warning.clone(),
        structured_output_status: result.structured_output_status.clone(),
        structured_output: result.structured_output.clone(),
        acceptance_status: acceptance_status_str(result),
        acceptance_blockers: result.acceptance_blockers.clone().unwrap_or_default(),
    }
}

fn task_result_from_stage_result(result: &WorkflowStageResult) -> SubagentTaskResult {
    let status = match result.status.as_str() {
        "completed" => SubagentTaskStatus::Completed,
        "timed_out" => SubagentTaskStatus::TimedOut,
        "interrupted" => SubagentTaskStatus::Interrupted,
        _ => SubagentTaskStatus::Failed,
    };
    SubagentTaskResult {
        role: parse_role(&result.role),
        label: result.label.clone(),
        status,
        summary: result.summary.clone(),
        summary_truncated: None,
        warning: result.warning.clone(),
        structured_output: result.structured_output.clone(),
        structured_output_status: result.structured_output_status.clone(),
        structured_output_source: None,
        output_schema_digest: None,
        acceptance_status: result
            .acceptance_status
            .as_ref()
            .and_then(|s| serde_json::from_value(serde_json::Value::String(s.clone())).ok()),
        acceptance_blockers: (!result.acceptance_blockers.is_empty()).then(|| result.acceptance_blockers.clone()),
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    }
}

fn safe_result(task: &SubagentTaskRequest, status: SubagentTaskStatus) -> SubagentTaskResult {
    SubagentTaskResult {
        role: task.role,
        label: task.label.clone(),
        status,
        summary: String::new(),
        summary_truncated: None,
        warning: Some(
            if status == SubagentTaskStatus::Interrupted {
                "Subagent was interrupted."
            } else {
                "Subagent failed before returning findings."
            }
            .to_owned(),
        ),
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

fn acceptance_outcome(result: Option<&WorkflowStageResult>) -> (bool, WorkflowStepAcceptanceOutcomeV2) {
    let status = result.and_then(|r| r.acceptance_status.as_deref());
    let outcome = match status {
        Some("accepted") => WorkflowStepAcceptanceOutcomeV2::Passed,
        Some("rejected") => WorkflowStepAcceptanceOutcomeV2::Rejected,
        Some("pending" | "pending_review") => WorkflowStepAcceptanceOutcomeV2::Pending,
        _ => WorkflowStepAcceptanceOutcomeV2::NotRequired,
    };
    (status.is_some(), outcome)
}

fn step_capabilities(caps: &WorkflowRequestedCapabilities) -> WorkflowStepCapabilitiesV2 {
    WorkflowStepCapabilitiesV2 {
        workspace_read: caps.workspace_read,
        workspace_write: caps.workspace_write,
        shell: caps.shell,
        web: caps.web,
        delegation: caps.delegate,
    }
}

fn safe_task_preview(task: &str, label: &str) -> String {
    let sanitized = sanitize_workflow_handoff_text(task);
    let cut: String = sanitized.chars().take(240).collect();
    let collapsed = cut.split(['\r', '\n']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() { label.to_owned() } else { trimmed.to_owned() }
}

/// TS `toCanonicalPipelineInput`.
pub fn to_canonical_pipeline_input(pipeline: &SubagentPipelineRequest) -> serde_json::Value {
    let caps = |c: &WorkflowRequestedCapabilities| serde_json::to_value(c).unwrap_or(serde_json::Value::Null);
    let mut root = serde_json::Map::new();
    if let Some(label) = &pipeline.label {
        root.insert("label".into(), label.clone().into());
    }
    root.insert("context".into(), pipeline.context.clone().into());
    if let Some(fork_mode) = &pipeline.fork_mode {
        root.insert("forkMode".into(), fork_mode.clone().into());
    }
    root.insert("concurrency".into(), pipeline.concurrency.into());
    root.insert("failFast".into(), pipeline.fail_fast.into());
    root.insert("isolation".into(), isolation_str(pipeline.isolation).into());
    if let Some(c) = &pipeline.capabilities {
        root.insert("capabilities".into(), caps(c));
    }
    let lanes: Vec<serde_json::Value> = pipeline
        .lanes
        .iter()
        .map(|lane| {
            let mut l = serde_json::Map::new();
            l.insert("laneId".into(), lane.lane_id.clone().into());
            if let Some(label) = &lane.label {
                l.insert("label".into(), label.clone().into());
            }
            l.insert("isolation".into(), isolation_str(lane.isolation).into());
            let stages: Vec<serde_json::Value> = lane
                .stages
                .iter()
                .map(|stage| {
                    let mut s = serde_json::Map::new();
                    s.insert("key".into(), stage.key.clone().into());
                    s.insert("role".into(), stage.role.clone().into());
                    s.insert("task".into(), stage.task.clone().into());
                    s.insert("label".into(), stage.label.clone().into());
                    if let Some(agent) = &stage.agent {
                        s.insert("agent".into(), agent.clone().into());
                    }
                    if let Some(max_turns) = stage.max_turns {
                        s.insert("maxTurns".into(), max_turns.into());
                    }
                    if let Some(c) = &stage.capabilities {
                        s.insert("capabilities".into(), caps(c));
                    }
                    if let Some(model) = &stage.model {
                        s.insert("model".into(), model.clone().into());
                    }
                    if let Some(effort) = &stage.effort {
                        s.insert("effort".into(), effort.clone().into());
                    }
                    if let Some(schema) = &stage.output_schema {
                        s.insert("outputSchema".into(), json_to_serde(schema));
                    }
                    if let Some(acceptance) = &stage.acceptance {
                        s.insert("acceptance".into(), json_to_serde(acceptance));
                    }
                    s.insert("handoff".into(), stage.handoff.as_str().into());
                    if !stage.block_on_verdicts.is_empty() {
                        s.insert("blockOnVerdicts".into(), stage.block_on_verdicts.clone().into());
                    }
                    serde_json::Value::Object(s)
                })
                .collect();
            l.insert("stages".into(), stages.into());
            serde_json::Value::Object(l)
        })
        .collect();
    root.insert("lanes".into(), lanes.into());
    serde_json::Value::Object(root)
}

fn json_to_serde(value: &aiden_json::Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap_or(serde_json::Value::Null)
}

fn isolation_str(isolation: SubagentWorkflowIsolation) -> &'static str {
    match isolation {
        SubagentWorkflowIsolation::Shared => "shared",
        SubagentWorkflowIsolation::LaneWorktree => "lane-worktree",
    }
}

/// TS `toCanonicalWorkflowScriptInput`.
pub fn to_canonical_workflow_script_input(request: &WorkflowScriptRequest) -> serde_json::Value {
    let mut root = serde_json::Map::new();
    if request.kind == WorkflowScriptRequestKind::Resource {
        root.insert("resource".into(), request.resource.clone().map_or(serde_json::Value::Null, Into::into));
    } else {
        root.insert("script".into(), request.script.clone().map_or(serde_json::Value::Null, Into::into));
    }
    if let Some(label) = &request.label {
        root.insert("label".into(), label.clone().into());
    }
    if request.args.as_object().is_some_and(|o| !o.is_empty()) {
        root.insert("args".into(), request.args.clone());
    }
    root.insert("isolation".into(), isolation_str(request.isolation).into());
    if let Some(c) = &request.capabilities {
        root.insert("capabilities".into(), serde_json::to_value(c).unwrap_or(serde_json::Value::Null));
    }
    serde_json::Value::Object(root)
}

/// TS `computeCanonicalWorkflowPayloadAndDigest`.
pub fn compute_canonical_workflow_payload_and_digest(
    kind: WorkflowDescriptorKind,
    canonical_input: &serde_json::Value,
    resource_file_digest: Option<&str>,
) -> (String, String) {
    let sanitized = sanitize_workflow_descriptor_payload_json(canonical_input);
    let sanitized_obj: serde_json::Value = serde_json::from_str(&sanitized).unwrap_or(serde_json::Value::Null);
    let digest = compute_workflow_definition_digest(kind, &sanitized_obj, resource_file_digest);
    (sanitized, digest)
}

#[allow(clippy::too_many_arguments, reason = "one argument per fingerprinted TS stage field")]
fn pipeline_stage_fingerprint(
    definition_digest: &str,
    lane_id: &str,
    isolation: SubagentWorkflowIsolation,
    stage_key: &str,
    role: &str,
    task: &str,
    agent: Option<&str>,
    handoff: &str,
    base_git_head_sha: Option<&str>,
) -> String {
    compute_workflow_step_fingerprint(
        definition_digest,
        Some(lane_id),
        stage_key,
        &serde_json::json!({
            "role": role,
            "task": task,
            "agent": agent,
            "handoff": handoff,
            "isolation": isolation_str(isolation),
        }),
        base_git_head_sha,
    )
}

fn pipeline_expected_steps(
    pipeline: &SubagentPipelineRequest,
    definition_digest: &str,
    base_git_head_sha: Option<&str>,
) -> Vec<WorkflowExpectedStepFingerprint> {
    pipeline
        .lanes
        .iter()
        .flat_map(|lane| {
            lane.stages.iter().map(move |stage| WorkflowExpectedStepFingerprint {
                lane_id: lane.lane_id.clone(),
                step_key: stage.key.clone(),
                fingerprint: pipeline_stage_fingerprint(
                    definition_digest,
                    &lane.lane_id,
                    lane.isolation,
                    &stage.key,
                    &stage.role,
                    &stage.task,
                    stage.agent.as_deref(),
                    stage.handoff.as_str(),
                    base_git_head_sha,
                ),
            })
        })
        .collect()
}

/// Serialized workflow-record writer (TS `enqueue*WorkflowUpsert` promise chain).
struct WorkflowJournal {
    store: Option<Arc<dyn WorkflowResumeStorePort>>,
    workflow_id: String,
    chat_id: String,
    workspace_id: String,
    created_at: i64,
    resumed_from: Option<String>,
    resume_chain_depth: u32,
    descriptor: WorkflowLaunchDescriptorV2,
    steps: AsyncMutex<Vec<(String, WorkflowStepJournalEntryV2)>>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl WorkflowJournal {
    async fn set_step(&self, key: String, entry: WorkflowStepJournalEntryV2) {
        let mut steps = self.steps.lock().await;
        if let Some(slot) = steps.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = entry;
        } else {
            steps.push((key, entry));
        }
    }

    async fn has_step(&self, key: &str) -> bool {
        self.steps.lock().await.iter().any(|(k, _)| k == key)
    }

    async fn upsert(&self, state: WorkflowRunStateV2, finished_at: Option<i64>, auto_resume_eligible: Option<bool>) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let steps = self.steps.lock().await;
        let timestamp = finished_at.unwrap_or_else(|| (self.now)());
        let record = WorkflowRunRecordV2 {
            version: WORKFLOW_RECORD_VERSION_V2,
            workflow_id: self.workflow_id.clone(),
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            state,
            created_at: self.created_at,
            updated_at: timestamp,
            finished_at,
            resumed_from_workflow_id: self.resumed_from.clone(),
            resume_chain_depth: self.resume_chain_depth,
            auto_resume_eligible: auto_resume_eligible.unwrap_or(state == WorkflowRunStateV2::Running),
            descriptor: self.descriptor.clone(),
            steps: steps.iter().take(64).map(|(_, e)| e.clone()).collect(),
            active_claim: None,
        };
        // TS `.catch(() => undefined)`: a journal write failure never fails the workflow.
        drop(store.upsert_workflow_run(record).await);
    }
}

impl WorkflowSupervisor {
    pub fn new(input: WorkflowSupervisorInput, hooks: Arc<dyn WorkflowSupervisorHooks>) -> Result<Self, String> {
        let default_deadline = if input.bot { BOT_SUBAGENT_TIME_LIMIT_MS } else { CHAT_SUBAGENT_TIME_LIMIT_MS };
        let launch_budget = input.launch_budget.unwrap_or(MAX_SUBAGENT_LAUNCHES_PER_GENERATION);
        let max_allowed = if input.allow_pipelines == Some(true) || input.allow_workflow_scripts == Some(true) {
            MAX_TOTAL_WORKFLOW_STAGES
        } else {
            MAX_SUBAGENT_LAUNCHES_PER_GENERATION
        };
        let child_deadline_ms = input.child_deadline_ms.unwrap_or(default_deadline);
        let tree_deadline_ms = input.tree_deadline_ms.unwrap_or(default_deadline);
        if child_deadline_ms == 0 || tree_deadline_ms == 0 || launch_budget < 1 || launch_budget > max_allowed {
            return Err("Invalid subagent supervisor resource policy.".to_owned());
        }
        Ok(Self {
            input,
            hooks,
            launch_budget,
            child_deadline_ms,
            tree_deadline_ms,
            clock_started_at: Mutex::new(None),
            usage: Mutex::new(TreeUsage::default()),
            tree_budget_exhausted: AtomicBool::new(false),
            id_counter: AtomicU64::new(0),
            custom_agents_by_run: Mutex::new(HashMap::new()),
        })
    }

    pub fn launches_used(&self) -> usize {
        self.input.launch_counter.launches_used()
    }

    fn now(&self) -> i64 {
        (self.input.now)()
    }

    /// TS `SubagentReplyClock.start`: the first launch pins the shared reply start.
    fn clock_start(&self) -> i64 {
        let mut started = self.clock_started_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *started.get_or_insert_with(|| (self.input.now)())
    }

    fn clock_expired(&self) -> bool {
        let started = *self.clock_started_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        started
            .is_some_and(|s| self.now().saturating_sub(s) >= i64::try_from(self.tree_deadline_ms).unwrap_or(i64::MAX))
    }

    /// TS `allocateSafePrefixedId`.
    fn allocate_id(&self, prefix: &str) -> String {
        let n = self.id_counter.fetch_add(1, Ordering::AcqRel);
        let rand = uuid::Uuid::new_v4().simple().to_string();
        format!("{prefix}_{}_{n}", &rand[..16])
    }

    fn allocate_identity(&self, group_id: &str) -> SubagentRunIdentity {
        SubagentRunIdentity {
            run_id: self.allocate_id("run"),
            group_id: group_id.to_owned(),
            child_id: self.allocate_id("child"),
        }
    }

    fn flag(&self, value: Option<bool>) -> bool {
        value.unwrap_or(true)
    }

    /// TS stage custom agent: `resolveCustomAgent(agent, workspaceRoot)` then
    /// `applyCustomAgentNarrowing`, rewriting `task` to the narrowed role, turns, capabilities,
    /// model, and effort. Returns the binding and the narrowed requested capabilities.
    async fn resolve_workflow_custom_agent(
        &self,
        task: &mut SubagentTaskRequest,
        root_caps: Option<&WorkflowRequestedCapabilities>,
        unavailable: &str,
    ) -> Result<Option<(WorkflowCustomAgentBinding, WorkflowRequestedCapabilities)>, String> {
        let Some(agent) = task.agent.clone() else { return Ok(None) };
        let allow = self.flag(self.input.allow_custom_agents) && subagent_custom_agents_enabled(&self.input.env);
        if !allow {
            return Err(unavailable.to_owned());
        }
        let Some(resolved) = self.hooks.resolve_custom_agent(&agent, &self.input.workspace_root).await else {
            return Err(unavailable.to_owned());
        };
        let definition = resolved?;
        let requested = effective_workflow_stage_capabilities(
            task.role.as_str(),
            root_caps,
            task.capabilities.as_ref().map(from_requested_capabilities).as_ref(),
        );
        let narrowed = aiden_subagents::custom_agents::apply_custom_agent_narrowing(
            aiden_subagents::custom_agents::CustomAgentNarrowingInput {
                definition: &definition,
                requested_role: task.role,
                requested_capabilities: to_requested_capabilities(&requested),
                inherited_read_ceiling: aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                requested_max_turns: task.max_turns,
                default_max_turns: MAX_SUBAGENT_CHILD_TURNS,
                requested_model: task.model.clone(),
                requested_effort: task.effort.clone(),
            },
        )?;
        task.role = narrowed.role;
        task.max_turns = Some(narrowed.max_turns);
        task.capabilities = Some(narrowed.capabilities.clone());
        if narrowed.model.is_some() {
            task.model.clone_from(&narrowed.model);
        }
        if narrowed.effort.is_some() {
            task.effort.clone_from(&narrowed.effort);
        }
        let caps = effective_workflow_stage_capabilities(
            narrowed.role.as_str(),
            root_caps,
            Some(&from_requested_capabilities(&narrowed.capabilities)),
        );
        Ok(Some((
            WorkflowCustomAgentBinding {
                name: definition.name.clone(),
                digest: definition.digest.clone(),
                prompt_body: definition.prompt_body.clone(),
                read_tool_ceiling: narrowed.read_tool_ceiling,
                allowed_write_tools: narrowed.allowed_write_tools,
            },
            caps,
        )))
    }

    fn bind_custom_agent(&self, run_id: &str, binding: Option<&WorkflowCustomAgentBinding>) {
        if let Some(binding) = binding {
            self.custom_agents_by_run
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(run_id.to_owned(), binding.clone());
        }
    }

    /// TS `currentLiveWorkflowCapabilities`.
    fn current_live_workflow_capabilities(&self) -> WorkflowStepCapabilitiesV2 {
        let can_read = self.input.permission != "none";
        let can_mutate = self.input.permission == "ask" || self.input.permission == "full";
        WorkflowStepCapabilitiesV2 {
            workspace_read: can_read,
            workspace_write: can_mutate && subagent_child_write_enabled(&self.input.env),
            shell: can_mutate && subagent_child_shell_enabled(&self.input.env),
            web: subagent_child_web_enabled(&self.input.env),
            delegation: false,
        }
    }

    fn single_shared_token_budget(&self) -> u64 {
        self.input.context_window.unwrap_or(1_000_000).saturating_mul(4).clamp(100_000, 10_000_000)
    }

    /// Remaining tree budget or the TS "tree budget exhausted" error.
    fn remaining_tree_budget(&self, started_at: i64) -> Result<SubagentTreeBudgetLimitsV2, String> {
        let remaining_wall =
            i64::try_from(self.tree_deadline_ms).unwrap_or(i64::MAX) - (self.now() - started_at).max(0);
        let usage = self.usage.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let remaining_tokens = self.single_shared_token_budget().saturating_sub(usage.tokens);
        let remaining_tool_calls = MAX_SUBAGENT_V2_TREE_TOOL_CALLS.saturating_sub(usage.tool_calls);
        let remaining_turns = MAX_SUBAGENT_V2_TREE_TURNS.saturating_sub(usage.turns);
        let remaining_network = MAX_SUBAGENT_V2_TREE_NETWORK_OPERATIONS.saturating_sub(usage.network_operations);
        let remaining_output = MAX_SUBAGENT_V2_TREE_OUTPUT_CHARS.saturating_sub(usage.output_chars);
        if remaining_wall <= 0
            || remaining_tokens == 0
            || remaining_tool_calls == 0
            || remaining_turns == 0
            || remaining_network == 0
            || remaining_output == 0
        {
            self.tree_budget_exhausted.store(true, Ordering::Release);
            return Err(TREE_BUDGET_EXHAUSTED.to_owned());
        }
        Ok(SubagentTreeBudgetLimitsV2 {
            max_depth: 1,
            max_launches: 0,
            max_active: 1,
            max_queued: 0,
            max_tokens: remaining_tokens,
            max_tool_calls: remaining_tool_calls,
            max_turns: remaining_turns,
            max_network_operations: remaining_network,
            max_wall_time_ms: remaining_wall,
            max_output_chars: remaining_output,
        })
    }

    fn charge_tree_usage(&self, launched: u32, used: &SubagentTreeUsageDeltaV2, budget_exceeded: bool) {
        self.input.launch_counter.record_launches(launched as usize);
        let mut usage = self.usage.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        usage.tokens = usage.tokens.saturating_add(used.tokens);
        usage.tool_calls = usage.tool_calls.saturating_add(used.tool_calls);
        usage.output_chars = usage.output_chars.saturating_add(used.output_chars);
        usage.turns = usage.turns.saturating_add(used.turns);
        usage.network_operations = usage.network_operations.saturating_add(used.network_operations);
        if budget_exceeded
            || usage.tokens >= self.single_shared_token_budget()
            || usage.tool_calls >= MAX_SUBAGENT_V2_TREE_TOOL_CALLS
            || usage.turns >= MAX_SUBAGENT_V2_TREE_TURNS
            || usage.network_operations >= MAX_SUBAGENT_V2_TREE_NETWORK_OPERATIONS
            || usage.output_chars >= MAX_SUBAGENT_V2_TREE_OUTPUT_CHARS
        {
            self.tree_budget_exhausted.store(true, Ordering::Release);
        }
    }

    fn pipeline_parse_options(&self) -> ParseSubagentPipelineOptions {
        ParseSubagentPipelineOptions {
            allow_pipelines: true,
            allow_execution: false,
            allow_structured_output: self.flag(self.input.allow_structured_output),
            allow_acceptance_gates: self.flag(self.input.allow_acceptance_gates),
            allow_custom_agents: self.flag(self.input.allow_custom_agents),
            allow_fork_mode: self.flag(self.input.allow_fork_mode),
            allow_workflow_resume: true,
        }
    }

    fn script_parse_options(&self) -> ParseWorkflowScriptRequestOptions {
        ParseWorkflowScriptRequestOptions {
            allow_workflow_scripts: self.flag(self.input.allow_workflow_scripts),
            allow_structured_output: self.flag(self.input.allow_structured_output),
            allow_acceptance_gates: self.flag(self.input.allow_acceptance_gates),
            allow_custom_agents: self.flag(self.input.allow_custom_agents),
            allow_workflow_resume: true,
        }
    }

    fn live_authority_resolver(
        self: &Arc<Self>,
        denied_reason: &'static str,
        explicit_resume: bool,
    ) -> crate::workflow::resume_service::ResolveLiveAuthorityFn {
        let this = Arc::clone(self);
        Arc::new(move |workflow, _, _, _| {
            let this = Arc::clone(&this);
            Box::pin(async move {
                if this.input.permission == "none" {
                    return Ok(WorkflowResumeLiveAuthorityVerdict::Denied { reason: denied_reason.to_owned() });
                }
                let live = this.current_live_workflow_capabilities();
                let needs_ask = explicit_resume
                    && this.input.permission == "ask"
                    && workflow_has_uncompleted_mutating_steps(&workflow, None);
                Ok(WorkflowResumeLiveAuthorityVerdict::Allowed {
                    permitted_capabilities: live,
                    requires_ask_approval_for_remaining_steps: needs_ask,
                    pending_approval_reason: needs_ask
                        .then(|| "Remaining workflow steps require fresh human approval before resuming.".to_owned()),
                })
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_reuse(
        self: &Arc<Self>,
        workflow_id: &str,
        mode: WorkflowResumeMode,
        expected_steps: Option<Vec<WorkflowExpectedStepFingerprint>>,
        expected_base_git_head_sha: Option<String>,
        denied_reason: &'static str,
    ) -> Result<PreparedWorkflowResumeV2, String> {
        let Some(store) = self.input.workflow_store.clone() else {
            return Err("Workflow step reuse requires V2 workflow persistence.".to_owned());
        };
        prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
            store,
            workflow_id: workflow_id.to_owned(),
            target_chat_id: self.input.chat_id.clone(),
            target_workspace_id: self.input.workspace_id.clone(),
            mode,
            owner_id: self.input.generation_id.clone(),
            env: self.input.env.clone(),
            now: self.now(),
            claim_ttl_ms: None,
            process_registry: self.input.workflow_process_registry.clone(),
            resolve_live_authority: self
                .live_authority_resolver(denied_reason, mode == WorkflowResumeMode::ExplicitResume),
            expected_steps,
            expected_base_git_head_sha,
            inspect_worktree: self.input.inspect_worktree.clone(),
        })
        .await
        .map_err(|e| workflow_error_text(&e))
    }

    /// TS `resumeWorkflow`: the 5-step pre-resume security gate, then the stored pipeline or script.
    pub async fn resume_workflow(
        self: &Arc<Self>,
        workflow_id: &str,
        signal: Option<CancellationToken>,
    ) -> Result<String, WorkflowSupervisorError> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(WorkflowSupervisorError::message("Parent generation cancelled."));
        }
        if self.input.bot
            || self.input.allow_workflow_resume == Some(false)
            || !subagent_workflow_resume_enabled(&self.input.env)
        {
            return Err(WorkflowSupervisorError::message(
                "Subagent action \"resume_workflow\" is unavailable in this context.",
            ));
        }
        let Some(store) = self.input.workflow_store.clone() else {
            return Err(WorkflowSupervisorError::message("Workflow resume requires V2 workflow persistence."));
        };
        let live_base = self.hooks.read_base_git_head_sha().await;
        let stored = store.get_workflow_run(workflow_id).await;
        let mut expected_steps: Option<Vec<WorkflowExpectedStepFingerprint>> = None;
        let mut parsed_pipeline: Option<SubagentPipelineRequest> = None;
        let mut parsed_script: Option<WorkflowScriptRequest> = None;

        // Parse only after exact same-(chat, workspace) ownership: a foreign workflow id never
        // leaks existence or resource names before Gate 0a (`CROSS_SCOPE_REUSE_FORBIDDEN`).
        if let Some(stored) = stored.as_ref()
            && stored.chat_id == self.input.chat_id
            && stored.workspace_id == self.input.workspace_id
        {
            let malformed = || {
                WorkflowSupervisorError::resume(WorkflowResumeError::new(
                    ERR_AUTHORITY_DENIED_ON_RESUME,
                    "Persisted workflow descriptor payload is malformed.",
                ))
            };
            let raw = aiden_json::parse(&stored.descriptor.sanitized_payload_json).map_err(|_| malformed())?;
            if stored.descriptor.kind == WorkflowDescriptorKind::Pipeline {
                let pipeline = parse_subagent_pipeline_request(&raw, &self.pipeline_parse_options())
                    .map_err(WorkflowSupervisorError::Message)?;
                let (_, digest) = compute_canonical_workflow_payload_and_digest(
                    WorkflowDescriptorKind::Pipeline,
                    &to_canonical_pipeline_input(&pipeline),
                    None,
                );
                if digest != stored.descriptor.definition_digest {
                    return Err(WorkflowSupervisorError::resume(WorkflowResumeError::new(
                        ERR_AUTHORITY_DENIED_ON_RESUME,
                        "Persisted pipeline descriptor does not match its recorded definitionDigest.",
                    )));
                }
                expected_steps = Some(pipeline_expected_steps(&pipeline, &digest, live_base.as_deref()));
                parsed_pipeline = Some(pipeline);
            } else {
                let script = parse_workflow_script_request(&raw, &self.script_parse_options())
                    .map_err(WorkflowSupervisorError::Message)?;
                let mut live_resource_digest = None;
                if stored.descriptor.kind == WorkflowDescriptorKind::Resource
                    && let Some(name) = script.resource.as_deref()
                {
                    let resolved = resolve_workflow_resource(
                        name,
                        Some(&self.input.workspace_root),
                        self.input.workflow_trust_store.as_deref(),
                    )
                    .map_err(WorkflowSupervisorError::Message)?;
                    live_resource_digest = Some(resolved.digest().to_owned());
                }
                let (_, digest) = compute_canonical_workflow_payload_and_digest(
                    stored.descriptor.kind,
                    &to_canonical_workflow_script_input(&script),
                    live_resource_digest.as_deref(),
                );
                if digest != stored.descriptor.definition_digest {
                    if stored.descriptor.kind == WorkflowDescriptorKind::Script {
                        return Err(WorkflowSupervisorError::resume(WorkflowResumeError::new(
                            ERR_AUTHORITY_DENIED_ON_RESUME,
                            "Persisted script descriptor does not match its recorded definitionDigest.",
                        )));
                    }
                    // The resource file changed since the prior run: invalidate every cached step.
                    expected_steps = Some(
                        stored
                            .steps
                            .iter()
                            .map(|s| WorkflowExpectedStepFingerprint {
                                lane_id: s.lane_id.clone(),
                                step_key: s.step_key.clone(),
                                fingerprint: "0".repeat(64),
                            })
                            .collect(),
                    );
                }
                parsed_script = Some(script);
            }
        }

        let prepared = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
            store,
            workflow_id: workflow_id.to_owned(),
            target_chat_id: self.input.chat_id.clone(),
            target_workspace_id: self.input.workspace_id.clone(),
            mode: WorkflowResumeMode::ExplicitResume,
            owner_id: self.input.generation_id.clone(),
            env: self.input.env.clone(),
            now: self.now(),
            claim_ttl_ms: None,
            process_registry: self.input.workflow_process_registry.clone(),
            resolve_live_authority: self
                .live_authority_resolver("Live workspace permission is \"none\"; cannot resume workflow.", true),
            expected_steps,
            expected_base_git_head_sha: live_base,
            inspect_worktree: self.input.inspect_worktree.clone(),
        })
        .await
        .map_err(WorkflowSupervisorError::resume)?;

        let result = async {
            if prepared.status == "needs_attention" {
                return Ok(serde_json::to_string_pretty(&serde_json::json!({
                    "status": "needs_attention",
                    "workflowId": prepared.workflow.workflow_id,
                    "reusedSteps": prepared.reused_steps.len(),
                    "reason": prepared.pending_approval_reason,
                }))
                .unwrap_or_default());
            }
            // Acknowledging a handoff never blocks the resume itself.
            self.hooks.on_workflow_resume_claimed(&prepared.workflow.workflow_id);
            let options = WorkflowResumeOptions {
                reused_steps: Some(prepared.reused_steps.clone()),
                resume_chain_depth: Some(prepared.next_resume_chain_depth),
            };
            let raw = || {
                aiden_json::parse(&prepared.workflow.descriptor.sanitized_payload_json)
                    .map_err(|e| WorkflowSupervisorError::Message(e.to_string()))
            };
            if prepared.workflow.descriptor.kind == WorkflowDescriptorKind::Pipeline {
                let pipeline = match parsed_pipeline {
                    Some(p) => p,
                    None => parse_subagent_pipeline_request(&raw()?, &self.pipeline_parse_options())
                        .map_err(WorkflowSupervisorError::Message)?,
                };
                return self.run_pipeline(pipeline, signal, options).await;
            }
            let script = match parsed_script {
                Some(s) => s,
                None => parse_workflow_script_request(&raw()?, &self.script_parse_options())
                    .map_err(WorkflowSupervisorError::Message)?,
            };
            self.run_workflow(script, signal, options).await
        }
        .await;
        prepared.release_claim().await;
        result
    }

    /// TS `runPipeline`.
    pub async fn run_pipeline(
        self: &Arc<Self>,
        pipeline: SubagentPipelineRequest,
        signal: Option<CancellationToken>,
        resume: WorkflowResumeOptions,
    ) -> Result<String, WorkflowSupervisorError> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(WorkflowSupervisorError::message("Parent generation cancelled."));
        }
        if self.input.bot || self.input.allow_pipelines == Some(false) || !subagent_pipelines_enabled(&self.input.env) {
            return Err(WorkflowSupervisorError::message(
                "Declarative subagent pipelines are unavailable in this context.",
            ));
        }
        if pipeline.execution == "background" {
            return Err(WorkflowSupervisorError::message(
                "Declarative pipeline execution \"background\" is unsupported in Slice D1; use \"foreground\" or omit execution.",
            ));
        }
        if pipeline.fork_mode.as_deref() == Some("full") {
            return Err(WorkflowSupervisorError::message(
                "Pipeline forkMode \"full\" is unsupported for multi-stage pipelines; use \"pruned\" or \"auto\".",
            ));
        }
        if self.hooks.pending_user_guidance() {
            return Ok(guidance_deferred("Pipeline"));
        }
        if self.clock_expired() {
            return Err(WorkflowSupervisorError::message("Subagent reply clock has expired."));
        }
        if self.tree_budget_exhausted.load(Ordering::Acquire) {
            return Err(WorkflowSupervisorError::message(TREE_BUDGET_EXHAUSTED));
        }
        let remaining_launches = self.launch_budget.saturating_sub(self.launches_used());
        if remaining_launches == 0 || pipeline.total_stages > remaining_launches {
            return Err(WorkflowSupervisorError::Message(format!(
                "Subagent launch budget exceeded: {} children are allowed per parent response.",
                self.launch_budget
            )));
        }
        let allow_acceptance =
            self.flag(self.input.allow_acceptance_gates) && subagent_acceptance_gates_enabled(&self.input.env);

        let workflow_id = self.allocate_id("wf");
        let group_id = self.allocate_id("group");
        let started_at = self.clock_start();
        let base_git_head_sha = self.hooks.read_base_git_head_sha().await;
        let (payload_json, definition_digest) = compute_canonical_workflow_payload_and_digest(
            WorkflowDescriptorKind::Pipeline,
            &to_canonical_pipeline_input(&pipeline),
            None,
        );
        let mut reuse_preparation: Option<PreparedWorkflowResumeV2> = None;
        let mut reused_steps = resume.reused_steps.clone();
        let mut resume_chain_depth = resume.resume_chain_depth.unwrap_or(0);
        if reused_steps.is_none()
            && let Some(reuse_from) = pipeline.reuse_from.as_deref()
        {
            if self.input.workflow_store.is_none() {
                return Err(WorkflowSupervisorError::message("Workflow step reuse requires V2 workflow persistence."));
            }
            let expected = pipeline_expected_steps(&pipeline, &definition_digest, base_git_head_sha.as_deref());
            let prepared = self
                .prepare_reuse(
                    reuse_from,
                    WorkflowResumeMode::ReuseFrom,
                    Some(expected),
                    None,
                    "Live workspace permission is \"none\"; cannot reuse workflow steps.",
                )
                .await
                .map_err(WorkflowSupervisorError::Message)?;
            reused_steps = Some(prepared.reused_steps.clone());
            resume_chain_depth = prepared.next_resume_chain_depth;
            reuse_preparation = Some(prepared);
        }
        let journal = Arc::new(WorkflowJournal {
            store: self.input.workflow_store.clone(),
            workflow_id: workflow_id.clone(),
            chat_id: self.input.chat_id.clone(),
            workspace_id: self.input.workspace_id.clone(),
            created_at: started_at,
            resumed_from: pipeline.reuse_from.clone(),
            resume_chain_depth,
            descriptor: WorkflowLaunchDescriptorV2 {
                version: WORKFLOW_RECORD_VERSION_V2,
                kind: WorkflowDescriptorKind::Pipeline,
                definition_digest: definition_digest.clone(),
                resource_name: None,
                label: pipeline.label.clone(),
                isolation: pipeline.isolation,
                sanitized_payload_json: payload_json,
                reusable_authority: false,
            },
            steps: AsyncMutex::new(Vec::new()),
            now: Arc::clone(&self.input.now),
        });

        let outcome = self
            .run_pipeline_inner(
                &pipeline,
                signal.clone(),
                &journal,
                &workflow_id,
                &group_id,
                started_at,
                remaining_launches,
                &definition_digest,
                base_git_head_sha.clone(),
                reused_steps.unwrap_or_default(),
                allow_acceptance,
            )
            .await;
        if outcome.is_err() {
            let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
            journal
                .upsert(
                    if aborted { WorkflowRunStateV2::Stopped } else { WorkflowRunStateV2::Failed },
                    Some(self.now()),
                    Some(false),
                )
                .await;
        }
        if let Some(prepared) = reuse_preparation {
            prepared.release_claim().await;
        }
        outcome
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn run_pipeline_inner(
        self: &Arc<Self>,
        pipeline: &SubagentPipelineRequest,
        signal: Option<CancellationToken>,
        journal: &Arc<WorkflowJournal>,
        workflow_id: &str,
        group_id: &str,
        started_at: i64,
        remaining_launches: usize,
        definition_digest: &str,
        base_git_head_sha: Option<String>,
        reused_steps: HashMap<String, WorkflowStepJournalEntryV2>,
        allow_acceptance: bool,
    ) -> Result<String, WorkflowSupervisorError> {
        journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;
        let remaining = self.remaining_tree_budget(started_at).map_err(WorkflowSupervisorError::Message)?;

        let (context_mode, context_revision) = if pipeline.context == "fork" {
            let persisted =
                self.hooks.load_persisted_chat_for_fork().await.map_err(WorkflowSupervisorError::Message)?.ok_or_else(
                    || WorkflowSupervisorError::message("Forked pipeline context is unavailable in this environment."),
                )?;
            let capture = aiden_subagents::forked_context::capture_persisted_subagent_context(
                &self.input.chat_id,
                0,
                &persisted,
                Some(32_000),
            )
            .map_err(WorkflowSupervisorError::Message)?;
            if capture.chat_id != self.input.chat_id {
                return Err(WorkflowSupervisorError::message("Forked subagent context does not belong to this chat."));
            }
            (capture.mode, capture.revision_hash)
        } else {
            let fresh = aiden_subagents::forked_context::create_fresh_subagent_context(
                &self.input.chat_id,
                &self.input.generation_id,
            )
            .map_err(WorkflowSupervisorError::Message)?;
            (fresh.mode, fresh.revision_hash)
        };

        let ledger = Arc::new(
            SubagentTreeBudgetLedgerV2::new(
                SubagentTreeBudgetLimitsV2 {
                    max_launches: u32::try_from(remaining_launches.min(MAX_TOTAL_WORKFLOW_STAGES)).unwrap_or(32),
                    max_active: u32::try_from(pipeline.concurrency.clamp(1, 4)).unwrap_or(1),
                    max_queued: u32::try_from(pipeline.total_stages.clamp(MAX_TOTAL_WORKFLOW_STAGES, 64)).unwrap_or(64),
                    ..remaining
                },
                Some(Arc::clone(&self.input.now)),
            )
            .map_err(WorkflowSupervisorError::Message)?,
        );

        let pending_callbacks: PendingCallbacks = Arc::new(Mutex::new(Vec::new()));
        let prepared_by_run: Arc<Mutex<HashMap<String, WorkflowPreparedRun>>> = Arc::new(Mutex::new(HashMap::new()));
        let deadline_ms =
            self.child_deadline_ms.min(u64::try_from(remaining.max_wall_time_ms).unwrap_or(self.child_deadline_ms));
        let prepare_stage = {
            let this = Arc::clone(self);
            let prepared_by_run = Arc::clone(&prepared_by_run);
            let group_id = group_id.to_owned();
            let pipeline_caps = pipeline.capabilities.clone();
            let context_revision = context_revision.clone();
            Arc::new(move |ctx: PrepareStageContext| {
                let this = Arc::clone(&this);
                let prepared_by_run = Arc::clone(&prepared_by_run);
                let group_id = group_id.clone();
                let pipeline_caps = pipeline_caps.clone();
                let context_revision = context_revision.clone();
                Box::pin(async move {
                    let stage = &ctx.stage;
                    let caps = effective_workflow_stage_capabilities(
                        &stage.role,
                        pipeline_caps.as_ref(),
                        stage.capabilities.as_ref(),
                    );
                    let mut task = SubagentTaskRequest {
                        previous_run_id: None,
                        role: parse_role(&stage.role),
                        label: stage.label.clone(),
                        task: ctx.prompt_text.clone(),
                        max_turns: stage.max_turns,
                        capabilities: stage.capabilities.as_ref().map(to_requested_capabilities),
                        model: stage.model.clone(),
                        effort: stage.effort.clone(),
                        worktree: None,
                        output_schema: stage.output_schema.as_ref().map(json_to_serde),
                        acceptance: stage.acceptance.as_ref().map(json_to_serde),
                        agent: stage.agent.clone(),
                    };
                    let custom = this
                        .resolve_workflow_custom_agent(
                            &mut task,
                            pipeline_caps.as_ref(),
                            "Custom subagents are unavailable for this pipeline stage.",
                        )
                        .await?;
                    let (custom_agent, caps) = match custom {
                        Some((binding, narrowed_caps)) => (Some(binding), narrowed_caps),
                        None => (None, caps),
                    };
                    let identity = SubagentRunIdentity {
                        run_id: ctx.run_id.clone(),
                        group_id: group_id.clone(),
                        child_id: this.allocate_id("child"),
                    };
                    let stage_signal = ctx.signal.child_token();
                    let stop_signal = stage_signal.clone();
                    let implicit = task.role == SubagentRole::Implementer && stage.capabilities.is_none();
                    let lane_workspace =
                        ctx.lane_worktree_owner_run_id.as_ref().map(|_| WorkflowExternalLaneWorkspace {
                            workspace_root: ctx.effective_workspace_root.clone(),
                            summary: ctx.lane_worktree_summary.clone(),
                        });
                    let prepared = this
                        .hooks
                        .prepare_run(WorkflowPrepareRunInput {
                            identity: identity.clone(),
                            task: task.clone(),
                            requested_capabilities: caps,
                            context_mode,
                            context_revision: context_revision.clone(),
                            deadline_ms,
                            signal: stage_signal.clone(),
                            stop: Arc::new(move |_| stop_signal.cancel()),
                            implicit_implementer_write: implicit,
                            implicit_implementer_shell: implicit,
                            workflow_meta: ctx.workflow_meta.clone(),
                            external_lane_workspace: lane_workspace.clone(),
                            custom_agent: custom_agent.clone(),
                        })
                        .await?;
                    this.bind_custom_agent(&identity.run_id, custom_agent.as_ref());
                    let Some(authority) = prepared.authority.clone() else {
                        prepared.abort("Pipeline stage authority was not minted.").await;
                        return Err("Pipeline stage authority was not minted.".to_owned());
                    };
                    prepared_by_run
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(identity.run_id.clone(), prepared.clone());
                    let workspace_root = if lane_workspace.is_some() {
                        ctx.effective_workspace_root.clone()
                    } else {
                        prepared.workspace_root.clone().unwrap_or_else(|| this.input.workspace_root.clone())
                    };
                    let tool_names = logical_tool_ceiling(&authority);
                    let rollback_prepared = prepared.clone();
                    let rollback_map = Arc::clone(&prepared_by_run);
                    let rollback_run = identity.run_id.clone();
                    let exec_this = Arc::clone(&this);
                    let meta = ctx.workflow_meta.clone();
                    let exec_authority = authority.clone();
                    Ok(PreparedWorkflowStageExecution {
                        run_id: identity.run_id.clone(),
                        authority,
                        tool_names,
                        rollback_pre_launch: Some(Box::new(move || {
                            Box::pin(async move {
                                rollback_map
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .remove(&rollback_run);
                                rollback_prepared.abort("Pipeline stage pre-launch rollback.").await;
                            })
                        })),
                        execute: Box::new(move |lease: CancellationToken| {
                            Box::pin(async move {
                                let run_signal = CancellationToken::new();
                                let forward = run_signal.clone();
                                let (a, b) = (stage_signal.clone(), lease.clone());
                                let link = tokio::spawn(async move {
                                    tokio::select! {
                                        () = a.cancelled() => forward.cancel(),
                                        () = b.cancelled() => forward.cancel(),
                                    }
                                });
                                let (result, usage) = exec_this
                                    .execute_child(
                                        identity,
                                        task,
                                        exec_authority,
                                        workspace_root,
                                        deadline_ms,
                                        run_signal,
                                        &prepared,
                                        allow_acceptance,
                                        context_mode,
                                        context_revision,
                                        meta,
                                    )
                                    .await;
                                link.abort();
                                Ok(WorkflowStageExecOutput {
                                    result: workflow_stage_result_from_task_result(&result),
                                    usage: Some(usage),
                                })
                            })
                                as BoxFuture<'static, Result<WorkflowStageExecOutput, String>>
                        }),
                    })
                }) as BoxFuture<'static, Result<PreparedWorkflowStageExecution, String>>
            })
        };

        let on_stage_settled: OnStageSettledFn = {
            let this = Arc::clone(self);
            let prepared_by_run = Arc::clone(&prepared_by_run);
            let journal = Arc::clone(journal);
            let pipeline = pipeline.clone();
            let definition_digest = definition_digest.to_owned();
            let base = base_git_head_sha.clone();
            track(&pending_callbacks, move |rec: crate::workflow::lanes_executor::SettledStageRecord| {
                let this = Arc::clone(&this);
                let prepared =
                    prepared_by_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&rec.run_id);
                let journal = Arc::clone(&journal);
                let pipeline = pipeline.clone();
                let definition_digest = definition_digest.clone();
                let base = base.clone();
                Box::pin(async move {
                    if let Some(prepared) = prepared {
                        if let Some(update) = prepared.update_workflow_progress.as_ref() {
                            update(WorkflowProgressUpdate {
                                workflow_meta: rec.workflow_meta.clone(),
                                milestone: rec.milestone,
                                worktree_summary: rec.worktree_summary.clone(),
                            });
                        }
                        let _ = prepared.complete(&task_result_from_stage_result(&rec.result)).await;
                    }
                    if this.input.workflow_store.is_none() {
                        return;
                    }
                    let Some(lane) = pipeline.lanes.iter().find(|l| l.lane_id == rec.lane_id) else {
                        return;
                    };
                    let Some(stage) = lane.stages.iter().find(|s| s.key == rec.stage_key) else {
                        return;
                    };
                    let caps = effective_workflow_stage_capabilities(
                        &stage.role,
                        pipeline.capabilities.as_ref(),
                        stage.capabilities.as_ref(),
                    );
                    let (acceptance_required, acceptance_outcome) = acceptance_outcome(Some(&rec.result));
                    let entry = WorkflowStepJournalEntryV2 {
                        step_key: stage.key.clone(),
                        lane_id: lane.lane_id.clone(),
                        stage_index: rec.stage_index,
                        role: stage.role.clone(),
                        fingerprint: pipeline_stage_fingerprint(
                            &definition_digest,
                            &lane.lane_id,
                            lane.isolation,
                            &stage.key,
                            &stage.role,
                            &stage.task,
                            stage.agent.as_deref(),
                            stage.handoff.as_str(),
                            base.as_deref(),
                        ),
                        outcome: if rec.milestone == "stage_completed" {
                            WorkflowStepOutcomeV2::Completed
                        } else if rec.result.status == "interrupted" {
                            WorkflowStepOutcomeV2::Interrupted
                        } else {
                            WorkflowStepOutcomeV2::Failed
                        },
                        acceptance_outcome,
                        acceptance_required,
                        required_capabilities: step_capabilities(&caps),
                        base_git_head_sha: base.clone(),
                        worktree_head_sha: None,
                        run_id: Some(rec.run_id.clone()),
                        replay_summary: sanitize_workflow_replay_summary(Some(&rec.result.summary))
                            .filter(|s| !s.is_empty()),
                        replay_structured_output_json: rec
                            .result
                            .structured_output
                            .as_ref()
                            .and_then(|v| sanitize_workflow_replay_structured_json(Some(v))),
                        recorded_at: this.now(),
                    };
                    journal.set_step(format!("{}::{}", lane.lane_id, stage.key), entry).await;
                    journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;
                })
            })
        };

        let on_stage_reused: OnStageReusedFn = {
            let this = Arc::clone(self);
            let journal = Arc::clone(journal);
            let group_id = group_id.to_owned();
            let pipeline = pipeline.clone();
            track(&pending_callbacks, move |rec: crate::workflow::lanes_executor::ReusedStageRecord| {
                let this = Arc::clone(&this);
                let journal = Arc::clone(&journal);
                let group_id = group_id.clone();
                let stage = pipeline
                    .lanes
                    .iter()
                    .find(|l| l.lane_id == rec.lane_id)
                    .and_then(|l| l.stages.iter().find(|s| s.key == rec.stage_key))
                    .cloned();
                Box::pin(async move {
                    let Some(stage) = stage else {
                        return;
                    };
                    this.hooks
                        .persist_reused_workflow_stage(WorkflowStagePersistRecord {
                            run_id: rec.run_id.clone(),
                            group_id,
                            child_id: this.allocate_id("child"),
                            role: stage.role.clone(),
                            label: stage.label.clone(),
                            task_preview: safe_task_preview(&stage.task, &stage.label),
                            activity: format!("Reused verified stage \"{}\"", stage.key),
                            workflow_meta: rec.workflow_meta.clone(),
                        })
                        .await;
                    let mut entry = rec.reused_entry.clone();
                    entry.lane_id = rec.lane_id.clone();
                    entry.step_key = stage.key.clone();
                    entry.stage_index = rec.stage_index;
                    entry.run_id = Some(rec.run_id.clone());
                    journal.set_step(format!("{}::{}", rec.lane_id, stage.key), entry).await;
                    journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;
                })
            })
        };

        let on_stage_skipped: OnStageSkippedFn = {
            let this = Arc::clone(self);
            let group_id = group_id.to_owned();
            let pipeline = pipeline.clone();
            track(&pending_callbacks, move |rec: crate::workflow::lanes_executor::SkippedStageRecord| {
                let this = Arc::clone(&this);
                let group_id = group_id.clone();
                let stage = pipeline
                    .lanes
                    .iter()
                    .find(|l| l.lane_id == rec.lane_id)
                    .and_then(|l| l.stages.iter().find(|s| s.key == rec.stage_key))
                    .cloned();
                Box::pin(async move {
                    let Some(stage) = stage else {
                        return;
                    };
                    let activity: String = sanitize_workflow_handoff_text(&format!("Skipped: {}", rec.skip_reason))
                        .split(['\r', '\n'])
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(160)
                        .collect();
                    this.hooks
                        .persist_skipped_workflow_stage(WorkflowStagePersistRecord {
                            run_id: rec.run_id.clone(),
                            group_id,
                            child_id: this.allocate_id("child"),
                            role: stage.role.clone(),
                            label: stage.label.clone(),
                            task_preview: safe_task_preview(&stage.task, &stage.label),
                            activity,
                            workflow_meta: rec.workflow_meta.clone(),
                        })
                        .await;
                })
            })
        };

        let on_lane_worktree_finalized: OnLaneWorktreeFinalizedFn = {
            let this = Arc::clone(self);
            let inner = track(&pending_callbacks, move |(owner_run_id, summary): (String, SubagentWorktreeSummary)| {
                let this = Arc::clone(&this);
                Box::pin(async move { this.hooks.finalize_lane_worktree_summary(&owner_run_id, summary).await })
            });
            Arc::new(move |owner_run_id: String, _lane_id: String, summary: SubagentWorktreeSummary| {
                inner((owner_run_id, summary));
            })
        };

        let result = execute_workflow_lanes(WorkflowLanesExecutorInput {
            workflow_id: Some(workflow_id.to_owned()),
            chat_id: self.input.chat_id.clone(),
            workspace_root: self.input.workspace_root.clone(),
            pipeline: pipeline.clone(),
            ledger: Arc::clone(&ledger),
            max_hosted_concurrency: None,
            worktree_manager: self.input.worktree_manager.clone(),
            worktree_enabled: subagent_worktree_enabled(&self.input.env),
            prepare_stage,
            on_stage_skipped: Some(on_stage_skipped),
            on_stage_settled: Some(on_stage_settled),
            on_stage_reused: Some(on_stage_reused),
            on_lane_worktree_finalized: Some(on_lane_worktree_finalized),
            reused_steps,
            signal: signal.clone(),
        })
        .await;

        // The executor's callbacks are synchronous; their persistence work finishes here.
        loop {
            let handles: Vec<tokio::task::JoinHandle<()>> =
                pending_callbacks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).drain(..).collect();
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                drop(handle.await);
            }
        }

        let snapshot = &result.budget_snapshot;
        self.charge_tree_usage(
            snapshot.launched,
            &SubagentTreeUsageDeltaV2 {
                tokens: snapshot.tokens,
                tool_calls: snapshot.tool_calls,
                output_chars: snapshot.output_chars,
                turns: snapshot.turns,
                network_operations: snapshot.network_operations,
            },
            result.budget_exhausted,
        );

        // Abort any stage that was prepared but never settled.
        let leftovers: Vec<WorkflowPreparedRun> =
            prepared_by_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner).drain().map(|(_, p)| p).collect();
        for prepared in leftovers {
            prepared.abort("Pipeline ended before stage settled.").await;
        }

        if self.input.workflow_store.is_some() {
            let finished_at = self.now();
            for lane in &result.lanes {
                let lane_spec = pipeline.lanes.iter().find(|l| l.lane_id == lane.lane_id);
                for rec in &lane.stages {
                    let key = format!("{}::{}", lane.lane_id, rec.stage_key);
                    if rec.reused || journal.has_step(&key).await {
                        continue;
                    }
                    let stage_spec = lane_spec.and_then(|l| l.stages.iter().find(|s| s.key == rec.stage_key));
                    let caps = effective_workflow_stage_capabilities(
                        &rec.role,
                        pipeline.capabilities.as_ref(),
                        stage_spec.and_then(|s| s.capabilities.as_ref()),
                    );
                    let (acceptance_required, acceptance_outcome) = acceptance_outcome(rec.result.as_ref());
                    let outcome = match rec.status {
                        WorkflowStageExecutionStatus::Completed => WorkflowStepOutcomeV2::Completed,
                        WorkflowStageExecutionStatus::Blocked => WorkflowStepOutcomeV2::Blocked,
                        WorkflowStageExecutionStatus::Failed => WorkflowStepOutcomeV2::Failed,
                        WorkflowStageExecutionStatus::Skipped => WorkflowStepOutcomeV2::Skipped,
                        WorkflowStageExecutionStatus::Interrupted => WorkflowStepOutcomeV2::Interrupted,
                    };
                    journal
                        .set_step(
                            key,
                            WorkflowStepJournalEntryV2 {
                                step_key: rec.stage_key.clone(),
                                lane_id: lane.lane_id.clone(),
                                stage_index: rec.stage_index,
                                role: rec.role.clone(),
                                fingerprint: pipeline_stage_fingerprint(
                                    definition_digest,
                                    &lane.lane_id,
                                    lane.isolation,
                                    &rec.stage_key,
                                    &rec.role,
                                    stage_spec.map_or(rec.label.as_str(), |s| s.task.as_str()),
                                    stage_spec.and_then(|s| s.agent.as_deref()),
                                    stage_spec.map_or("none", |s| s.handoff.as_str()),
                                    base_git_head_sha.as_deref(),
                                ),
                                outcome,
                                acceptance_outcome,
                                acceptance_required,
                                required_capabilities: step_capabilities(&caps),
                                base_git_head_sha: base_git_head_sha.clone(),
                                worktree_head_sha: rec.worktree_head_sha.clone(),
                                run_id: Some(rec.run_id.clone()),
                                replay_summary: rec
                                    .result
                                    .as_ref()
                                    .and_then(|r| sanitize_workflow_replay_summary(Some(&r.summary)))
                                    .filter(|s| !s.is_empty()),
                                replay_structured_output_json: rec
                                    .result
                                    .as_ref()
                                    .and_then(|r| r.structured_output.as_ref())
                                    .and_then(|v| sanitize_workflow_replay_structured_json(Some(v))),
                                recorded_at: finished_at,
                            },
                        )
                        .await;
                }
            }
            let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
            let final_state = if aborted {
                WorkflowRunStateV2::Stopped
            } else {
                match result.status {
                    "completed" => WorkflowRunStateV2::Completed,
                    "partial" => WorkflowRunStateV2::Partial,
                    "interrupted" => WorkflowRunStateV2::Interrupted,
                    _ => WorkflowRunStateV2::Failed,
                }
            };
            journal
                .upsert(
                    final_state,
                    Some(finished_at),
                    Some(!aborted && final_state == WorkflowRunStateV2::Interrupted),
                )
                .await;
        }
        Ok(format_workflow_pipeline_tool_result(&result))
    }

    /// One foreground workflow child: `runChild`, then the acceptance gate (TS stage `execute`).
    #[allow(clippy::too_many_arguments)]
    async fn execute_child(
        &self,
        identity: SubagentRunIdentity,
        task: SubagentTaskRequest,
        authority: SubagentAuthorityV2,
        workspace_root: PathBuf,
        deadline_ms: u64,
        signal: CancellationToken,
        prepared: &WorkflowPreparedRun,
        allow_acceptance: bool,
        context_mode: SubagentContextModeV2,
        context_revision: String,
        workflow_meta: SubagentWorkflowMetaV1,
    ) -> (SubagentTaskResult, WorkflowStageUsage) {
        let usage = Arc::new(WorkflowChildUsage::default());
        let mut deps = prepared.acceptance.clone();
        if !allow_acceptance {
            deps.gates_disabled = true;
        }
        let attestation_required = allow_acceptance
            && aiden_subagents::supervisor::acceptance_attestation_required(
                &deps,
                aiden_subagents::wire::SubagentExecutionModeV2::Foreground,
                &task,
                &authority,
            );
        let max_turns = task.max_turns.unwrap_or(MAX_SUBAGENT_CHILD_TURNS);
        let consume = prepared.consume_network_operation.clone();
        let counting_usage = Arc::clone(&usage);
        let consume_network_operation: Option<ConsumeNetworkOpFn> = Some(Arc::new(move |auth| {
            counting_usage.network_operations.fetch_add(1, Ordering::AcqRel);
            consume.as_ref().is_none_or(|c| c(auth))
        }));
        let custom_agent = self
            .custom_agents_by_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&identity.run_id);
        let raw = self
            .hooks
            .run_child(WorkflowChildRunInput {
                identity: identity.clone(),
                request: task.clone(),
                v2_authority: authority.clone(),
                workspace_root: workspace_root.clone(),
                permission: self.input.permission.clone(),
                deadline_ms,
                max_turns,
                signal: signal.clone(),
                acceptance_attestation_required: attestation_required,
                consume_network_operation,
                usage: Arc::clone(&usage),
                context_mode,
                context_revision,
                workflow_meta,
                custom_agent,
            })
            .await
            .unwrap_or_else(|_| {
                safe_result(
                    &task,
                    if signal.is_cancelled() { SubagentTaskStatus::Interrupted } else { SubagentTaskStatus::Failed },
                )
            });
        let gated = evaluate_supervisor_foreground_acceptance(
            deps,
            &identity,
            &task,
            &authority,
            raw,
            workspace_root.to_string_lossy().into_owned(),
            signal,
        )
        .await;
        (gated, usage.snapshot())
    }

    /// TS `validateWorkflow`: zero spawn, zero launches, zero budget debit.
    pub async fn validate_workflow(&self, request: &WorkflowScriptRequest) -> Result<String, WorkflowSupervisorError> {
        if self.input.bot
            || self.input.allow_workflow_scripts == Some(false)
            || !subagent_workflow_scripts_enabled(&self.input.env)
        {
            return Err(WorkflowSupervisorError::message(
                "Sandboxed scripted workflows are unavailable in this context.",
            ));
        }
        let validation = validate_workflow_script_request(
            request,
            Some(&self.input.workspace_root),
            self.input.workflow_trust_store.as_deref(),
            Some(self.hooks.has_workflow_host_command()),
        );
        let mut out = serde_json::json!({
            "valid": validation.valid,
            "source": validation.source,
            "resourceName": validation.resource_name,
            "digest": validation.digest,
            "usesChildCall": validation.uses_child_call,
            "usesHostCall": validation.uses_host_call,
            "hostAllowed": validation.host_allowed,
            "errorCode": validation.error_code,
        });
        if let Some(error) = validation.error.as_deref()
            && let Some(map) = out.as_object_mut()
        {
            map.insert("error".into(), sanitize_workflow_handoff_text(error).into());
        }
        Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
    }

    /// TS `runWorkflow`.
    #[allow(clippy::too_many_lines)]
    pub async fn run_workflow(
        self: &Arc<Self>,
        request: WorkflowScriptRequest,
        signal: Option<CancellationToken>,
        resume: WorkflowResumeOptions,
    ) -> Result<String, WorkflowSupervisorError> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(WorkflowSupervisorError::message("Parent generation cancelled."));
        }
        if self.input.bot
            || self.input.allow_workflow_scripts == Some(false)
            || !subagent_workflow_scripts_enabled(&self.input.env)
        {
            return Err(WorkflowSupervisorError::message(
                "Sandboxed scripted workflows are unavailable in this context.",
            ));
        }
        if self.hooks.pending_user_guidance() {
            return Ok(guidance_deferred("Workflow"));
        }
        if self.clock_expired() {
            return Err(WorkflowSupervisorError::message("Subagent reply clock has expired."));
        }
        if self.tree_budget_exhausted.load(Ordering::Acquire) {
            return Err(WorkflowSupervisorError::message(TREE_BUDGET_EXHAUSTED));
        }
        let workflow_launch_budget = self.input.launch_budget.unwrap_or(MAX_WORKFLOW_SCRIPT_CHILD_CALLS);
        let remaining_launches = workflow_launch_budget.saturating_sub(self.launches_used());
        if remaining_launches == 0 {
            return Err(WorkflowSupervisorError::Message(format!(
                "Subagent launch budget exceeded: {workflow_launch_budget} children are allowed per parent response."
            )));
        }
        let allow_structured_output =
            self.flag(self.input.allow_structured_output) && subagent_structured_output_enabled(&self.input.env);
        let allow_acceptance =
            self.flag(self.input.allow_acceptance_gates) && subagent_acceptance_gates_enabled(&self.input.env);
        let allow_custom_agents =
            self.flag(self.input.allow_custom_agents) && subagent_custom_agents_enabled(&self.input.env);

        let workflow_id = self.allocate_id("wf");
        let group_id = self.allocate_id("group");
        let started_at = self.clock_start();
        let base_git_head_sha = self.hooks.read_base_git_head_sha().await;
        let kind = if request.kind == WorkflowScriptRequestKind::Resource {
            WorkflowDescriptorKind::Resource
        } else {
            WorkflowDescriptorKind::Script
        };
        let live_resource_digest = match (request.kind, request.resource.as_deref()) {
            (WorkflowScriptRequestKind::Resource, Some(name)) => resolve_workflow_resource(
                name,
                Some(&self.input.workspace_root),
                self.input.workflow_trust_store.as_deref(),
            )
            .ok()
            .map(|r| r.digest().to_owned()),
            _ => None,
        };
        let (payload_json, definition_digest) = compute_canonical_workflow_payload_and_digest(
            kind,
            &to_canonical_workflow_script_input(&request),
            live_resource_digest.as_deref(),
        );
        let mut reuse_preparation: Option<PreparedWorkflowResumeV2> = None;
        let mut reused_steps = resume.reused_steps.clone();
        let mut resume_chain_depth = resume.resume_chain_depth.unwrap_or(0);
        if reused_steps.is_none()
            && let Some(reuse_from) = request.reuse_from.as_deref()
        {
            if self.input.workflow_store.is_none() {
                return Err(WorkflowSupervisorError::message("Workflow step reuse requires V2 workflow persistence."));
            }
            let prepared = self
                .prepare_reuse(
                    reuse_from,
                    WorkflowResumeMode::ReuseFrom,
                    None,
                    base_git_head_sha.clone(),
                    "Live workspace permission is \"none\"; cannot reuse workflow.",
                )
                .await
                .map_err(WorkflowSupervisorError::Message)?;
            reused_steps = Some(prepared.reused_steps.clone());
            resume_chain_depth = prepared.next_resume_chain_depth;
            reuse_preparation = Some(prepared);
        }
        let journal = Arc::new(WorkflowJournal {
            store: self.input.workflow_store.clone(),
            workflow_id: workflow_id.clone(),
            chat_id: self.input.chat_id.clone(),
            workspace_id: self.input.workspace_id.clone(),
            created_at: started_at,
            resumed_from: request.reuse_from.clone(),
            resume_chain_depth,
            descriptor: WorkflowLaunchDescriptorV2 {
                version: WORKFLOW_RECORD_VERSION_V2,
                kind,
                definition_digest: definition_digest.clone(),
                resource_name: request.resource.clone(),
                label: request.label.clone(),
                isolation: request.isolation,
                sanitized_payload_json: payload_json,
                reusable_authority: false,
            },
            steps: AsyncMutex::new(Vec::new()),
            now: Arc::clone(&self.input.now),
        });
        journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;

        let remaining = match self.remaining_tree_budget(started_at) {
            Ok(r) => r,
            Err(e) => {
                journal.upsert(WorkflowRunStateV2::Failed, Some(self.now()), Some(false)).await;
                if let Some(p) = reuse_preparation {
                    p.release_claim().await;
                }
                return Err(WorkflowSupervisorError::Message(e));
            }
        };
        let fresh = aiden_subagents::forked_context::create_fresh_subagent_context(
            &self.input.chat_id,
            &self.input.generation_id,
        )
        .map_err(WorkflowSupervisorError::Message)?;
        let max_child_calls = remaining_launches.min(MAX_WORKFLOW_SCRIPT_CHILD_CALLS);
        let ledger = Arc::new(
            SubagentTreeBudgetLedgerV2::new(
                SubagentTreeBudgetLimitsV2 {
                    max_launches: u32::try_from(max_child_calls).unwrap_or(32),
                    max_active: 4,
                    max_queued: u32::try_from(max_child_calls.clamp(MAX_WORKFLOW_SCRIPT_CHILD_CALLS, 64)).unwrap_or(64),
                    ..remaining
                },
                Some(Arc::clone(&self.input.now)),
            )
            .map_err(WorkflowSupervisorError::Message)?,
        );
        // TS `new SubagentTreeSchedulerV2(ledger, { local: 1, hosted: 2 })`; a workflow stop
        // (guidance, budget, parent) cancels it (TS `scheduler.cancel(reason)`).
        let scheduler =
            SubagentTreeSchedulerV2::new(Arc::clone(&ledger), 2, 1).map_err(WorkflowSupervisorError::Message)?;
        // TS `const treeRootId = this.allocateSafePrefixedId("tree")` (the ledger's tree root).
        let tree_root_id: Arc<str> = Arc::from(self.allocate_id("tree"));
        let workflow_stop = CancellationToken::new();
        let scheduler_stop = {
            let scheduler = Arc::clone(&scheduler);
            let stop = workflow_stop.clone();
            tokio::spawn(async move {
                stop.cancelled().await;
                scheduler.cancel(Some("Workflow cancelled."));
            })
        };
        let combined = workflow_stop.clone();
        let parent_link = signal.clone().map(|parent| {
            let combined = combined.clone();
            tokio::spawn(async move {
                parent.cancelled().await;
                combined.cancel();
            })
        });
        let budget_exceeded = Arc::new(AtomicBool::new(false));
        let used_lane_worktree = Arc::new(AtomicBool::new(false));
        let deadline_ms =
            self.child_deadline_ms.min(u64::try_from(remaining.max_wall_time_ms).unwrap_or(self.child_deadline_ms));

        let outcome: Result<String, WorkflowSupervisorError> = async {
            let mut lane_worktree: Option<(String, crate::workflow::lanes_executor::AllocatedLaneWorktree)> = None;
            let mut effective_isolation = SubagentWorkflowIsolation::Shared;
            if request.isolation == SubagentWorkflowIsolation::LaneWorktree {
                if !subagent_worktree_enabled(&self.input.env) {
                    return Err(WorkflowSupervisorError::message(
                        "Workflow requested \"lane-worktree\" isolation while worktree isolation is disabled.",
                    ));
                }
                if let Some(manager) = self.input.worktree_manager.as_ref()
                    && manager.is_git_repository(&self.input.workspace_root).await
                {
                    let owner_run_id = self.allocate_id("run");
                    let allocated = manager
                        .allocate_for_run(&owner_run_id, &self.input.chat_id, &self.input.workspace_root)
                        .await
                        .map_err(WorkflowSupervisorError::Message)?;
                    lane_worktree = Some((owner_run_id, allocated));
                    effective_isolation = SubagentWorkflowIsolation::LaneWorktree;
                }
            }
            let lane_workspace = lane_worktree.as_ref().map(|(_, w)| WorkflowExternalLaneWorkspace {
                workspace_root: w.worktree_root.clone(),
                summary: Some(w.summary.clone()),
            });

            let run_host_command: Option<BrokerHostCommandFn> = self.hooks.has_workflow_host_command().then(|| {
                let this = Arc::clone(self);
                let ledger = Arc::clone(&ledger);
                let workflow_stop = workflow_stop.clone();
                let budget_exceeded = Arc::clone(&budget_exceeded);
                let used_lane_worktree = Arc::clone(&used_lane_worktree);
                let lane_workspace = lane_workspace.clone();
                Arc::new(
                    move |workflow_id: String,
                          resource_name: String,
                          key: String,
                          command: String,
                          timeout_ms: u64,
                          host_signal: CancellationToken| {
                        let this = Arc::clone(&this);
                        let ledger = Arc::clone(&ledger);
                        let workflow_stop = workflow_stop.clone();
                        let budget_exceeded = Arc::clone(&budget_exceeded);
                        let used_lane_worktree = Arc::clone(&used_lane_worktree);
                        let lane_workspace = lane_workspace.clone();
                        Box::pin(async move {
                            if let (Some(lane), Some(manager)) =
                                (lane_workspace.as_ref(), this.input.worktree_manager.as_ref())
                            {
                                manager.validate_allocated_worktree(&lane.workspace_root).await?;
                                used_lane_worktree.store(true, Ordering::Release);
                            }
                            let result = this
                                .hooks
                                .run_workflow_host_command(WorkflowHostCommandInput {
                                    workflow_id,
                                    resource_name,
                                    key,
                                    command,
                                    timeout_ms,
                                    signal: host_signal,
                                    external_lane_workspace: lane_workspace,
                                })
                                .await?;
                            if let Err(e) = ledger.consume_usage(SubagentTreeUsageDeltaV2 {
                                tokens: 0,
                                tool_calls: 1,
                                output_chars: (result.stdout.len() + result.stderr.len()) as u64,
                                turns: 0,
                                network_operations: 0,
                            }) {
                                budget_exceeded.store(true, Ordering::Release);
                                workflow_stop.cancel();
                                return Err(e);
                            }
                            Ok(result)
                        }) as BoxFuture<'static, Result<WorkflowHostCommandResult, String>>
                    },
                ) as BrokerHostCommandFn
            });

            let run_child_call: BrokerChildCallFn = {
                let this = Arc::clone(self);
                let ledger = Arc::clone(&ledger);
                let scheduler = Arc::clone(&scheduler);
                let tree_root_id = Arc::clone(&tree_root_id);
                let journal = Arc::clone(&journal);
                let reused_steps = Arc::new(reused_steps.unwrap_or_default());
                let group_id = group_id.clone();
                let workflow_label = request.label.clone();
                let root_caps = request.capabilities.clone();
                let isolation = request.isolation;
                let definition_digest = definition_digest.clone();
                let base = base_git_head_sha.clone();
                let workflow_stop = workflow_stop.clone();
                let budget_exceeded = Arc::clone(&budget_exceeded);
                let used_lane_worktree = Arc::clone(&used_lane_worktree);
                let lane_workspace = lane_workspace.clone();
                let lane_owner = lane_worktree.as_ref().map(|(id, _)| id.clone());
                let context_revision = fresh.revision_hash.clone();
                let context_mode = fresh.mode;
                Arc::new(
                    move |wf_id: String,
                          call_index: usize,
                          call: ValidatedWorkflowChildCall,
                          call_signal: CancellationToken| {
                        let this = Arc::clone(&this);
                        let ledger = Arc::clone(&ledger);
                        let scheduler = Arc::clone(&scheduler);
                        let tree_root_id = Arc::clone(&tree_root_id);
                        let journal = Arc::clone(&journal);
                        let reused_steps = Arc::clone(&reused_steps);
                        let group_id = group_id.clone();
                        let workflow_label = workflow_label.clone();
                        let root_caps = root_caps.clone();
                        let definition_digest = definition_digest.clone();
                        let base = base.clone();
                        let workflow_stop = workflow_stop.clone();
                        let budget_exceeded = Arc::clone(&budget_exceeded);
                        let used_lane_worktree = Arc::clone(&used_lane_worktree);
                        let lane_workspace = lane_workspace.clone();
                        let lane_owner = lane_owner.clone();
                        let context_revision = context_revision.clone();
                        Box::pin(async move {
                            this.run_script_child(ScriptChildInput {
                                workflow_id: wf_id,
                                workflow_label,
                                call_index,
                                call,
                                call_signal,
                                ledger,
                                scheduler,
                                tree_root_id,
                                journal,
                                reused_steps,
                                group_id,
                                root_caps,
                                isolation,
                                effective_isolation,
                                definition_digest,
                                base_git_head_sha: base,
                                workflow_stop,
                                budget_exceeded,
                                used_lane_worktree,
                                lane_workspace,
                                lane_owner,
                                deadline_ms,
                                allow_acceptance,
                                context_mode,
                                context_revision,
                            })
                            .await
                        }) as BoxFuture<'static, Result<(String, WorkflowStageResult), String>>
                    },
                )
            };

            let execution = execute_workflow_script(ExecuteWorkflowScriptInput {
                workflow_id: Some(workflow_id.clone()),
                request: request.clone(),
                workspace_root: Some(self.input.workspace_root.clone()),
                trust_store: self.input.workflow_trust_store.clone(),
                allow_structured_output,
                allow_acceptance_gates: allow_acceptance,
                allow_custom_agents,
                max_child_calls: Some(max_child_calls),
                cpu_timeout_ms: None,
                wall_timeout_ms: Some(u64::try_from(remaining.max_wall_time_ms).unwrap_or(u64::MAX)),
                launch_process: self.input.launch_workflow_script_process.clone(),
                process_registry: self.input.workflow_process_registry.clone(),
                signal: Some(workflow_stop.clone()),
                run_child_call,
                run_host_command,
            })
            .await;

            // Lane worktree: roll back an unused allocation, finalize a used one once.
            if let (Some((owner, _)), Some(manager)) = (lane_worktree.as_ref(), self.input.worktree_manager.as_ref()) {
                if used_lane_worktree.load(Ordering::Acquire) {
                    if let Ok(summary) = manager.finalize_worktree(owner).await {
                        self.hooks.finalize_lane_worktree_summary(owner, summary).await;
                    }
                } else {
                    let _ = manager.rollback_pre_launch(owner).await;
                }
            }
            let execution = execution.map_err(|e| WorkflowSupervisorError::Message(e.message))?;
            if self.input.workflow_store.is_some() {
                let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
                let final_state = if aborted {
                    WorkflowRunStateV2::Stopped
                } else {
                    match execution.status {
                        "completed" => WorkflowRunStateV2::Completed,
                        "interrupted" => WorkflowRunStateV2::Interrupted,
                        _ => WorkflowRunStateV2::Failed,
                    }
                };
                journal
                    .upsert(
                        final_state,
                        Some(self.now()),
                        Some(!aborted && final_state == WorkflowRunStateV2::Interrupted),
                    )
                    .await;
            }
            Ok(format_workflow_script_tool_result(&execution))
        }
        .await;

        if outcome.is_err() {
            let aborted = signal.as_ref().is_some_and(CancellationToken::is_cancelled);
            journal
                .upsert(
                    if aborted { WorkflowRunStateV2::Stopped } else { WorkflowRunStateV2::Failed },
                    Some(self.now()),
                    Some(false),
                )
                .await;
        }
        if let Some(prepared) = reuse_preparation {
            prepared.release_claim().await;
        }
        if let Some(link) = parent_link {
            link.abort();
        }
        scheduler_stop.abort();
        let snapshot = ledger.snapshot();
        self.charge_tree_usage(
            snapshot.launched,
            &SubagentTreeUsageDeltaV2 {
                tokens: snapshot.tokens,
                tool_calls: snapshot.tool_calls,
                output_chars: snapshot.output_chars,
                turns: snapshot.turns,
                network_operations: snapshot.network_operations,
            },
            budget_exceeded.load(Ordering::Acquire),
        );
        outcome
    }

    /// TS `runWorkflow` → `runChildCall` for one `runs.run(...)`.
    #[allow(clippy::too_many_lines)]
    async fn run_script_child(
        self: Arc<Self>,
        input: ScriptChildInput,
    ) -> Result<(String, WorkflowStageResult), String> {
        let ScriptChildInput {
            workflow_id,
            workflow_label,
            call_index,
            call,
            call_signal,
            ledger,
            scheduler,
            tree_root_id,
            journal,
            reused_steps,
            group_id,
            root_caps,
            isolation,
            effective_isolation,
            definition_digest,
            base_git_head_sha,
            workflow_stop,
            budget_exceeded,
            used_lane_worktree,
            lane_workspace,
            lane_owner,
            deadline_ms,
            allow_acceptance,
            context_mode,
            context_revision,
        } = input;
        if let (Some(lane), Some(manager)) = (lane_workspace.as_ref(), self.input.worktree_manager.as_ref())
            && used_lane_worktree.load(Ordering::Acquire)
        {
            manager.validate_allocated_worktree(&lane.workspace_root).await?;
        }
        let step_stage_index = call_index.min(MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE - 1);
        let fingerprint = compute_workflow_step_fingerprint(
            &definition_digest,
            Some("script"),
            &call.key,
            &serde_json::json!({
                "role": call.role,
                "task": call.task,
                "agent": call.agent,
                "isolation": isolation_str(isolation),
            }),
            base_git_head_sha.as_deref(),
        );
        if let Some(reused) = reused_steps.get(&format!("script::{}", call.key))
            && reused.fingerprint == fingerprint
        {
            let identity = self.allocate_identity(&group_id);
            let structured = reused
                .replay_structured_output_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
            let reused_result = WorkflowStageResult {
                role: call.role.clone(),
                label: call.label.clone(),
                status: "completed".to_owned(),
                summary: reused.replay_summary.clone().unwrap_or_default(),
                warning: None,
                structured_output_status: None,
                structured_output: structured,
                acceptance_status: (reused.acceptance_outcome == WorkflowStepAcceptanceOutcomeV2::Passed)
                    .then(|| "accepted".to_owned()),
                acceptance_blockers: Vec::new(),
            };
            let meta = SubagentWorkflowMetaV1 {
                workflow_id: workflow_id.clone(),
                workflow_label: workflow_label.clone(),
                lane_id: "script".to_owned(),
                lane_label: Some(workflow_label.clone().unwrap_or_else(|| "Workflow".to_owned())),
                lane_index: 0,
                stage_key: call.key.clone(),
                stage_index: u32::try_from(step_stage_index).unwrap_or(0),
                stage_count: u32::try_from(step_stage_index + 1).unwrap_or(1),
                lane_status: SubagentWorkflowLaneStatus::Completed,
                blocked_by_stage_key: None,
                skip_reason: None,
                isolation: Some(effective_isolation),
            };
            self.hooks
                .persist_reused_workflow_stage(WorkflowStagePersistRecord {
                    run_id: identity.run_id.clone(),
                    group_id: group_id.clone(),
                    child_id: identity.child_id.clone(),
                    role: call.role.clone(),
                    label: call.label.clone(),
                    task_preview: safe_task_preview(&call.task, &call.label),
                    activity: format!("Reused verified stage \"{}\"", call.key),
                    workflow_meta: meta,
                })
                .await;
            let mut entry = reused.clone();
            entry.lane_id = "script".to_owned();
            entry.step_key = call.key.clone();
            entry.stage_index = step_stage_index;
            entry.run_id = Some(identity.run_id.clone());
            journal.set_step(format!("script::{}", call.key), entry).await;
            journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;
            return Ok((identity.run_id, reused_result));
        }

        let mut task = SubagentTaskRequest {
            previous_run_id: None,
            role: parse_role(&call.role),
            label: call.label.clone(),
            task: call.task.clone(),
            max_turns: call.max_turns,
            capabilities: (!call.capabilities_omitted).then(|| to_requested_capabilities(&call.capabilities)),
            model: call.model.clone(),
            effort: call.effort.clone(),
            worktree: None,
            output_schema: call.output_schema.clone(),
            acceptance: call.acceptance.clone(),
            agent: call.agent.clone(),
        };
        let caps = effective_workflow_stage_capabilities(
            &call.role,
            root_caps.as_ref(),
            (!call.capabilities_omitted).then_some(&call.capabilities),
        );
        let (custom_agent, caps) = match self
            .resolve_workflow_custom_agent(
                &mut task,
                root_caps.as_ref(),
                "Custom subagents are unavailable for this workflow.",
            )
            .await?
        {
            Some((binding, narrowed_caps)) => (Some(binding), narrowed_caps),
            None => (None, caps),
        };
        let identity = SubagentRunIdentity {
            run_id: match (call_index, lane_owner.as_ref()) {
                (0, Some(owner)) => owner.clone(),
                _ => self.allocate_id("run"),
            },
            group_id: group_id.clone(),
            child_id: self.allocate_id("child"),
        };
        let lane_index = call_index / MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE;
        let stage_index = call_index % MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE;
        let running_meta = SubagentWorkflowMetaV1 {
            workflow_id: workflow_id.clone(),
            workflow_label: workflow_label.clone(),
            lane_id: if lane_index == 0 { "script".to_owned() } else { format!("script-{}", lane_index + 1) },
            lane_label: None,
            lane_index: u32::try_from(lane_index).unwrap_or(0),
            stage_key: call.key.clone(),
            stage_index: u32::try_from(stage_index).unwrap_or(0),
            stage_count: u32::try_from(stage_index + 1).unwrap_or(1),
            lane_status: SubagentWorkflowLaneStatus::Running,
            blocked_by_stage_key: None,
            skip_reason: None,
            isolation: Some(effective_isolation),
        };
        // Implicit implementer graceful degradation when capabilities were omitted (#252-3).
        let implicit = task.role == SubagentRole::Implementer && call.capabilities_omitted && root_caps.is_none();
        let child_signal = call_signal.child_token();
        let stop_signal = child_signal.clone();
        let prepared = self
            .hooks
            .prepare_run(WorkflowPrepareRunInput {
                identity: identity.clone(),
                task: task.clone(),
                requested_capabilities: caps.clone(),
                context_mode,
                context_revision: context_revision.clone(),
                deadline_ms,
                signal: child_signal.clone(),
                stop: Arc::new(move |_| stop_signal.cancel()),
                implicit_implementer_write: implicit,
                implicit_implementer_shell: implicit,
                workflow_meta: running_meta.clone(),
                external_lane_workspace: lane_workspace.clone(),
                custom_agent: custom_agent.clone(),
            })
            .await?;
        self.bind_custom_agent(&identity.run_id, custom_agent.as_ref());
        let Some(authority) = prepared.authority.clone() else {
            prepared.abort("Workflow child authority was not minted.").await;
            return Err("Workflow child authority was not minted.".to_owned());
        };
        if task.role != SubagentRole::Implementer
            && (authority.capabilities.workspace_write || authority.capabilities.shell)
        {
            let message = format!(
                "Non-implementer workflow child \"{}\" ({}) cannot receive workspaceWrite or shell authority.",
                call.key,
                task.role.as_str()
            );
            prepared.abort(&message).await;
            return Err(message);
        }
        let workspace_root = lane_workspace
            .as_ref()
            .map(|l| l.workspace_root.clone())
            .or_else(|| prepared.workspace_root.clone())
            .unwrap_or_else(|| self.input.workspace_root.clone());
        if lane_workspace.is_some() {
            used_lane_worktree.store(true, Ordering::Release);
        }

        // TS `createSubagentTreeRootV2` + `createSubagentTreeDescendantV2` for the call.
        let tool_names = logical_tool_ceiling(&authority);
        let tree_node = match crate::workflow::lanes_executor::workflow_stage_tree_node(
            &tree_root_id,
            &authority,
            &identity.run_id,
            &tool_names,
            self.input.context_window,
        ) {
            Ok(node) => node,
            Err(e) => {
                prepared.abort(&e).await;
                return Err(e);
            }
        };
        // TS `scheduler.run([{ node, deployment, cancelledResult, execute }])`: the launch is
        // reserved atomically, then dispatched under the hosted/local slot limits.
        let admission = match scheduler.admit(vec![(tree_node, SubagentDeploymentLane::Hosted)]) {
            Ok(mut admissions) => admissions.remove(0),
            Err(e) => {
                prepared.abort(&e).await;
                return Err(e);
            }
        };
        let guard = tokio::select! {
            biased;
            () = child_signal.cancelled() => None,
            guard = admission.dispatched() => guard,
        };
        let settled_result = if let Some(guard) = guard {
            let run_signal = child_signal.child_token();
            let lease_link = {
                let lease_signal = guard.lease.signal.clone();
                let run_signal = run_signal.clone();
                tokio::spawn(async move {
                    lease_signal.cancelled().await;
                    run_signal.cancel();
                })
            };
            let (result, usage) = self
                .execute_child(
                    identity.clone(),
                    task.clone(),
                    authority,
                    workspace_root,
                    deadline_ms,
                    run_signal,
                    &prepared,
                    allow_acceptance,
                    context_mode,
                    context_revision,
                    running_meta.clone(),
                )
                .await;
            lease_link.abort();
            // Dropping the guard settles the run and frees its slot (TS `execute` resolving).
            drop(guard);
            match ledger.consume_usage(SubagentTreeUsageDeltaV2 {
                tokens: usage.tokens,
                tool_calls: usage.tool_calls,
                output_chars: usage.output_chars,
                turns: usage.turns,
                network_operations: usage.network_operations,
            }) {
                Ok(()) => (result, false),
                Err(e) => {
                    budget_exceeded.store(true, Ordering::Release);
                    workflow_stop.cancel();
                    let mut failed = result;
                    failed.status = SubagentTaskStatus::Failed;
                    failed.warning = Some(e);
                    (failed, true)
                }
            }
        } else {
            // TS `cancelledResult`: stopped before the scheduler dispatched it.
            (safe_result(&task, SubagentTaskStatus::Interrupted), false)
        };
        let (settled, stage_budget_failed) = settled_result;
        let completed = !stage_budget_failed && settled.status == SubagentTaskStatus::Completed;
        if let Some(update) = prepared.update_workflow_progress.as_ref() {
            let mut meta = running_meta.clone();
            meta.lane_status =
                if completed { SubagentWorkflowLaneStatus::Completed } else { SubagentWorkflowLaneStatus::Failed };
            update(WorkflowProgressUpdate {
                workflow_meta: meta,
                milestone: if completed { "stage_completed" } else { "lane_blocked" },
                worktree_summary: lane_workspace.as_ref().and_then(|l| l.summary.clone()),
            });
        }
        let _ = prepared.complete(&settled).await;
        let stage_result = workflow_stage_result_from_task_result(&settled);
        if self.input.workflow_store.is_some() {
            let worktree_head_sha = match lane_workspace.as_ref() {
                Some(lane) if effective_isolation == SubagentWorkflowIsolation::LaneWorktree => {
                    read_git_head_sha(&lane.workspace_root).await
                }
                _ => None,
            };
            let (acceptance_required, acceptance_outcome) = acceptance_outcome(Some(&stage_result));
            let caps = effective_workflow_stage_capabilities(
                &call.role,
                root_caps.as_ref(),
                (!call.capabilities_omitted).then_some(&call.capabilities),
            );
            journal
                .set_step(
                    format!("script::{}", call.key),
                    WorkflowStepJournalEntryV2 {
                        step_key: call.key.clone(),
                        lane_id: "script".to_owned(),
                        stage_index: step_stage_index,
                        role: call.role.clone(),
                        fingerprint,
                        outcome: if completed {
                            WorkflowStepOutcomeV2::Completed
                        } else if settled.status == SubagentTaskStatus::Interrupted {
                            WorkflowStepOutcomeV2::Interrupted
                        } else {
                            WorkflowStepOutcomeV2::Failed
                        },
                        acceptance_outcome,
                        acceptance_required,
                        required_capabilities: step_capabilities(&caps),
                        base_git_head_sha: base_git_head_sha.clone(),
                        worktree_head_sha,
                        run_id: Some(identity.run_id.clone()),
                        replay_summary: sanitize_workflow_replay_summary(Some(&stage_result.summary))
                            .filter(|s| !s.is_empty()),
                        replay_structured_output_json: stage_result
                            .structured_output
                            .as_ref()
                            .and_then(|v| sanitize_workflow_replay_structured_json(Some(v))),
                        recorded_at: self.now(),
                    },
                )
                .await;
            journal.upsert(WorkflowRunStateV2::Running, None, Some(true)).await;
        }
        Ok((identity.run_id, stage_result))
    }
}

type PendingCallbacks = Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>;

/// Adapts an async callback to the executor's synchronous callback slot; the spawned work is
/// joined before the workflow's final journal write.
fn track<R, F, Fut>(pending: &PendingCallbacks, f: F) -> Arc<dyn Fn(R) + Send + Sync>
where
    R: Send + 'static,
    F: Fn(R) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let pending = Arc::clone(pending);
    Arc::new(move |r| {
        let handle = tokio::spawn(f(r));
        pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(handle);
    })
}

struct ScriptChildInput {
    workflow_id: String,
    workflow_label: Option<String>,
    call_index: usize,
    call: ValidatedWorkflowChildCall,
    call_signal: CancellationToken,
    ledger: Arc<SubagentTreeBudgetLedgerV2>,
    /// TS the workflow's one `SubagentTreeSchedulerV2`.
    scheduler: Arc<SubagentTreeSchedulerV2>,
    /// TS `ledger.treeRootId`.
    tree_root_id: Arc<str>,
    journal: Arc<WorkflowJournal>,
    reused_steps: Arc<HashMap<String, WorkflowStepJournalEntryV2>>,
    group_id: String,
    root_caps: Option<WorkflowRequestedCapabilities>,
    isolation: SubagentWorkflowIsolation,
    effective_isolation: SubagentWorkflowIsolation,
    definition_digest: String,
    base_git_head_sha: Option<String>,
    workflow_stop: CancellationToken,
    budget_exceeded: Arc<AtomicBool>,
    used_lane_worktree: Arc<AtomicBool>,
    lane_workspace: Option<WorkflowExternalLaneWorkspace>,
    lane_owner: Option<String>,
    deadline_ms: u64,
    allow_acceptance: bool,
    context_mode: SubagentContextModeV2,
    context_revision: String,
}

const TREE_BUDGET_EXHAUSTED: &str =
    "Subagent generation tree budget exhausted. Start a new parent turn with narrower tasks.";

fn guidance_deferred(what: &str) -> String {
    format!(
        "SECURITY BOUNDARY: {what} launch deferred because user guidance is pending.\n\n{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "status": "interrupted",
            "reason": "User guidance is pending; read the guidance before retrying.",
        }))
        .unwrap_or_default()
    )
}

fn workflow_error_text(e: &WorkflowResumeError) -> String {
    e.message.clone()
}

/// The workflow methods' errors: a plain message, or a typed `WorkflowResumeError` (TS
/// `instanceof WorkflowResumeError` with its `code`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowSupervisorError {
    Message(String),
    Resume(WorkflowResumeError),
}

impl WorkflowSupervisorError {
    fn message(text: &str) -> Self {
        Self::Message(text.to_owned())
    }

    fn resume(e: WorkflowResumeError) -> Self {
        Self::Resume(e)
    }

    /// The `WorkflowResumeError` code, when there is one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Resume(e) => Some(e.code),
            Self::Message(_) => None,
        }
    }
}

impl std::fmt::Display for WorkflowSupervisorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(m) => f.write_str(m),
            Self::Resume(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for WorkflowSupervisorError {}
