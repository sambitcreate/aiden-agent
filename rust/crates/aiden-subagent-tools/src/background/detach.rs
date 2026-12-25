//! `detachForegroundToBackground` (subagent-background-bridge.ts `detachRun`): moves a live
//! depth-1 foreground helper into the background runtime without restarting it. The detached run
//! gets its own background authority (same capabilities, remaining deadline) and keeps the
//! foreground Watchdog controller so its tracker state (mid-run blockers, review cap) carries over.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, create_subagent_authority_v2,
};
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::model_selection::is_generation_thinking_level;
use aiden_subagents::safe_text::sanitize_subagent_snapshot_text;
use aiden_subagents::structured_output::subagent_output_schema_digest;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshotV2, SubagentWorktreeSummary,
    parse_subagent_run_snapshot_v2,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::launch::{
    BackgroundApprovalPlan, BackgroundCustomAgent, BackgroundLaunchFn, BackgroundSubagentExecutionV2,
    BackgroundSubagentLaunchInputV2, BackgroundSubagentPreparedLaunchV2, CreateBackgroundWatchdogControllerFn,
    DetachedForegroundRunner, LiveSubagentWorkspace, ResolvedSubagentModelRuntime, allocate_safe_subagent_id,
    safe_background_task_preview,
};
use super::retry_resume::BackgroundRunScope;
use crate::file_mutation::workspace_write::ManagedWorktreeInfo;
use crate::watchdog::runner::SubagentWatchdogController;
use crate::workflow::lanes_executor::WorkflowLaneWorktreeManager;

type AsyncFn<I, O> = Arc<dyn Fn(I) -> BoxFuture<'static, O> + Send + Sync>;

/// The authority budget's deadline cap (`deadlineMs` ≤ 24 hours).
const MAX_DETACHED_DEADLINE_MS: u64 = 24 * 60 * 60_000;

/// TS `DetachableForegroundSubagentRun`.
#[derive(Clone)]
pub struct DetachableForegroundSubagentRun {
    pub run_id: String,
    pub group_id: String,
    pub authority: SubagentAuthorityV2,
    pub task: SubagentTaskRequest,
    pub runtime: ResolvedSubagentModelRuntime,
    pub thinking_level: String,
    pub workspace_root: String,
    pub has_allocated_worktree: bool,
    pub worktree_summary: Option<SubagentWorktreeSummary>,
    pub custom_agent: Option<BackgroundCustomAgent>,
    /// TS `agentRefinement`: the active refinement overlay the run's role prompt carries.
    pub agent_refinement: Option<aiden_subagents::role_catalog::SubagentRefinementPrompt>,
    /// TS `agentMemoryPrompt`: the per-agent memory prompt block the run's role prompt carries.
    pub agent_memory_prompt: Option<String>,
    /// Live foreground Watchdog controller shared across detach so tracker state persists.
    pub watchdog_controller: Option<Arc<SubagentWatchdogController>>,
    /// True when an Ask-mode writer already holds upfront run grants for all active writer lanes.
    pub has_upfront_background_grants: bool,
    pub wait_for_result: Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, SubagentTaskResult> + Send + Sync>,
    pub steer: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub cancel: Arc<dyn Fn(Option<String>) + Send + Sync>,
    /// Called once background adoption succeeds so the foreground wait settles cleanly.
    pub mark_detached: Arc<dyn Fn(&str) + Send + Sync>,
}

