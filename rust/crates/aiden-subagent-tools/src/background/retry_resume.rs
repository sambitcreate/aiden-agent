//! `createBackgroundRetryResumeAdapter` (background-retry-resume-v2.ts): re-runs a terminal
//! background run from IPC, `aiden serve`, or Aiden Remote. Always `reusableAuthority: false`:
//! live chat, workspace, permission, and model are re-validated and a fresh `runId` and
//! `SubagentAuthorityV2` are minted.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_approvals::subagent_run_grant::SubagentRunGrantV2;
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, ResolveSubagentCapabilitiesV2Input, SubagentBudgetV2, SubagentCapabilitySetV2,
    SubagentRolloutPolicyV2, WorkspaceEgressApproval, create_subagent_authority_v2, resolve_subagent_capabilities_v2,
};
use aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES;
use aiden_subagents::contracts::{
    MAX_SUBAGENT_LAUNCHES_PER_GENERATION, MAX_SUBAGENT_TASK_CHARS, SubagentRequestedCapabilities, SubagentTaskRequest,
};
use aiden_subagents::control_ipc::persisted_chat_workspace_id;
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS;
use aiden_subagents::forked_context::create_fresh_subagent_context;
use aiden_subagents::model_selection::is_generation_thinking_level;
use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
use aiden_subagents::safe_text::sanitize_subagent_snapshot_text;
use aiden_subagents::structured_output::subagent_output_schema_digest;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshotV2, parse_subagent_run_snapshot_v2,
};
use aiden_subagents::worktree_hybrid::{
    DecideWorktreeIsolationInput, WorktreeIsolationAction, decide_subagent_worktree_isolation,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::launch::{
    BackgroundApprovalPlan, BackgroundLaunchFn, BackgroundSubagentExecutionV2, BackgroundSubagentLaunchInputV2,
    BackgroundSubagentPreparedLaunchV2, LiveSubagentWorkspace, ResolvedSubagentModelRuntime, allocate_safe_subagent_id,
    clip_chars, safe_background_task_preview,
};
use crate::workflow::lanes_executor::{AllocatedLaneWorktree, WorkflowLaneWorktreeManager};

const DEFAULT_BACKGROUND_DEADLINE_MS: u64 = 10 * 60_000;
const MAX_PRIOR_TRANSCRIPT_SEED_CHARS: usize = 3_600;

/// The resumed run's task: the prior transcript (sanitized, clipped, fenced as data) and the
/// sanitized continuation instruction, clipped to the task limit (TS `resume` in both the
/// bridge and `createBackgroundRetryResumeAdapter`).
pub fn resume_task_text(raw_seed: &str, instruction: &str) -> String {
    let sanitized_seed = sanitize_subagent_snapshot_text(raw_seed).trim().to_owned();
    let (clipped, truncated) = clip_chars(&sanitized_seed, MAX_PRIOR_TRANSCRIPT_SEED_CHARS);
    let sanitized_instruction = sanitize_subagent_snapshot_text(instruction).trim().to_owned();
    let seed_section = if clipped.is_empty() {
        String::new()
    } else {
        let label = format!("Previous run transcript{}", if truncated { " (truncated)" } else { "" });
        format!("{}\n\n", aiden_shared::follow_through::fence_as_data(&label, &clipped))
    };
    clip_chars(
        &format!("{seed_section}Continue from the previous helper run with this instruction:\n{sanitized_instruction}"),
        MAX_SUBAGENT_TASK_CHARS,
    )
    .0
}
const SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER: u64 = 4;
const MAX_SUBAGENT_CUMULATIVE_TOKENS: u64 = 10_000_000;
/// subagent-child-policy.ts.
const MAX_SUBAGENT_CHILD_TOOL_CALLS: u32 = 64;
const MAX_SUBAGENT_CHILD_TURNS: u32 = 24;
const MAX_SUBAGENT_CHILD_OUTPUT_CHARS: u32 = 120_000;

/// TS `BackgroundRetryChatRecord`.
#[derive(Debug, Clone, Default)]
pub struct BackgroundRetryChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub ephemeral: bool,
    pub has_owner: bool,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    /// What a lead chat allowed at most when it started this chat (`none`, `ask` or `full`).
    pub permission_limit: Option<String>,
}

