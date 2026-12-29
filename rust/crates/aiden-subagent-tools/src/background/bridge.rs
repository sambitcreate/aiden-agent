//! The `launchBackgroundBatch` / `manage` half of TS `createSubagentBackgroundBridge`
//! (subagent-background-bridge.ts). [`SubagentBackgroundBridge::with_management`] gives a bridge
//! the background runtime it manages ([`BackgroundBridgeRuntime`]), the chat's completion
//! notices, and the per-task launcher ([`BackgroundTaskLauncher`]); the bridge then answers the
//! `subagent` tool's background launch and `status` / `wait` / `stop` / `steer` / `retry` /
//! `resume` / `detach` actions exactly as TS does.
//!
//! [`DefaultBackgroundTaskLauncher`] is TS `launchResolvedTasks`' per-task preparation for a host
//! that passes the TS bridge inputs (runtime, rollout flags, MCP inventory, approval requester,
//! worktree manager). A host with its own model / custom-agent / MCP resolution (the desktop)
//! supplies its own launcher; the batch shell around it (enabled check, live workspace and chat,
//! retry / resume task reconstruction, the tool texts) is the bridge's.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, ResolveSubagentCapabilitiesV2Input, SubagentBudgetV2, SubagentCapabilitySetV2,
    SubagentMcpScopeV2, SubagentMcpToolScopeV2, SubagentRolloutPolicyV2, WorkspaceEgressApproval,
    create_subagent_authority_v2, resolve_subagent_capabilities_v2,
};
use aiden_subagents::background_runtime::{
    BackgroundManagementAction, BackgroundManagementRequest, BackgroundOutputSchemaMemory,
    BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, BackgroundSubagentNotices,
};
use aiden_subagents::contracts::{
    MAX_SUBAGENT_LAUNCHES_PER_GENERATION, MAX_SUBAGENT_SUMMARY_CHARS, SubagentManagementToolAction,
    SubagentRequestedCapabilities, SubagentRequestedMcpScope, SubagentTaskRequest, SubagentToolRequest,
    effective_subagent_task_capabilities,
};
use aiden_subagents::control_v2::{BackgroundControlBridge, SubagentControlChatScope};
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS;
use aiden_subagents::forked_context::create_fresh_subagent_context;
use aiden_subagents::model_selection::is_generation_thinking_level;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::safe_text::sanitize_subagent_snapshot_text;
use aiden_subagents::structured_output::subagent_output_schema_digest;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
    SubagentWorktreeSummary, parse_subagent_run_snapshot_v2,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::detach::SubagentBackgroundBridge;
use super::launch::{
    BackgroundApprovalPlan, BackgroundLaunchFn, BackgroundSubagentExecutionV2, BackgroundSubagentLaunchInputV2,
    BackgroundSubagentPreparedLaunchV2, LiveSubagentWorkspace, ResolvedSubagentModelRuntime, allocate_safe_subagent_id,
    background_authority_max_turns, clip_chars, custom_agent_rerun_identity,
    resolve_background_task_requested_capabilities, safe_background_task_preview,
};
use super::retry_resume::{BackgroundRunScope, resume_task_text};
use crate::file_mutation::workspace_write::{RequestApprovalFn, WorkspacePermission};
use crate::workflow::lanes_executor::WorkflowLaneWorktreeManager;
use crate::worktree_manager::{
    SubagentWorktreeIsolationInput, SubagentWorktreeIsolationMode, decide_subagent_worktree_isolation,
};

type AsyncFn<I, O> = Arc<dyn Fn(I) -> BoxFuture<'static, O> + Send + Sync>;

/// TS `MAX_SUBAGENT_WAIT_TIMEOUT_MS` (contracts.ts).
const MAX_SUBAGENT_WAIT_TIMEOUT_MS: u64 = 10 * 60_000;
/// TS `DEFAULT_BACKGROUND_DEADLINE_MS`.
const DEFAULT_BACKGROUND_DEADLINE_MS: u64 = 10 * 60_000;
const SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER: u64 = 4;
const MAX_SUBAGENT_CUMULATIVE_TOKENS: u64 = 10_000_000;
/// subagent-child-policy.ts.
const MAX_SUBAGENT_CHILD_TOOL_CALLS: u32 = 64;
const MAX_SUBAGENT_CHILD_OUTPUT_CHARS: u32 = 120_000;

/// The TS `BackgroundSubagentRuntimeV2` surface the bridge's management actions read.
pub trait BackgroundBridgeRuntime: Send + Sync {
    /// TS `listRunsForChat(chatId)`.
    fn list_runs_for_chat<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, Vec<BackgroundSubagentRunV2>>;
    /// TS `getRun(runId)`.
    fn get_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>>;
    /// TS `stopForChat(scope, runId)`: `(changed, snapshot)`, `None` when no such run.
    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>>;
    /// TS `manageForChat(scope, { action: "steer", runId, instruction })`.
    fn steer_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
        instruction: &'a str,
    ) -> BoxFuture<'a, Result<SubagentRunSnapshotV2, String>>;
    /// TS `onTerminal` / `onNeedsAttention`: notified whenever a run turns terminal or needs
    /// attention.
    fn settled(&self) -> Arc<Notify>;
    /// TS `getOutputSchemaForRun(runId, scope)`.
    fn output_schema_for_run(&self, _run_id: &str, _scope: &BackgroundRunScope) -> Option<Value> {
        None
    }
    /// TS `getAcceptanceSpecForRun(runId, scope)`: `(policyDigest, spec)`.
    fn acceptance_spec_for_run(&self, _run_id: &str, _scope: &BackgroundRunScope) -> Option<(String, Value)> {
        None
    }
}