/// The slice of TS `SubagentBackgroundBridgeInput` that `detachRun` reads.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "dependency bag mirrors the TS deps object one callback per field")]
pub struct SubagentBackgroundDetachInput {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace: LiveSubagentWorkspace,
    pub owner_document_id: String,
    pub get_owner_document_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// `"none" | "ask" | "full" | "read-only"`.
    pub generation_permission: Option<String>,
    pub inherited_ceiling: Vec<String>,
    pub lsp_prepass_enabled: Option<bool>,
    pub create_watchdog_controller: Option<CreateBackgroundWatchdogControllerFn>,
    pub detach_foreground_run: Arc<dyn Fn(&str) -> Option<DetachableForegroundSubagentRun> + Send + Sync>,
    pub has_pending_escalation: Option<Arc<dyn Fn(&BackgroundRunScope, &str) -> bool + Send + Sync>>,
    pub current_workspace: Option<AsyncFn<String, Option<LiveSubagentWorkspace>>>,
    pub validate_workspace: Option<AsyncFn<LiveSubagentWorkspace, Result<(), String>>>,
    pub chat_exists: Option<AsyncFn<String, bool>>,
    pub worktree_manager: Option<Arc<dyn WorkflowLaneWorktreeManager>>,
    /// TS `worktreeManager.getRecord(runId)` (the managed worktree a foreground run owns).
    pub worktree_record: Option<AsyncFn<String, Option<ManagedWorktreeInfo>>>,
    pub detach_runtime_child: Option<Arc<dyn Fn(&BackgroundRunScope, &str) -> bool + Send + Sync>>,
    pub reattach_runtime_child: Option<Arc<dyn Fn(&BackgroundRunScope, &str) + Send + Sync>>,
    pub launch: BackgroundLaunchFn,
    pub is_background_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub is_worktree_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub shell_binary: Option<PathBuf>,
    pub store_is_v2: bool,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

/// `{ sourceSnapshot, snapshot, groupId }`.
#[derive(Debug, Clone)]
pub struct DetachedRunOutcome {
    pub source_snapshot: SubagentRunSnapshotV2,
    pub snapshot: SubagentRunSnapshotV2,
    pub group_id: String,
}

/// TS `createSubagentBackgroundBridge(input).detachRun`.
#[derive(Clone)]
pub struct SubagentBackgroundBridge {
    input: SubagentBackgroundDetachInput,
    /// `launchBackgroundBatch` / `manage` (see [`super::bridge`]).
    management: Option<super::bridge::BackgroundBridgeManagement>,
}

impl SubagentBackgroundBridge {
    pub fn new(input: SubagentBackgroundDetachInput) -> Self {
        Self { input, management: None }
    }

    /// Gives the bridge the background runtime, notices and task launcher its
    /// `launch_background_batch` / `manage` use (TS `backgroundRuntime`, `notices`, ...).
    #[must_use]
    pub fn with_management(mut self, management: super::bridge::BackgroundBridgeManagement) -> Self {
        self.management = Some(management);
        self
    }

    pub(super) fn management_ref(&self) -> Option<&super::bridge::BackgroundBridgeManagement> {
        self.management.as_ref()
    }

    pub(super) fn detach_input(&self) -> &SubagentBackgroundDetachInput {
        &self.input
    }

    /// The bridge's `{ chatId, workspaceId }`.
    pub fn run_scope(&self) -> BackgroundRunScope {
        self.scope()
    }

    pub(super) async fn live_workspace_and_chat(&self) -> Result<LiveSubagentWorkspace, String> {
        self.ensure_live_workspace_and_chat().await
    }

    pub(super) fn resolve_effective_permission(&self, live: &LiveSubagentWorkspace) -> String {
        self.effective_permission(live)
    }

    fn scope(&self) -> BackgroundRunScope {
        BackgroundRunScope { chat_id: self.input.chat_id.clone(), workspace_id: self.input.workspace.id.clone() }
    }

    /// TS `resolveEffectivePermission`.
    fn effective_permission(&self, live: &LiveSubagentWorkspace) -> String {
        let base = live.permission.as_str();
        let generation = self.input.generation_permission.as_deref();
        if base == "none" || generation == Some("none") {
            return "none".to_owned();
        }
        if generation == Some("read-only") || base == "ask" || generation == Some("ask") {
            return "ask".to_owned();
        }
        "full".to_owned()
    }