/// A workspace's permission, lowered to a started chat's limit. Main re-runs a started chat's
/// helpers with the workspace's own permission, above what the chat itself may do.
pub(crate) fn permission_within(workspace: &str, limit: Option<&str>) -> String {
    // Main refuses only `none`: a value it does not know (`read`) reads, but never writes.
    let rank = |permission: &str| match permission {
        "none" => 0,
        "ask" => 2,
        "full" => 3,
        _ => 1,
    };
    limit.filter(|limit| rank(limit) < rank(workspace)).unwrap_or(workspace).to_owned()
}

/// `{ chatId, workspaceId }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundRunScope {
    pub chat_id: String,
    pub workspace_id: String,
}

type AsyncFn<I, O> = Arc<dyn Fn(I) -> BoxFuture<'static, O> + Send + Sync>;

/// TS `BackgroundRetryResumeDependencies`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "dependency bag mirrors the TS deps object one callback per field")]
pub struct BackgroundRetryResumeDependencies {
    pub get_chat: AsyncFn<String, Option<BackgroundRetryChatRecord>>,
    pub get_workspace: AsyncFn<String, Option<LiveSubagentWorkspace>>,
    pub validate_workspace: AsyncFn<LiveSubagentWorkspace, Result<(), String>>,
    pub resolve_runtime: AsyncFn<(String, String, String), Result<ResolvedSubagentModelRuntime, String>>,
    pub read_prior_transcript: Option<AsyncFn<(String, String), Result<Option<String>, String>>>,
    pub worktree_manager: Option<Arc<dyn WorkflowLaneWorktreeManager>>,
    pub launch: BackgroundLaunchFn,
    pub file_mutator_binary: Option<PathBuf>,
    pub shell_binary: Option<PathBuf>,
    /// `store?.selection === "v2"`.
    pub store_is_v2: bool,
    pub write_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub shell_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub worktree_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub structured_output_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub acceptance_gates_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub resolve_output_schema: Option<Arc<dyn Fn(&str, &BackgroundRunScope) -> Option<Value> + Send + Sync>>,
    /// Returns `(spec, policyDigest)`.
    pub resolve_acceptance_spec:
        Option<Arc<dyn Fn(&str, &BackgroundRunScope) -> Option<(Option<Value>, String)> + Send + Sync>>,
    pub resolve_lsp_prepass_enabled: Option<AsyncFn<(), bool>>,
    /// TS `resolveResponseModelVerification`: the live response-model verification settings
    /// (`aliases`; the expected provider/model are bound from the re-run's runtime).
    pub resolve_response_model_verification:
        Option<AsyncFn<(), Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy>>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

/// `{ sourceSnapshot, snapshot }`.
#[derive(Debug, Clone)]
pub struct BackgroundRerunOutcome {
    pub source_snapshot: SubagentRunSnapshotV2,
    pub snapshot: SubagentRunSnapshotV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RerunKind {
    Retry,
    Resume,
}

fn cumulative_token_budget(context_window: Option<u64>) -> u64 {
    let per_request = context_window.filter(|w| *w > 0 && *w <= 9_007_199_254_740_991).unwrap_or(1_000_000);
    MAX_SUBAGENT_CUMULATIVE_TOKENS.min(per_request.saturating_mul(SUBAGENT_CUMULATIVE_TOKEN_MULTIPLIER))
}

/// TS `createBackgroundRetryResumeAdapter`.
#[derive(Clone)]
pub struct BackgroundRetryResumeAdapter {
    deps: BackgroundRetryResumeDependencies,
}

/// TS `createBackgroundRetryResumeAdapter(dependencies)`.
pub fn create_background_retry_resume_adapter(deps: BackgroundRetryResumeDependencies) -> BackgroundRetryResumeAdapter {
    BackgroundRetryResumeAdapter { deps }
}

impl BackgroundRetryResumeAdapter {
    pub async fn retry(
        &self,
        scope: &BackgroundRunScope,
        prior: &BackgroundSubagentRunV2,
    ) -> Result<BackgroundRerunOutcome, String> {
        self.launch_fresh(RerunKind::Retry, scope, prior, None).await
    }