/// [`BackgroundBridgeRuntime`] over the crate's background coordinator: the TS runtime-core
/// `listRunsForChat` / `getRun` / `stopForChat` / `manageForChat` read its lifecycle records.
pub struct CoordinatorBackgroundBridgeRuntime {
    pub lifecycle: Arc<BackgroundSubagentLifecycleV2>,
    pub coordinator: Arc<BackgroundSubagentCoordinatorV2>,
    /// Notified by the coordinator's driver from `on_terminal` / `on_needs_attention`.
    pub settled: Arc<Notify>,
    /// TS `rememberOutputSchema` memory, when the host keeps one.
    pub output_schemas: Option<Arc<BackgroundOutputSchemaMemory>>,
}

impl BackgroundBridgeRuntime for CoordinatorBackgroundBridgeRuntime {
    fn list_runs_for_chat<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, Vec<BackgroundSubagentRunV2>> {
        Box::pin(async move {
            let mut runs: Vec<BackgroundSubagentRunV2> = self
                .lifecycle
                .list()
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|r| r.snapshot.chat_id == chat_id)
                .collect();
            runs.sort_by_key(|r| r.snapshot.started_at);
            runs
        })
    }

    fn get_run<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
        Box::pin(self.lifecycle.get(run_id))
    }

    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>> {
        Box::pin(async move {
            let scope =
                SubagentControlChatScope { chat_id: scope.chat_id.clone(), workspace_id: scope.workspace_id.clone() };
            BackgroundControlBridge::stop_for_chat(self.coordinator.as_ref(), &scope, run_id).await
        })
    }

    fn steer_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
        instruction: &'a str,
    ) -> BoxFuture<'a, Result<SubagentRunSnapshotV2, String>> {
        Box::pin(async move {
            let run = self
                .lifecycle
                .get(run_id)
                .await?
                .filter(|r| r.snapshot.chat_id == scope.chat_id && r.snapshot.workspace_id == scope.workspace_id)
                .ok_or_else(|| format!("No matching subagent run `{run_id}` was found in this chat."))?;
            let request = BackgroundManagementRequest {
                action: BackgroundManagementAction::Steer,
                run_id: run_id.to_owned(),
                chat_id: scope.chat_id.clone(),
                workspace_id: scope.workspace_id.clone(),
                owner_document_id: None,
                authority_revision: run.snapshot.authority_revision,
                expected_revision: run.snapshot.revision,
                timeout_ms: None,
                instruction: Some(instruction.to_owned()),
            };
            Ok(self.coordinator.manage(&request).await?.snapshot)
        })
    }

    fn settled(&self) -> Arc<Notify> {
        Arc::clone(&self.settled)
    }

    fn output_schema_for_run(&self, run_id: &str, scope: &BackgroundRunScope) -> Option<Value> {
        self.output_schemas.as_ref()?.get(run_id, &scope.chat_id, &scope.workspace_id)
    }
}

/// TS `launchResolvedTasks(params)`: one batch of tasks to launch as background runs.
#[derive(Clone, Debug)]
pub struct BackgroundTaskLaunchRequest {
    pub group_id: String,
    pub tasks: Vec<SubagentTaskRequest>,
    pub request_capabilities: Option<SubagentRequestedCapabilities>,
    /// `(runId, childId)` per task.
    pub identities: Vec<(String, String)>,
    pub retry_of_run_id: Option<String>,
    pub resumed_from_run_id: Option<String>,
    pub expected_custom_agent_digest: Option<String>,
    /// TS `ensureLiveWorkspaceAndChat()`: the chat's live workspace.
    pub live_workspace: LiveSubagentWorkspace,
    /// TS `resolveEffectivePermission(liveWorkspace)`: `"none" | "ask" | "full"`.
    pub effective_permission: String,
}

/// One launched run (TS `launched[i]`).
#[derive(Clone, Debug)]
pub struct LaunchedBackgroundTask {
    pub run_id: String,
    pub label: String,
    pub role: SubagentRole,
    pub snapshot: Option<SubagentRunSnapshotV2>,
    pub worktree_summary: Option<SubagentWorktreeSummary>,
    pub warning: Option<String>,
}

/// TS `launchResolvedTasks`' per-task preparation and `backgroundRuntime.launch`.
pub trait BackgroundTaskLauncher: Send + Sync {
    fn launch_resolved_tasks<'a>(
        &'a self,
        request: BackgroundTaskLaunchRequest,
    ) -> BoxFuture<'a, Result<Vec<LaunchedBackgroundTask>, String>>;
}