    /// TS `ensureLiveWorkspaceAndChat`.
    async fn ensure_live_workspace_and_chat(&self) -> Result<LiveSubagentWorkspace, String> {
        if let Some(chat_exists) = &self.input.chat_exists
            && !chat_exists(self.input.chat_id.clone()).await
        {
            return Err("This chat is no longer available for background subagents.".to_owned());
        }
        if let Some(current_workspace) = &self.input.current_workspace {
            let Some(current) = current_workspace(self.input.workspace.id.clone()).await else {
                return Err("The workspace for this chat is no longer available.".to_owned());
            };
            if let Some(validate) = &self.input.validate_workspace {
                validate(current.clone()).await?;
            }
            return Ok(current);
        }
        Ok(self.input.workspace.clone())
    }

    /// TS `detachForegroundToBackground(runId)`.
    pub async fn detach_run(&self, run_id: &str) -> Result<DetachedRunOutcome, String> {
        let input = &self.input;
        let scope = self.scope();
        if !(input.is_background_enabled)() {
            return Err("Background subagent management is disabled.".to_owned());
        }
        let Some(target) = (input.detach_foreground_run)(run_id) else {
            return Err(format!("No active foreground helper `{run_id}` is eligible to detach in this chat."));
        };
        if input.has_pending_escalation.as_ref().is_some_and(|f| f(&scope, run_id)) {
            return Err(
                "Cannot detach this helper while it is waiting for your answer. Answer its question or stop it first."
                    .to_owned(),
            );
        }
        let auth = &target.authority;
        if auth.chat_id != input.chat_id
            || auth.workspace_id != input.workspace.id
            || auth.depth != 1
            || auth.parent_run_id.is_some()
            || auth.context != SubagentContextModeV2::Fresh
            || auth.capabilities.delegation
        {
            return Err("Only depth-1, fresh-context, non-delegating foreground helpers in this chat can be detached."
                .to_owned());
        }
        if is_acp_harness_provider(&target.runtime.provider.id) {
            return Err("ACP harness providers cannot be detached to run in the background.".to_owned());
        }
        let issued_at = (input.now)();
        if auth.expires_at <= issued_at {
            return Err("Cannot detach a foreground helper whose authority has expired.".to_owned());
        }
        let live_workspace = self.ensure_live_workspace_and_chat().await?;
        let effective_permission = self.effective_permission(&live_workspace);
        let is_writer = auth.capabilities.workspace_write || auth.capabilities.shell;
        if effective_permission == "none" && (is_writer || auth.capabilities.workspace_read) {
            return Err("Cannot detach a helper after workspace access was revoked.".to_owned());
        }
        if is_writer {
            if input.generation_permission.as_deref() == Some("read-only") {
                return Err("Cannot detach a writing helper under read-only or no-access permission.".to_owned());
            }
            if effective_permission == "ask" && !target.has_upfront_background_grants {
                return Err(
                    "Cannot detach a writing helper under Ask permission without active background grants.".to_owned()
                );
            }
            if (input.is_worktree_enabled)()
                && let (Some(manager), Some(folder)) = (&input.worktree_manager, &live_workspace.folder_path)
                && manager.is_git_repository(&PathBuf::from(folder)).await
                && !target.has_allocated_worktree
            {
                return Err("Cannot detach a shared-checkout writing helper in a Git repository; start it in an isolated worktree instead.".to_owned());
            }
        }

        let mut transitioned_lane = false;
        if let Some(detach_child) = &input.detach_runtime_child {
            if !detach_child(&scope, run_id) {
                return Err("Could not transition the foreground helper into the background lane.".to_owned());
            }
            transitioned_lane = true;
        }

        let launched = self.launch_detached(&target, run_id, issued_at, &live_workspace, &effective_permission).await;
        match launched {
            Ok(outcome) => {
                (target.mark_detached)(&outcome.snapshot.run_id);
                Ok(outcome)
            }
            Err(error) => {
                if transitioned_lane && let Some(reattach) = &input.reattach_runtime_child {
                    reattach(&scope, run_id);
                }
                Err(error)
            }
        }
    }