    pub async fn resume(
        &self,
        scope: &BackgroundRunScope,
        prior: &BackgroundSubagentRunV2,
        instruction: &str,
    ) -> Result<BackgroundRerunOutcome, String> {
        self.launch_fresh(RerunKind::Resume, scope, prior, Some(instruction)).await
    }

    async fn launch_fresh(
        &self,
        kind: RerunKind,
        scope: &BackgroundRunScope,
        prior: &BackgroundSubagentRunV2,
        instruction: Option<&str>,
    ) -> Result<BackgroundRerunOutcome, String> {
        let deps = &self.deps;
        if prior.snapshot.chat_id != scope.chat_id
            || prior.snapshot.workspace_id != scope.workspace_id
            || !prior.snapshot.state.is_terminal()
        {
            return Err("Only terminal background subagent runs in this chat can be re-run.".to_owned());
        }

        let chat = (deps.get_chat)(scope.chat_id.clone()).await;
        let Some(chat) = chat.filter(|c| {
            c.id == scope.chat_id && persisted_chat_workspace_id(c.workspace_id.as_deref()) == scope.workspace_id
        }) else {
            return Err("The chat for this background subagent is no longer available.".to_owned());
        };
        if chat.bot_id.is_some() || chat.ephemeral || chat.has_owner {
            return Err("Background subagent re-run is unavailable for this chat.".to_owned());
        }

        let workspace = (deps.get_workspace)(scope.workspace_id.clone()).await;
        let Some(workspace) = workspace.filter(|w| w.folder_path.as_deref().is_some_and(|p| !p.is_empty())) else {
            return Err("The workspace for this background subagent is no longer available.".to_owned());
        };
        (deps.validate_workspace)(workspace.clone()).await?;
        let permission = permission_within(&workspace.permission, chat.permission_limit.as_deref());
        if permission == "none" {
            return Err("Workspace access has been revoked for this chat.".to_owned());
        }
        let folder_path = workspace.folder_path.clone().unwrap_or_default();

        let provider_id = chat.provider_id.clone().filter(|p| !p.is_empty());
        let model_id = chat.model.clone().filter(|m| !m.is_empty()).or_else(|| Some(prior.snapshot.model_id.clone()));
        let (Some(provider_id), Some(model_id)) = (provider_id, model_id.filter(|m| !m.is_empty())) else {
            return Err("No model is configured for this chat.".to_owned());
        };
        let runtime = (deps.resolve_runtime)((provider_id, model_id, chat.id.clone())).await?;
        if is_acp_harness_provider(&runtime.provider.id) {
            return Err("ACP harness providers cannot run background subagents.".to_owned());
        }
        let thinking_level = chat.thinking_level.clone().unwrap_or_else(|| "medium".to_owned());

        let prior_caps = &prior.manifest.authority.capabilities;
        let wants_write = prior_caps.workspace_write;
        let wants_shell = prior_caps.shell;
        // Fail closed: re-running a background writer from an idle chat or Remote under Ask
        // permission has no interactive upfront approval prompt.
        if (wants_write || wants_shell) && permission != "full" {
            return Err(
                "Re-running a writing background helper requires Full workspace permission or a new launch from chat."
                    .to_owned(),
            );
        }
        if prior_caps.web || !prior_caps.mcp.is_empty() {
            return Err("Re-running a background helper with web or MCP capabilities requires a new launch from chat."
                .to_owned());
        }

        let prior_schema_digest = prior.manifest.output_schema_digest.clone();
        let mut prior_output_schema: Option<Value> = None;
        if let Some(digest) = &prior_schema_digest {
            if !(deps.structured_output_enabled)() {
                return Err("Cannot re-run a structured-output helper while structured output is disabled.".to_owned());
            }
            let resolved = deps.resolve_output_schema.as_ref().and_then(|f| f(&prior.snapshot.run_id, scope));
            match resolved {
                Some(schema) if &subagent_output_schema_digest(&schema) == digest => prior_output_schema = Some(schema),
                _ => {
                    return Err("Cannot retry or resume this helper because its original outputSchema is no longer available in memory (for example, after restart). Launch a new subagent with the schema instead.".to_owned());
                }
            }
        }

        let prior_acceptance_digest = prior.manifest.acceptance_policy_digest.clone();
        let mut prior_acceptance_spec: Option<Value> = None;
        if let Some(digest) = &prior_acceptance_digest {
            if !(deps.acceptance_gates_enabled)() {
                return Err("Cannot re-run an acceptance-gated helper while acceptance gates are disabled.".to_owned());
            }
            let resolved = deps.resolve_acceptance_spec.as_ref().and_then(|f| f(&prior.snapshot.run_id, scope));
            match resolved {
                Some((spec, policy_digest)) if &policy_digest == digest => prior_acceptance_spec = spec,
                _ => {
                    return Err("Cannot retry or resume this helper because its original acceptance gate specification is no longer available in memory (for example, after restart). Launch a new subagent with the gate instead.".to_owned());
                }
            }
        }

        if prior.manifest.custom_agent_name.is_some() || prior.snapshot.agent_name.is_some() {
            return Err("Cannot retry or resume a custom-agent helper through the legacy control adapter; re-launch with the approved custom agent instead.".to_owned());
        }

        let allow_write = wants_write && deps.write_enabled.as_ref().is_none_or(|f| f());
        let allow_shell = wants_shell && deps.shell_enabled.as_ref().is_some_and(|f| f());
        if wants_write && !allow_write {
            return Err("Workspace write capability is unavailable for background helpers.".to_owned());
        }
        if wants_shell && !allow_shell {
            return Err("Shell capability is unavailable for background helpers.".to_owned());
        }
        // Fail closed BEFORE allocating any worktree if broker prerequisites are unavailable.
        if allow_shell && (deps.shell_binary.is_none() || !deps.store_is_v2) {
            return Err("Subagent shell approval broker is unavailable for background re-run.".to_owned());
        }

        let requested = SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: allow_write,
            shell: allow_shell,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        };
        let granted = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
            requested: &requested,
            root: &requested,
            parent: &requested,
            role: &requested,
            user_grant: &requested,
            rollout: SubagentRolloutPolicyV2 {
                background: true,
                fork: false,
                workspace_write: allow_write,
                shell: allow_shell,
                web: false,
                mcp: false,
                delegation: false,
            },
            workspace_permission: &permission,
            workspace_egress_approval: if allow_write {
                WorkspaceEgressApproval::PerCall
            } else {
                WorkspaceEgressApproval::Unavailable
            },
        })?;
        if (allow_write && !granted.workspace_write) || (allow_shell && !granted.shell) {
            return Err("Required write or shell capabilities could not be granted for background re-run.".to_owned());
        }