/// What a bridge needs for `launchBackgroundBatch` and `manage`
/// (see [`SubagentBackgroundBridge::with_management`]).
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "dependency bag mirrors the TS deps object one callback per field")]
pub struct BackgroundBridgeManagement {
    /// TS `backgroundRuntime`.
    pub runtime: Arc<dyn BackgroundBridgeRuntime>,
    /// TS `notices`: a waited or stopped run's report never wakes the chat again.
    pub notices: Option<Arc<BackgroundSubagentNotices>>,
    pub launcher: Arc<dyn BackgroundTaskLauncher>,
    /// TS `readPriorTranscript(runId)`: the resume seed.
    pub read_prior_transcript: Option<AsyncFn<String, Option<String>>>,
    /// TS `subagentStructuredOutputEnabled()`.
    pub structured_output_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// TS `subagentAcceptanceGatesEnabled()`.
    pub acceptance_gates_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// TS `subagentCustomAgentsEnabled() && input.resolveCustomAgent`.
    pub custom_agents_available: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// TS `formatWorktreeInfo`.
fn format_worktree_info(wt: &SubagentWorktreeSummary) -> String {
    let mut parts = vec![
        format!("branch={}", wt.branch),
        format!("disposition={}", wire_str(&wt.disposition)),
        format!("changedFiles={}", wt.changed_file_count),
        format!("aheadCommits={}", wt.ahead_commit_count),
    ];
    if let Some(stat) = wt.stat_line.as_ref().filter(|s| !s.is_empty()) {
        parts.push(format!("stat={stat}"));
    }
    parts.join(", ")
}

/// A serde enum's wire string (`"merged"`, `"running"`, ...).
fn wire_str<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// TS `formatRunStatusBlock(run)`.
pub fn format_background_run_status_block(run: &BackgroundSubagentRunV2) -> String {
    let snap = &run.snapshot;
    let label = {
        let l = sanitize_subagent_snapshot_text(&snap.label).replace(['\r', '\n'], " ").trim().to_owned();
        if l.is_empty() { snap.role.as_str().to_owned() } else { l }
    };
    let mut lines = vec![
        format!(
            "- **{label}** (runId: `{}`, groupId: `{}`, role: {}, execution: {}, state: {})",
            snap.run_id,
            run.group_id.as_ref().unwrap_or(&snap.group_id),
            snap.role.as_str(),
            wire_str(&snap.execution),
            wire_str(&snap.state)
        ),
        format!("  Activity: {}", sanitize_subagent_snapshot_text(snap.activity.as_deref().unwrap_or(""))),
    ];
    if let Some(status) = &run.structured_output_status {
        lines.push(format!("  Structured output: {}", wire_str(status)));
    }
    if let Some(status) = &run.acceptance_status {
        lines.push(format!("  Acceptance: {}", wire_str(status)));
    }
    if let Some(wt) = &snap.worktree_summary {
        lines.push(format!("  Worktree: {}", format_worktree_info(wt)));
        if !wt.changed_files.is_empty() {
            lines.push(format!(
                "  Changed files: {}{}",
                wt.changed_files.join(", "),
                if wt.truncated == Some(true) { " (truncated)" } else { "" }
            ));
        }
    }
    if snap.state.is_terminal() {
        let raw = run.terminal_report.clone().or_else(|| snap.terminal_markdown.clone()).or_else(|| snap.error.clone());
        if let Some(raw) = raw {
            let sanitized = sanitize_subagent_snapshot_text(&raw).trim().to_owned();
            if !sanitized.is_empty() {
                let (clipped, truncated) = clip_chars(&sanitized, MAX_SUBAGENT_SUMMARY_CHARS);
                let suffix = if truncated || run.report_truncated == Some(true) { " (truncated)" } else { "" };
                lines.push(aiden_shared::follow_through::fence_as_data(
                    &format!("Report from {label}{suffix}"),
                    &clipped,
                ));
            }
        }
    }
    lines.join("\n")
}

fn requested_capabilities_of(prior: &BackgroundSubagentRunV2) -> SubagentRequestedCapabilities {
    let caps = &prior.manifest.authority.capabilities;
    let scopes = |mutating: bool| -> Vec<SubagentRequestedMcpScope> {
        caps.mcp
            .iter()
            .map(|s| SubagentRequestedMcpScope {
                server_id: s.server_id.clone(),
                tools: s
                    .tools
                    .iter()
                    .filter(|t| matches!(t, SubagentMcpToolScopeV2::Mutating { .. }) == mutating)
                    .map(|t| t.tool_name().to_owned())
                    .collect(),
            })
            .filter(|s| !s.tools.is_empty())
            .collect()
    };
    SubagentRequestedCapabilities {
        workspace_read: caps.workspace_read,
        workspace_write: caps.workspace_write,
        shell: Some(caps.shell),
        delegate: Some(false),
        web: caps.web,
        mcp: scopes(false),
        mcp_mutations: Some(scopes(true)),
    }
}

impl SubagentBackgroundBridge {
    fn management(&self) -> Result<&BackgroundBridgeManagement, String> {
        self.management_ref().ok_or_else(|| "Background subagent management is unavailable.".to_owned())
    }

    /// TS `scopedChatRuns()`.
    async fn scoped_chat_runs(&self) -> Result<Vec<BackgroundSubagentRunV2>, String> {
        let management = self.management()?;
        let scope = self.run_scope();
        Ok(management
            .runtime
            .list_runs_for_chat(&scope.chat_id)
            .await
            .into_iter()
            .filter(|run| run.snapshot.workspace_id == scope.workspace_id)
            .collect())
    }

    /// TS `launchResolvedTasks(params)`: the batch shell around the host's per-task launcher.
    async fn launch_resolved(
        &self,
        group_id: String,
        tasks: Vec<SubagentTaskRequest>,
        request_capabilities: Option<SubagentRequestedCapabilities>,
        identities: Vec<(String, String)>,
        lineage: (Option<String>, Option<String>, Option<String>),
    ) -> Result<Vec<LaunchedBackgroundTask>, String> {
        let management = self.management()?;
        if !(self.detach_input().is_background_enabled)() {
            return Err("Background subagents are disabled.".to_owned());
        }
        let live_workspace = self.live_workspace_and_chat().await?;
        let effective_permission = self.resolve_effective_permission(&live_workspace);
        let (retry_of_run_id, resumed_from_run_id, expected_custom_agent_digest) = lineage;
        management
            .launcher
            .launch_resolved_tasks(BackgroundTaskLaunchRequest {
                group_id,
                tasks,
                request_capabilities,
                identities,
                retry_of_run_id,
                resumed_from_run_id,
                expected_custom_agent_digest,
                live_workspace,
                effective_permission,
            })
            .await
    }