    async fn launch_detached(
        &self,
        target: &DetachableForegroundSubagentRun,
        run_id: &str,
        issued_at: i64,
        live_workspace: &LiveSubagentWorkspace,
        effective_permission: &str,
    ) -> Result<DetachedRunOutcome, String> {
        let input = &self.input;
        let auth = &target.authority;
        let uuid = input.random_uuid.as_ref();
        let detached_run_id = allocate_safe_subagent_id("run", uuid)?;
        let detached_child_id = allocate_safe_subagent_id("child", uuid)?;
        // TS `remainingMs = auth.expiresAt - issuedAt`. A grant may outlive its 24-hour deadline by
        // the desktop's expiry slack, so the remaining time is held to the authority budget cap.
        let remaining_ms = u64::try_from(auth.expires_at - issued_at).unwrap_or(0).min(MAX_DETACHED_DEADLINE_MS);
        let mut budgets = auth.budgets.clone();
        budgets.deadline_ms = remaining_ms;
        let detached_authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: allocate_safe_subagent_id("grant", uuid)?,
            tree_root_id: detached_run_id.clone(),
            run_id: detached_run_id.clone(),
            parent_run_id: None,
            depth: 1,
            authority_revision: auth.authority_revision,
            generation_id: auth.generation_id.clone(),
            chat_id: auth.chat_id.clone(),
            workspace_id: auth.workspace_id.clone(),
            workspace_revision: auth.workspace_revision.clone(),
            owner_document_id: input
                .get_owner_document_id
                .as_ref()
                .map_or_else(|| auth.owner_document_id.clone(), |f| f()),
            provider_fingerprint: auth.provider_fingerprint.clone(),
            model_fingerprint: auth.model_fingerprint.clone(),
            context_revision: auth.context_revision.clone(),
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            thinking_level: auth.thinking_level.clone(),
            capabilities: auth.capabilities.clone(),
            budgets,
            expires_at: auth.expires_at,
        })?;
        let safe_label = {
            let l = sanitize_subagent_snapshot_text(&target.task.label).trim().to_owned();
            if l.is_empty() { target.task.role.as_str().to_owned() } else { l }
        };
        let task_preview = safe_background_task_preview(&target.task.task);
        let snapshot_json = |run: &str, child: &str, execution: &str, state: &str, revision: u32| {
            let mut value = json!({
                "version": 2,
                "runId": run,
                "groupId": target.group_id,
                "generationId": auth.generation_id,
                "chatId": auth.chat_id,
                "workspaceId": auth.workspace_id,
                "childId": child,
                "depth": 1,
                "execution": execution,
                "context": "fresh",
                "authorityRevision": revision,
                "role": target.task.role,
                "label": safe_label,
                "taskPreview": task_preview,
                "state": state,
                "activity": "Detached to run in the background.",
                "revision": 1,
                "startedAt": issued_at,
                "updatedAt": issued_at,
                "modelId": target.runtime.model.id,
                "providerId": target.runtime.provider.id,
                "turns": 0,
                "tools": 0,
                "tokens": 0,
                "warnings": [],
            });
            if let Some(obj) = value.as_object_mut() {
                if let Some(agent) = &target.custom_agent {
                    obj.insert("agentName".to_owned(), Value::String(agent.name.clone()));
                }
                if is_generation_thinking_level(&target.thinking_level) {
                    obj.insert("thinkingLevel".to_owned(), Value::String(target.thinking_level.clone()));
                }
                if let Some(summary) = &target.worktree_summary {
                    obj.insert("worktreeSummary".to_owned(), serde_json::to_value(summary).unwrap_or(Value::Null));
                }
            }
            parse_subagent_run_snapshot_v2(&value)
                .ok_or_else(|| "Could not construct a valid detached subagent snapshot.".to_owned())
        };
        let source_snapshot = snapshot_json(run_id, run_id, "foreground", "running", auth.authority_revision)?;
        let detached_snapshot = snapshot_json(
            &detached_run_id,
            &detached_child_id,
            "background",
            "queued",
            detached_authority.authority_revision,
        )?;