        let uuid = deps.random_uuid.as_ref();
        let run_id = allocate_safe_subagent_id("run", uuid)?;
        let child_id = allocate_safe_subagent_id("child", uuid)?;
        let group_id = allocate_safe_subagent_id(if kind == RerunKind::Retry { "retry" } else { "resume" }, uuid)?;
        let generation_id = prior.snapshot.generation_id.clone();

        let mut allocated: Option<AllocatedLaneWorktree> = None;
        let worktree_enabled = deps.worktree_enabled.as_ref().is_none_or(|f| f());
        if (granted.workspace_write || granted.shell)
            && let Some(manager) = &deps.worktree_manager
        {
            let is_git_repo = manager.is_git_repository(&PathBuf::from(&folder_path)).await;
            let decision = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
                requested: None,
                execution: SubagentExecutionModeV2::Background,
                workspace_write: granted.workspace_write,
                shell: granted.shell,
                sibling_writer_count: 1,
                worktree_enabled,
                is_git_repo,
            });
            if decision.action == WorktreeIsolationAction::Isolate {
                allocated =
                    Some(manager.allocate_for_run(&run_id, &scope.chat_id, &PathBuf::from(&folder_path)).await?);
            }
        }

        let launched = self
            .launch_allocated(LaunchAllocated {
                kind,
                scope,
                prior,
                instruction,
                workspace: &workspace,
                permission: &permission,
                runtime,
                thinking_level,
                granted,
                run_id: &run_id,
                child_id,
                group_id,
                generation_id,
                allocated: allocated.as_ref(),
                prior_schema_digest,
                prior_output_schema,
                prior_acceptance_digest,
                prior_acceptance_spec,
            })
            .await;
        if launched.is_err()
            && allocated.is_some()
            && let Some(manager) = &deps.worktree_manager
        {
            manager.rollback_pre_launch(&run_id).await;
        }
        launched
    }

    async fn launch_allocated(&self, a: LaunchAllocated<'_>) -> Result<BackgroundRerunOutcome, String> {
        let deps = &self.deps;
        let effective_workspace = match a.allocated {
            Some(alloc) => LiveSubagentWorkspace {
                folder_path: Some(alloc.worktree_root.to_string_lossy().into_owned()),
                ..a.workspace.clone()
            },
            None => a.workspace.clone(),
        };
        let effective_root = effective_workspace.folder_path.clone().unwrap_or_default();

        let issued_at = (deps.now)();
        let deadline_ms = DEFAULT_BACKGROUND_DEADLINE_MS;
        let fresh_context = create_fresh_subagent_context(&a.scope.chat_id, &a.generation_id)?;
        let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: allocate_safe_subagent_id("grant", deps.random_uuid.as_ref())?,
            tree_root_id: a.run_id.to_owned(),
            run_id: a.run_id.to_owned(),
            parent_run_id: None,
            depth: 1,
            authority_revision: 1,
            generation_id: a.generation_id.clone(),
            chat_id: a.scope.chat_id.clone(),
            workspace_id: a.scope.workspace_id.clone(),
            workspace_revision: crate::file_mutation::workspace_write::subagent_workspace_revision_v2(
                &effective_workspace.to_record(),
            ),
            owner_document_id: "background-rerun".to_owned(),
            provider_fingerprint: a.runtime.provider_fingerprint(),
            model_fingerprint: a.runtime.background_model_fingerprint(),
            context_revision: fresh_context.revision_hash.clone(),
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            thinking_level: a.thinking_level.clone(),
            capabilities: a.granted.clone(),
            budgets: SubagentBudgetV2 {
                max_depth: 2,
                max_launches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION as u32,
                max_active: 4,
                max_queued: 32,
                max_tokens: cumulative_token_budget(a.runtime.model.context_window),
                max_tool_calls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
                max_turns: MAX_SUBAGENT_CHILD_TURNS,
                max_output_chars: MAX_SUBAGENT_CHILD_OUTPUT_CHARS,
                max_network_operations: 16,
                deadline_ms,
            },
            expires_at: issued_at + deadline_ms as i64 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
        })?;

        // Full-mode re-runs have no interactive approval dialog: if workspace permission drops
        // below "full" mid-run, run grants invalidate and approvals fail closed.
        let ledger = Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_clock(Arc::clone(&deps.now))));
        let now = Arc::clone(&deps.now);
        let write_run_grant = a
            .granted
            .workspace_write
            .then(|| Arc::new(SubagentRunGrantV2::with_clock(&authority, GateAccess::Full, None, Arc::clone(&now))));
        let shell_run_grant = a
            .granted
            .shell
            .then(|| Arc::new(SubagentRunGrantV2::with_clock(&authority, GateAccess::Full, None, Arc::clone(&now))));

        let mut task_text = prior_task(a.prior);
        if a.kind == RerunKind::Resume {
            let from_transcript = match &deps.read_prior_transcript {
                Some(read) => read((a.scope.chat_id.clone(), a.prior.snapshot.run_id.clone())).await.ok().flatten(),
                None => None,
            };
            let raw_seed = from_transcript
                .or_else(|| a.prior.terminal_report.clone())
                .or_else(|| a.prior.snapshot.terminal_markdown.clone())
                .unwrap_or_default();
            task_text = resume_task_text(&raw_seed, a.instruction.unwrap_or(""));
        }

        let task_request = SubagentTaskRequest {
            previous_run_id: None,
            role: a.prior.snapshot.role,
            label: a.prior.snapshot.label.clone(),
            task: task_text.clone(),
            max_turns: None,
            capabilities: Some(SubagentRequestedCapabilities {
                workspace_read: a.granted.workspace_read,
                workspace_write: a.granted.workspace_write,
                shell: Some(a.granted.shell),
                delegate: Some(false),
                web: false,
                mcp: Vec::new(),
                mcp_mutations: None,
            }),
            model: None,
            effort: None,
            worktree: None,
            output_schema: a.prior_output_schema,
            acceptance: a.prior_acceptance_spec,
            agent: None,
        };

        let label = {
            let l = sanitize_subagent_snapshot_text(&a.prior.snapshot.label).trim().to_owned();
            if l.is_empty() { a.prior.snapshot.role.as_str().to_owned() } else { l }
        };
        let mut snapshot_json = json!({
            "version": 2,
            "runId": a.run_id,
            "groupId": a.group_id,
            "generationId": a.generation_id,
            "chatId": a.scope.chat_id,
            "workspaceId": a.scope.workspace_id,
            "childId": a.child_id,
            "depth": 1,
            "execution": "background",
            "context": "fresh",
            "authorityRevision": authority.authority_revision,
            "role": a.prior.snapshot.role,
            "label": label,
            "taskPreview": safe_background_task_preview(&task_text),
            "state": "queued",
            "activity": if a.kind == RerunKind::Retry {
                "Queued to run again in the background."
            } else {
                "Queued to resume in the background."
            },
            "revision": 1,
            "startedAt": issued_at,
            "updatedAt": issued_at,
            "modelId": a.runtime.model.id,
            "providerId": a.runtime.provider.id,
            "turns": 0,
            "tools": 0,
            "tokens": 0,
            "warnings": [],
        });
        if let Some(obj) = snapshot_json.as_object_mut() {
            if a.kind == RerunKind::Retry {
                obj.insert("retryOfRunId".to_owned(), Value::String(a.prior.snapshot.run_id.clone()));
            }
            if is_generation_thinking_level(&a.thinking_level) {
                obj.insert("thinkingLevel".to_owned(), Value::String(a.thinking_level.clone()));
            }
            if let Some(alloc) = a.allocated {
                obj.insert("worktreeSummary".to_owned(), serde_json::to_value(&alloc.summary).unwrap_or(Value::Null));
            }
        }
        let snapshot = parse_subagent_run_snapshot_v2(&snapshot_json)
            .ok_or_else(|| "Could not construct a valid background re-run snapshot.".to_owned())?;

        let response_model_verification = match &deps.resolve_response_model_verification {
            Some(resolve) => resolve(()).await.map(|policy| bind_verification_to_runtime(policy, &a.runtime)),
            None => None,
        };
        let lsp_prepass_enabled = match &deps.resolve_lsp_prepass_enabled {
            Some(resolve) => Some(resolve(()).await),
            None => None,
        };

        let plan = BackgroundApprovalPlan {
            ledger,
            effective_workspace: effective_workspace.clone(),
            parent_permission: a.permission.to_owned(),
            workspace_root: effective_root.clone(),
            child_id: a.child_id.clone(),
            child_label: snapshot.label.clone(),
            implementer_run_grant: a.prior.snapshot.role == aiden_subagents::wire::SubagentRole::Implementer,
            write_run_grant,
            shell_run_grant,
            file_mutator_binary: deps.file_mutator_binary.clone(),
            shell_binary: deps.shell_binary.clone(),
            fail_closed_approvals: true,
        };
        let shell_broker_ready = deps.shell_binary.is_some() && deps.store_is_v2;

        (deps.launch)(BackgroundSubagentLaunchInputV2 {
            prepared: BackgroundSubagentPreparedLaunchV2 {
                authority,
                snapshot: snapshot.clone(),
                task: task_text,
                group_id: a.group_id,
                resumed_from_run_id: (a.kind == RerunKind::Resume).then(|| a.prior.snapshot.run_id.clone()),
                output_schema_digest: a.prior_schema_digest,
                acceptance_policy_digest: a.prior_acceptance_digest,
                worktree_owner_run_id: None,
                custom_agent_name: None,
                custom_agent_digest: None,
            },
            execution: BackgroundSubagentExecutionV2 {
                agent_refinement: None,
                agent_memory_prompt: None,
                custom_agent: None,
                runtime: a.runtime,
                thinking_level: a.thinking_level,
                lsp_prepass_enabled,
                response_model_verification,
                create_watchdog_controller: None,
                workspace_root: effective_root,
                permission: a.permission.to_owned(),
                inherited_ceiling: SUBAGENT_READ_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect(),
                custom_agent_allowed_write_tools: None,
                request: Some(task_request),
                has_allocated_worktree: a.allocated.is_some(),
                workspace_write_approval: a.granted.workspace_write.then(|| plan.clone()),
                shell_approval: (a.granted.shell && shell_broker_ready).then(|| plan.clone()),
                acceptance_host_shell: shell_broker_ready.then_some(plan),
                detached_runner: None,
            },
        })
        .await?;

        Ok(BackgroundRerunOutcome { source_snapshot: a.prior.snapshot.clone(), snapshot })
    }
}