    /// TS bridge `launchBackgroundBatch({ request })`: each task becomes a fresh, depth-1,
    /// non-delegating background run; the text tells the model the reports arrive as notices.
    pub async fn launch_background_batch(&self, request: SubagentToolRequest) -> Result<String, String> {
        if request.context == SubagentContextModeV2::Fork {
            return Err(
                "Background subagents require fresh context; pass context: \"fresh\" or execution: \"foreground\"."
                    .to_owned(),
            );
        }
        let uuid = self.detach_input().random_uuid.clone();
        let group_id = allocate_safe_subagent_id("group", uuid.as_ref())?;
        let mut identities = Vec::with_capacity(request.tasks.len());
        for _ in &request.tasks {
            identities.push((
                allocate_safe_subagent_id("run", uuid.as_ref())?,
                allocate_safe_subagent_id("child", uuid.as_ref())?,
            ));
        }
        let launched = self
            .launch_resolved(
                group_id.clone(),
                request.tasks.clone(),
                request.capabilities.clone(),
                identities,
                (None, None, None),
            )
            .await?;
        let mut lines = vec![format!(
            "Started {} background {} in group `{group_id}`:",
            launched.len(),
            if launched.len() == 1 { "helper" } else { "helpers" }
        )];
        for item in &launched {
            let worktree = item
                .worktree_summary
                .as_ref()
                .map(|wt| format!(" (isolated worktree branch `{}`)", wt.branch))
                .unwrap_or_default();
            lines.push(format!(
                "- **{}** (runId: `{}`, role: {}){worktree}",
                item.label,
                item.run_id,
                item.role.as_str()
            ));
            if let Some(warning) = &item.warning {
                lines.push(format!("  Warning: {warning}"));
            }
        }
        lines.push(
            "Reports will arrive automatically as notices in this chat when they finish — do not poll in a loop."
                .to_owned(),
        );
        Ok(lines.join("\n"))
    }

    /// TS bridge `manage(action, signal)`: the `subagent` tool's management actions in this chat,
    /// for the reply `signal` ends.
    pub async fn manage(
        &self,
        action: SubagentManagementToolAction,
        signal: Option<CancellationToken>,
    ) -> Result<String, String> {
        if !(self.detach_input().is_background_enabled)() {
            return Err("Background subagent management is disabled.".to_owned());
        }
        let signal = signal.unwrap_or_default();
        let management = self.management()?.clone();
        let scope = self.run_scope();
        let notice_scope =
            SubagentControlChatScope { chat_id: scope.chat_id.clone(), workspace_id: scope.workspace_id.clone() };
        match action {
            SubagentManagementToolAction::Status { run_id, group_id } => {
                let all = self.scoped_chat_runs().await?;
                let filtered: Vec<_> = all
                    .iter()
                    .filter(|run| match (&run_id, &group_id) {
                        (Some(id), _) => &run.snapshot.run_id == id,
                        (None, Some(g)) => run.group_id.as_ref().unwrap_or(&run.snapshot.group_id) == g,
                        (None, None) => true,
                    })
                    .collect();
                if filtered.is_empty() {
                    return Ok(match (run_id, group_id) {
                        (Some(id), _) => format!("No background helper found with runId `{id}` in this chat."),
                        (None, Some(g)) => format!("No background helpers found in group `{g}` in this chat."),
                        (None, None) => "No background helpers are recorded for this chat.".to_owned(),
                    });
                }
                Ok(filtered.iter().map(|r| format_background_run_status_block(r)).collect::<Vec<_>>().join("\n\n"))
            }
            SubagentManagementToolAction::Wait { run_id, group_id, timeout_ms } => {
                let timeout_ms = timeout_ms.clamp(1, MAX_SUBAGENT_WAIT_TIMEOUT_MS);
                let select = |runs: Vec<BackgroundSubagentRunV2>| -> Vec<BackgroundSubagentRunV2> {
                    runs.into_iter()
                        .filter(|run| match (&run_id, &group_id) {
                            (Some(id), _) => &run.snapshot.run_id == id,
                            (None, Some(g)) => run.group_id.as_ref().unwrap_or(&run.snapshot.group_id) == g,
                            (None, None) => false,
                        })
                        .collect()
                };
                let settled = |runs: &[BackgroundSubagentRunV2]| {
                    !runs.is_empty()
                        && runs.iter().all(|r| {
                            r.snapshot.state.is_terminal() || r.snapshot.state == SubagentRunStateV2::NeedsAttention
                        })
                };
                let mut targets = select(self.scoped_chat_runs().await?);
                if targets.is_empty() {
                    return Err("No matching background subagent run was found in this chat.".to_owned());
                }
                // TS: subscribe to `onTerminal` / `onNeedsAttention`, re-check right after
                // subscribing (subscribe-vs-complete race), and stop at the timeout or with the reply.
                let notify = management.runtime.settled();
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                while !settled(&targets) {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    targets = select(self.scoped_chat_runs().await?);
                    if settled(&targets) {
                        break;
                    }
                    tokio::select! {
                        () = notified => {}
                        () = tokio::time::sleep_until(deadline) => break,
                        () = signal.cancelled() => break,
                    }
                    targets = select(self.scoped_chat_runs().await?);
                }
                targets = select(self.scoped_chat_runs().await?);
                // TS `markConsumedByWait`: a report the wait returned never wakes the chat again.
                if let Some(notices) = &management.notices {
                    for run in targets.iter().filter(|r| r.snapshot.state.is_terminal()) {
                        drop(notices.mark_consumed_by_wait(&notice_scope, &run.snapshot.run_id).await);
                    }
                }
                let still_active = targets.iter().filter(|r| !r.snapshot.state.is_terminal()).count();
                let header = if still_active == 0 {
                    format!(
                        "All {} awaited {} settled:",
                        targets.len(),
                        if targets.len() == 1 { "helper" } else { "helpers" }
                    )
                } else {
                    format!(
                        "Wait returned after {timeout_ms} ms ({still_active} still active or waiting for attention):"
                    )
                };
                let mut blocks = vec![header];
                blocks.extend(targets.iter().map(format_background_run_status_block));
                Ok(blocks.join("\n\n"))
            }
            SubagentManagementToolAction::Stop { run_id } => {
                let result = management.runtime.stop_for_chat(&scope, &run_id).await?;
                let Some((changed, snapshot)) =
                    result.filter(|(_, s)| s.chat_id == scope.chat_id && s.workspace_id == scope.workspace_id)
                else {
                    return Err(format!("No matching subagent run `{run_id}` was found in this chat."));
                };
                // TS `markStoppedByCaller`: stopping a helper on purpose does not wake the chat.
                if let Some(notices) = &management.notices {
                    drop(notices.mark_consumed_by_wait(&notice_scope, &run_id).await);
                }
                Ok(if changed {
                    format!("Stopped helper `{run_id}` (state: {}).", wire_str(&snapshot.state))
                } else {
                    format!("Helper `{run_id}` is already in state {}.", wire_str(&snapshot.state))
                })
            }
            SubagentManagementToolAction::Steer { run_id, instruction } => {
                let snapshot = management.runtime.steer_for_chat(&scope, &run_id, &instruction).await?;
                Ok(format!("Delivered steering guidance to helper `{run_id}` (state: {}).", wire_str(&snapshot.state)))
            }
            SubagentManagementToolAction::Retry { run_id } => {
                let (new_run_id, new_group_id) = self.relaunch_prior(&management, &scope, &run_id, None).await?;
                Ok(format!(
                    "Retried helper `{run_id}` as fresh background run `{new_run_id}` in group `{new_group_id}` (fresh authority resolved)."
                ))
            }
            SubagentManagementToolAction::Resume { run_id, instruction } => {
                let (new_run_id, new_group_id) =
                    self.relaunch_prior(&management, &scope, &run_id, Some(&instruction)).await?;
                Ok(format!(
                    "Resumed helper `{run_id}` as fresh background run `{new_run_id}` in group `{new_group_id}` (fresh authority resolved)."
                ))
            }
            SubagentManagementToolAction::Detach { run_id } => {
                let detached = self.detach_run(&run_id).await?;
                Ok(format!(
                    "Detached foreground helper `{run_id}` into background run `{}` in group `{}`. Its report will arrive as a notice when it finishes.",
                    detached.snapshot.run_id, detached.group_id
                ))
            }
        }
    }