        // Never spoof folderPath when no matching managed worktree record exists.
        let record = match (&input.worktree_record, target.has_allocated_worktree && input.worktree_manager.is_some()) {
            (Some(read), true) => read(run_id.to_owned()).await,
            _ => None,
        };
        let valid_record = record.filter(|r| r.worktree_path == target.workspace_root);
        let detached_effective_workspace = match &valid_record {
            Some(r) => LiveSubagentWorkspace {
                folder_path: Some(r.worktree_path.clone()),
                managed_worktree: Some(r.clone()),
                ..live_workspace.clone()
            },
            None => live_workspace.clone(),
        };

        let shell_broker_ready = input.shell_binary.is_some() && input.store_is_v2;
        let acceptance_host_shell = shell_broker_ready.then(|| BackgroundApprovalPlan {
            ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_clock(Arc::clone(&input.now)))),
            effective_workspace: detached_effective_workspace.clone(),
            parent_permission: effective_permission.to_owned(),
            workspace_root: target.workspace_root.clone(),
            child_id: detached_child_id.clone(),
            child_label: safe_label.clone(),
            implementer_run_grant: false,
            write_run_grant: None,
            shell_run_grant: None,
            file_mutator_binary: None,
            shell_binary: input.shell_binary.clone(),
            // TS `detachedRequestApproval`: the person who moved it to the background is still asked.
            fail_closed_approvals: false,
        });
        let shared_controller = target.watchdog_controller.clone();
        let create_watchdog_controller: Option<CreateBackgroundWatchdogControllerFn> = match shared_controller {
            Some(controller) => Some(Arc::new(move |_request| Arc::clone(&controller))),
            None => input.create_watchdog_controller.clone(),
        };

        (input.launch)(BackgroundSubagentLaunchInputV2 {
            prepared: BackgroundSubagentPreparedLaunchV2 {
                authority: detached_authority,
                snapshot: detached_snapshot.clone(),
                task: target.task.task.clone(),
                group_id: target.group_id.clone(),
                resumed_from_run_id: Some(run_id.to_owned()),
                output_schema_digest: target.task.output_schema.as_ref().map(subagent_output_schema_digest),
                acceptance_policy_digest: None,
                worktree_owner_run_id: target.has_allocated_worktree.then(|| run_id.to_owned()),
                custom_agent_name: target.custom_agent.as_ref().map(|a| a.name.clone()),
                custom_agent_digest: target.custom_agent.as_ref().map(|a| a.digest.clone()),
            },
            execution: BackgroundSubagentExecutionV2 {
                custom_agent: target.custom_agent.clone(),
                agent_refinement: target.agent_refinement.clone(),
                agent_memory_prompt: target.agent_memory_prompt.clone(),
                runtime: target.runtime.clone(),
                thinking_level: target.thinking_level.clone(),
                lsp_prepass_enabled: input.lsp_prepass_enabled,
                response_model_verification: None,
                create_watchdog_controller,
                workspace_root: target.workspace_root.clone(),
                permission: effective_permission.to_owned(),
                inherited_ceiling: input.inherited_ceiling.clone(),
                // The adopted child keeps the tools it was assembled with.
                custom_agent_allowed_write_tools: None,
                request: Some(target.task.clone()),
                has_allocated_worktree: target.has_allocated_worktree,
                workspace_write_approval: None,
                shell_approval: None,
                acceptance_host_shell,
                detached_runner: Some(DetachedForegroundRunner {
                    wait_for_result: Arc::clone(&target.wait_for_result),
                    steer: target.steer.clone(),
                    cancel: Arc::clone(&target.cancel),
                    worktree_owner_run_id: run_id.to_owned(),
                }),
            },
        })
        .await?;

        Ok(DetachedRunOutcome { source_snapshot, snapshot: detached_snapshot, group_id: target.group_id.clone() })
    }
}