fn prior_task(prior: &BackgroundSubagentRunV2) -> String {
    prior.manifest.task.clone()
}

struct LaunchAllocated<'a> {
    kind: RerunKind,
    scope: &'a BackgroundRunScope,
    prior: &'a BackgroundSubagentRunV2,
    instruction: Option<&'a str>,
    workspace: &'a LiveSubagentWorkspace,
    permission: &'a str,
    runtime: ResolvedSubagentModelRuntime,
    thinking_level: String,
    granted: SubagentCapabilitySetV2,
    run_id: &'a str,
    child_id: String,
    group_id: String,
    generation_id: String,
    allocated: Option<&'a AllocatedLaneWorktree>,
    prior_schema_digest: Option<String>,
    prior_output_schema: Option<Value>,
    prior_acceptance_digest: Option<String>,
    prior_acceptance_spec: Option<Value>,
}

/// TS `runSubagentChild` reads the expected model from `input.runtime` (`provider.id ??
/// model.provider`, `model.id`); the resolved settings carry only the aliases.
pub fn bind_verification_to_runtime(
    mut policy: aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy,
    runtime: &ResolvedSubagentModelRuntime,
) -> aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy {
    policy.expected_provider_id =
        if runtime.provider.id.is_empty() { runtime.model.provider.clone() } else { runtime.provider.id.clone() };
    policy.expected_model_id = runtime.model.id.clone();
    policy
}