    /// TS `manage` `retry` / `resume`: the prior terminal run's task (or the resume seed), role,
    /// label, custom agent, output schema, acceptance gate and capabilities, relaunched with a
    /// fresh run id, group and authority. Returns `(newRunId, newGroupId)`.
    async fn relaunch_prior(
        &self,
        management: &BackgroundBridgeManagement,
        scope: &BackgroundRunScope,
        run_id: &str,
        resume_instruction: Option<&str>,
    ) -> Result<(String, String), String> {
        let verb = if resume_instruction.is_some() { "resume" } else { "retry" };
        let prior = management
            .runtime
            .get_run(run_id)
            .await?
            .filter(|r| r.snapshot.chat_id == scope.chat_id && r.snapshot.workspace_id == scope.workspace_id)
            .ok_or_else(|| format!("No matching background subagent run `{run_id}` was found in this chat."))?;
        if !prior.snapshot.state.is_terminal() {
            return Err(format!(
                "Only terminal background subagent runs can be {}.",
                if resume_instruction.is_some() { "resumed" } else { "retried" }
            ));
        }
        let mut output_schema = None;
        if let Some(digest) = &prior.manifest.output_schema_digest {
            if !(management.structured_output_enabled)() {
                return Err(format!("Cannot {verb} a structured-output helper while structured output is disabled."));
            }
            match management.runtime.output_schema_for_run(run_id, scope) {
                Some(schema) if &subagent_output_schema_digest(&schema) == digest => output_schema = Some(schema),
                _ => {
                    return Err(format!(
                        "Cannot {verb} this helper because its original outputSchema is no longer available in memory (for example, after restart). Launch a new subagent with the schema instead."
                    ));
                }
            }
        }
        let mut acceptance = None;
        if let Some(digest) = &prior.manifest.acceptance_policy_digest {
            if !(management.acceptance_gates_enabled)() {
                return Err(format!("Cannot {verb} an acceptance-gated helper while acceptance gates are disabled."));
            }
            match management.runtime.acceptance_spec_for_run(run_id, scope) {
                Some((policy_digest, spec)) if &policy_digest == digest => acceptance = Some(spec),
                _ => {
                    return Err(format!(
                        "Cannot {verb} this helper because its original acceptance gate specification is no longer available in memory (for example, after restart). Launch a new subagent with the gate instead."
                    ));
                }
            }
        }
        let mut agent = None;
        let mut expected_digest = None;
        if let Some((name, digest)) = custom_agent_rerun_identity(
            prior.manifest.custom_agent_name.as_deref(),
            prior.manifest.custom_agent_digest.as_deref(),
            prior.snapshot.agent_name.as_deref(),
            verb,
        )? {
            if !(management.custom_agents_available)() {
                return Err(format!(
                    "Cannot {verb} a custom-agent helper while custom agents are disabled or unavailable."
                ));
            }
            agent = Some(name);
            expected_digest = Some(digest);
        }
        let task_text = match resume_instruction {
            None => prior.manifest.task.clone(),
            Some(instruction) => {
                let transcript = match &management.read_prior_transcript {
                    Some(read) => read(run_id.to_owned()).await,
                    None => None,
                };
                let raw = transcript
                    .or_else(|| prior.terminal_report.clone())
                    .or_else(|| prior.snapshot.terminal_markdown.clone())
                    .unwrap_or_default();
                resume_task_text(&raw, instruction)
            }
        };
        let uuid = self.detach_input().random_uuid.clone();
        let new_run_id = allocate_safe_subagent_id("run", uuid.as_ref())?;
        if resume_instruction.is_some() && new_run_id == run_id {
            return Err("Resumed run must allocate a distinct runId.".to_owned());
        }
        let new_child_id = allocate_safe_subagent_id("child", uuid.as_ref())?;
        let new_group_id = allocate_safe_subagent_id("group", uuid.as_ref())?;
        let capabilities = requested_capabilities_of(&prior);
        let task = SubagentTaskRequest {
            previous_run_id: None,
            role: prior.snapshot.role,
            label: prior.snapshot.label.clone(),
            task: task_text,
            max_turns: None,
            capabilities: Some(capabilities.clone()),
            model: None,
            effort: None,
            worktree: None,
            output_schema,
            acceptance,
            agent,
        };
        self.launch_resolved(
            new_group_id.clone(),
            vec![task],
            Some(capabilities),
            vec![(new_run_id.clone(), new_child_id)],
            (
                resume_instruction.is_none().then(|| run_id.to_owned()),
                resume_instruction.is_some().then(|| run_id.to_owned()),
                expected_digest,
            ),
        )
        .await?;
        Ok((new_run_id, new_group_id))
    }
}

/// TS `cumulativeTokenBudget(contextWindow)`.
fn cumulative_token_budget(context_window: Option<u64>) -> u64 {
    let per_request = context_window.filter(|w| *w > 0 && *w <= 9_007_199_254_740_991).unwrap_or(1_000_000);
    MAX_SUBAGENT_CUMULATIVE_TOKENS.min(per_request.saturating_mul(SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER))
}

fn workspace_permission(permission: &str) -> WorkspacePermission {
    match permission {
        "full" => WorkspacePermission::Full,
        "ask" => WorkspacePermission::Ask,
        _ => WorkspacePermission::Read,
    }
}

/// The TS `SubagentBackgroundBridgeInput` fields `launchResolvedTasks` reads.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "dependency bag mirrors the TS deps object one callback per field")]
pub struct DefaultBackgroundTaskLauncherInput {
    pub generation_id: String,
    pub chat_id: String,
    pub owner_document_id: String,
    pub get_owner_document_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// `"none" | "ask" | "full" | "read-only"`.
    pub generation_permission: Option<String>,
    pub runtime: ResolvedSubagentModelRuntime,
    pub thinking_level: String,
    pub inherited_ceiling: Vec<String>,
    pub write_enabled: bool,
    pub file_mutator_binary: Option<PathBuf>,
    pub web_enabled: bool,
    pub shell_enabled: bool,
    pub shell_binary: Option<PathBuf>,
    pub mcp_inventory: Vec<SubagentMcpScopeV2>,
    pub mcp_mutations_enabled: bool,
    pub request_approval: Option<RequestApprovalFn>,
    pub worktree_manager: Option<Arc<dyn WorkflowLaneWorktreeManager>>,
    pub is_worktree_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub store_is_v2: bool,
    /// TS `backgroundRuntime.launch`.
    pub launch: BackgroundLaunchFn,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

/// TS `launchResolvedTasks`' per-task preparation for a host with no model selector and no custom
/// agents (`selectChildModel` / `resolveCustomAgent` absent): the task runs on the chat's model,
/// with a fresh depth-1 non-delegating authority whose capabilities resolve through
/// `resolveSubagentCapabilitiesV2`, an isolated worktree when the D4 policy says so, and the D3
/// Hybrid upfront run grants.
pub struct DefaultBackgroundTaskLauncher {
    input: DefaultBackgroundTaskLauncherInput,
}

impl DefaultBackgroundTaskLauncher {
    pub fn new(input: DefaultBackgroundTaskLauncherInput) -> Self {
        Self { input }
    }

    async fn launch_all(
        &self,
        request: &BackgroundTaskLaunchRequest,
        allocated_runs: &mut Vec<String>,
        launched: &mut Vec<LaunchedBackgroundTask>,
    ) -> Result<(), String> {
        let input = &self.input;
        let read_only_generation = input.generation_permission.as_deref() == Some("read-only");
        let effective_permission = request.effective_permission.as_str();
        let live = &request.live_workspace;
        let tool_request = SubagentToolRequest {
            context: SubagentContextModeV2::Fresh,
            fork_mode: None,
            execution: Some(SubagentExecutionModeV2::Background),
            capabilities: request.request_capabilities.clone(),
            tasks: Vec::new(),
        };
        let available_mcp: Vec<SubagentMcpScopeV2> = input
            .mcp_inventory
            .iter()
            .filter_map(|scope| {
                let tools: Vec<_> = scope
                    .tools
                    .iter()
                    .filter(|t| matches!(t, SubagentMcpToolScopeV2::Read { .. }) || input.mcp_mutations_enabled)
                    .cloned()
                    .collect();
                (!tools.is_empty()).then(|| SubagentMcpScopeV2 { tools, ..scope.clone() })
            })
            .collect();
        let writer = |task: &SubagentTaskRequest| {
            let caps = effective_subagent_task_capabilities(&tool_request, task);
            task.role == SubagentRole::Implementer || caps.workspace_write || caps.shell == Some(true)
        };
        let batch_concurrent_writers = request.tasks.iter().filter(|t| writer(t)).count();
        let fresh_context = create_fresh_subagent_context(&input.chat_id, &input.generation_id)?;
        let needs_git_probe = input.worktree_manager.is_some()
            && live.folder_path.is_some()
            && request.tasks.iter().any(|task| {
                let mode = task.worktree.map(|w| w.mode);
                mode == Some(aiden_subagents::contracts::SubagentWorktreeModeRequest::Isolated)
                    || (writer(task) && mode != Some(aiden_subagents::contracts::SubagentWorktreeModeRequest::None))
            });
        let is_git_repo = match (&input.worktree_manager, &live.folder_path) {
            (Some(manager), Some(folder)) if needs_git_probe => manager.is_git_repository(&PathBuf::from(folder)).await,
            _ => false,
        };
        let permits_lanes = matches!(effective_permission, "ask" | "full");
        let mut prepared = Vec::with_capacity(request.tasks.len());
        for (task, (run_id, child_id)) in request.tasks.iter().zip(request.identities.iter()) {
            if task.agent.is_some() {
                return Err("Custom subagents are unavailable for this run.".to_owned());
            }
            let effective_requested =
                resolve_background_task_requested_capabilities(&super::launch::BackgroundTaskCapabilityInput {
                    role: task.role,
                    requested: effective_subagent_task_capabilities(&tool_request, task),
                    caller_omitted_capabilities: task.capabilities.is_none(),
                    custom_definition: None,
                    read_only_generation,
                    write_enabled: input.write_enabled,
                    shell_enabled: input.shell_enabled,
                    shell_binary: input.shell_binary.is_some(),
                    web_enabled: input.web_enabled,
                    mcp_mutations_enabled: input.mcp_mutations_enabled,
                    effective_permission: workspace_permission(effective_permission),
                })?;
            if task.model.is_some() || task.effort.is_some() {
                return Err(
                    "Subagent model and effort overrides are not available for this response; omit them to use the current model."
                        .to_owned(),
                );
            }
            let child_runtime = input.runtime.clone();
            let child_thinking = input.thinking_level.clone();
            if is_acp_harness_provider(&child_runtime.provider.id) {
                return Err("ACP harness providers cannot run background subagents.".to_owned());
            }
            let isolation = decide_subagent_worktree_isolation(SubagentWorktreeIsolationInput {
                execution: SubagentExecutionModeV2::Background,
                role: task.role,
                workspace_write: effective_requested.workspace_write,
                shell: effective_requested.shell == Some(true),
                batch_concurrent_writers,
                requested_mode: task.worktree.map(|w| w.mode),
                is_git_repo,
                worktree_enabled: (input.is_worktree_enabled)(),
            })?;
            let allocated = if isolation.mode == SubagentWorktreeIsolationMode::Isolated {
                let (Some(manager), Some(folder)) = (&input.worktree_manager, &live.folder_path) else {
                    return Err("Subagent worktree management is unavailable.".to_owned());
                };
                let allocation = manager.allocate_for_run(run_id, &input.chat_id, &PathBuf::from(folder)).await?;
                allocated_runs.push(run_id.clone());
                Some(allocation)
            } else {
                None
            };
            let effective_workspace = match &allocated {
                Some(a) => LiveSubagentWorkspace {
                    folder_path: Some(a.worktree_root.to_string_lossy().into_owned()),
                    ..live.clone()
                },
                None => live.clone(),
            };
            let effective_root = effective_workspace.folder_path.clone().unwrap_or_default();
            let exact_requested = aiden_subagents::request_capabilities_v2::resolve_requested_subagent_capabilities_v2(
                &effective_requested,
                &available_mcp,
            )?;
            let has_root = !effective_root.is_empty();
            let allow_write = !read_only_generation && input.write_enabled && permits_lanes && has_root;
            let allow_shell = !read_only_generation
                && input.shell_enabled
                && input.shell_binary.is_some()
                && permits_lanes
                && has_root;
            let parent_ceiling = SubagentCapabilitySetV2 {
                workspace_read: effective_permission != "none" && has_root,
                workspace_write: allow_write,
                shell: allow_shell,
                web: input.web_enabled,
                delegation: false,
                mcp: available_mcp.clone(),
            };
            let granted = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
                requested: &exact_requested,
                root: &parent_ceiling,
                parent: &parent_ceiling,
                role: &parent_ceiling,
                user_grant: &parent_ceiling,
                rollout: SubagentRolloutPolicyV2 {
                    background: true,
                    fork: false,
                    workspace_write: allow_write,
                    shell: allow_shell,
                    web: input.web_enabled,
                    mcp: !available_mcp.is_empty(),
                    delegation: false,
                },
                workspace_permission: effective_permission,
                workspace_egress_approval: if input.request_approval.is_some() {
                    WorkspaceEgressApproval::PerCall
                } else {
                    WorkspaceEgressApproval::Unavailable
                },
            })?;
            let issued_at = (input.now)();
            let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
                grant_id: allocate_safe_subagent_id("grant", input.random_uuid.as_ref())?,
                tree_root_id: run_id.clone(),
                run_id: run_id.clone(),
                parent_run_id: None,
                depth: 1,
                authority_revision: 1,
                generation_id: input.generation_id.clone(),
                chat_id: input.chat_id.clone(),
                workspace_id: live.id.clone(),
                workspace_revision: crate::file_mutation::workspace_write::subagent_workspace_revision_v2(
                    &effective_workspace.to_record(),
                ),
                owner_document_id: input
                    .get_owner_document_id
                    .as_ref()
                    .map_or_else(|| input.owner_document_id.clone(), |f| f()),
                provider_fingerprint: child_runtime.provider_fingerprint(),
                model_fingerprint: child_runtime.background_model_fingerprint(),
                context_revision: fresh_context.revision_hash.clone(),
                execution: SubagentExecutionModeV2::Background,
                context: SubagentContextModeV2::Fresh,
                thinking_level: child_thinking.clone(),
                capabilities: granted,
                budgets: SubagentBudgetV2 {
                    max_depth: 2,
                    max_launches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION as u32,
                    max_active: 4,
                    max_queued: 32,
                    max_tokens: cumulative_token_budget(child_runtime.model.context_window),
                    max_tool_calls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
                    max_turns: background_authority_max_turns(task),
                    max_output_chars: MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
                    max_network_operations: 16,
                    deadline_ms: DEFAULT_BACKGROUND_DEADLINE_MS,
                },
                expires_at: issued_at + DEFAULT_BACKGROUND_DEADLINE_MS as i64 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
            })?;
            let run_grants = crate::hybrid_grants::prepare_hybrid_background_run_grants(
                crate::hybrid_grants::PrepareHybridBackgroundRunGrantsInput {
                    authority: authority.clone(),
                    effective_permission: workspace_permission(effective_permission),
                    workspace: effective_workspace.to_record(),
                    child_label: task.label.clone(),
                    request_approval: input.request_approval.clone(),
                    run_signal: None,
                    now: Some(Arc::clone(&input.now)),
                },
            )
            .await?;
            let label = {
                let l = sanitize_subagent_snapshot_text(&task.label).trim().to_owned();
                if l.is_empty() { task.role.as_str().to_owned() } else { l }
            };
            let mut snapshot_json = json!({
                "version": 2,
                "runId": run_id,
                "groupId": request.group_id,
                "generationId": input.generation_id,
                "chatId": input.chat_id,
                "workspaceId": live.id,
                "childId": child_id,
                "depth": 1,
                "execution": "background",
                "context": "fresh",
                "authorityRevision": authority.authority_revision,
                "role": task.role,
                "label": label,
                "taskPreview": safe_background_task_preview(&task.task),
                "state": "queued",
                "activity": "Queued in the background.",
                "revision": 1,
                "startedAt": issued_at,
                "updatedAt": issued_at,
                "modelId": child_runtime.model.id,
                "providerId": child_runtime.provider.id,
                "modelSelection": "inherited",
                "turns": 0,
                "tools": 0,
                "tokens": 0,
                "warnings": [],
            });
            if let Some(obj) = snapshot_json.as_object_mut() {
                if let Some(retry_of) = &request.retry_of_run_id {
                    obj.insert("retryOfRunId".to_owned(), json!(retry_of));
                }
                if is_generation_thinking_level(&child_thinking) {
                    obj.insert("thinkingLevel".to_owned(), json!(child_thinking));
                }
                if let Some(a) = &allocated {
                    obj.insert("worktreeSummary".to_owned(), serde_json::to_value(&a.summary).unwrap_or_default());
                }
            }
            let snapshot = parse_subagent_run_snapshot_v2(&snapshot_json)
                .ok_or_else(|| "Could not construct a valid background subagent snapshot.".to_owned())?;
            prepared.push((
                task.clone(),
                run_id.clone(),
                child_id.clone(),
                authority,
                snapshot,
                child_runtime,
                child_thinking,
                allocated,
                isolation.warning,
                effective_workspace,
                effective_root,
                run_grants,
            ));
        }
        for (
            task,
            run_id,
            child_id,
            authority,
            snapshot,
            child_runtime,
            child_thinking,
            allocated,
            warning,
            effective_workspace,
            effective_root,
            run_grants,
        ) in prepared
        {
            let plan = BackgroundApprovalPlan {
                ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_clock(Arc::clone(&input.now)))),
                effective_workspace: effective_workspace.clone(),
                parent_permission: effective_permission.to_owned(),
                workspace_root: effective_root.clone(),
                child_id: child_id.clone(),
                child_label: task.label.clone(),
                implementer_run_grant: task.role == SubagentRole::Implementer,
                write_run_grant: run_grants.write_run_grant.clone(),
                shell_run_grant: run_grants.shell_run_grant.clone(),
                file_mutator_binary: input.file_mutator_binary.clone(),
                shell_binary: input.shell_binary.clone(),
                fail_closed_approvals: false,
            };
            let approvals = input.request_approval.is_some();
            let shell_broker = input.shell_binary.is_some() && input.store_is_v2;
            (input.launch)(BackgroundSubagentLaunchInputV2 {
                prepared: BackgroundSubagentPreparedLaunchV2 {
                    authority: authority.clone(),
                    snapshot: snapshot.clone(),
                    task: task.task.clone(),
                    group_id: request.group_id.clone(),
                    resumed_from_run_id: request.resumed_from_run_id.clone(),
                    output_schema_digest: task.output_schema.as_ref().map(subagent_output_schema_digest),
                    acceptance_policy_digest: None,
                    worktree_owner_run_id: None,
                    custom_agent_name: None,
                    custom_agent_digest: None,
                },
                execution: BackgroundSubagentExecutionV2 {
                    runtime: child_runtime,
                    thinking_level: child_thinking,
                    workspace_root: effective_root,
                    permission: effective_permission.to_owned(),
                    inherited_ceiling: input.inherited_ceiling.clone(),
                    request: Some(task.clone()),
                    has_allocated_worktree: allocated.is_some(),
                    workspace_write_approval: (approvals && authority.capabilities.workspace_write)
                        .then(|| plan.clone()),
                    shell_approval: (approvals && shell_broker && authority.capabilities.shell).then(|| plan.clone()),
                    acceptance_host_shell: shell_broker.then_some(plan),
                    ..BackgroundSubagentExecutionV2::default()
                },
            })
            .await?;
            launched.push(LaunchedBackgroundTask {
                run_id,
                label: snapshot.label.clone(),
                role: task.role,
                worktree_summary: allocated.map(|a| a.summary),
                snapshot: Some(snapshot),
                warning,
            });
        }
        Ok(())
    }
}

impl BackgroundTaskLauncher for DefaultBackgroundTaskLauncher {
    fn launch_resolved_tasks<'a>(
        &'a self,
        request: BackgroundTaskLaunchRequest,
    ) -> BoxFuture<'a, Result<Vec<LaunchedBackgroundTask>, String>> {
        Box::pin(async move {
            let mut allocated_runs = Vec::new();
            let mut launched = Vec::new();
            let result = self.launch_all(&request, &mut allocated_runs, &mut launched).await;
            if let Err(error) = result {
                // Roll back every pre-allocated worktree that never launched.
                if let Some(manager) = &self.input.worktree_manager {
                    for run_id in &allocated_runs {
                        if !launched.iter().any(|l| &l.run_id == run_id) {
                            manager.rollback_pre_launch(run_id).await;
                        }
                    }
                }
                return Err(error);
            }
            Ok(launched)
        })
    }
}
