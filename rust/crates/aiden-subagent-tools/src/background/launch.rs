//! `BackgroundSubagentLaunchInputV2` (background-subagent-runtime-core.ts): the prepared run plus
//! its execution context, shared by the retry/resume adapter and the foreground->background
//! detach bridge.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_approvals::subagent_run_grant::SubagentRunGrantV2;
use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
use aiden_subagents::wire::{SubagentRole, SubagentRunSnapshotV2};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::file_mutation::workspace_write::{ManagedWorktreeInfo, WorkspacePermission, WorkspaceRecord};
use crate::watchdog::runner::SubagentWatchdogController;
use crate::workflow::lanes_executor::AllocatedLaneWorktree;

/// The provider half of TS `ResolvedModelRuntime` (the fields `scheduledProviderFingerprint` binds).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedSubagentProvider {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: String,
    pub needs_key: bool,
    pub deployment: Option<String>,
    pub is_builtin: bool,
}

/// The model half of TS `ResolvedModelRuntime`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedSubagentModel {
    pub provider: String,
    pub id: String,
    pub api: String,
    pub base_url: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
}

/// TS `ResolvedModelRuntime` identity (the stream function stays with the host that launches).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedSubagentModelRuntime {
    pub provider: ResolvedSubagentProvider,
    pub model: ResolvedSubagentModel,
}

fn sha256_hex(text: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(text.as_bytes()) {
        if write!(&mut hex, "{byte:02x}").is_err() {
            break;
        }
    }
    hex
}

impl ResolvedSubagentModelRuntime {
    /// TS `scheduledProviderFingerprint(runtime.provider)`.
    pub fn provider_fingerprint(&self) -> String {
        let p = &self.provider;
        let payload = serde_json::json!({
            "id": p.id,
            "kind": p.kind,
            "label": p.label,
            "baseUrl": p.base_url,
            "needsKey": p.needs_key,
            "deployment": p.deployment,
            "isBuiltin": p.is_builtin,
        });
        sha256_hex(&payload.to_string())
    }

    /// background-retry-resume-v2.ts `modelFingerprint` (`JSON.stringify` drops an unset baseUrl).
    pub fn background_model_fingerprint(&self) -> String {
        let mut map = Map::new();
        map.insert("provider".to_owned(), Value::String(self.model.provider.clone()));
        map.insert("id".to_owned(), Value::String(self.model.id.clone()));
        map.insert("api".to_owned(), Value::String(self.model.api.clone()));
        if let Some(base_url) = &self.model.base_url {
            map.insert("baseUrl".to_owned(), Value::String(base_url.clone()));
        }
        sha256_hex(&Value::Object(map).to_string())
    }

    /// subagent-retry-v2.ts `modelFingerprint`.
    pub fn foreground_model_fingerprint(&self) -> String {
        let payload = serde_json::json!({
            "provider": self.provider_fingerprint(),
            "id": self.model.id,
            "api": self.model.api,
            "providerId": self.model.provider,
            "baseUrl": self.model.base_url,
            "contextWindow": self.model.context_window,
            "maxTokens": self.model.max_tokens,
        });
        sha256_hex(&payload.to_string())
    }
}

/// TS `Workspace` as the subagent adapters read it (`permission` is `none` | `ask` | `full`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSubagentWorkspace {
    pub id: String,
    pub name: String,
    pub folder_path: Option<String>,
    pub permission: String,
    pub managed_worktree: Option<ManagedWorktreeInfo>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl LiveSubagentWorkspace {
    /// The broker-facing record (`subagentWorkspaceRevisionV2` input).
    pub fn to_record(&self) -> WorkspaceRecord {
        WorkspaceRecord {
            id: self.id.clone(),
            name: self.name.clone(),
            folder_path: self.folder_path.clone(),
            permission: match self.permission.as_str() {
                "full" => WorkspacePermission::Full,
                "ask" => WorkspacePermission::Ask,
                _ => WorkspacePermission::Read,
            },
            managed_worktree: self.managed_worktree.clone(),
            updated_at: self.updated_at,
        }
    }

    /// TS `allocated?.effectiveWorkspace ?? workspace`: the workspace a run with a worktree of its
    /// own works in. The revision its authority is bound to covers the worktree's record, so the
    /// record goes with the folder.
    pub fn effective(&self, allocated: Option<&AllocatedLaneWorktree>) -> Self {
        let mut effective = self.clone();
        if let Some(allocated) = allocated {
            effective.folder_path = Some(allocated.worktree_root.to_string_lossy().into_owned());
            effective.managed_worktree = Some(allocated.managed_worktree.clone());
        }
        effective
    }
}

/// TS `BackgroundSubagentLaunchInputV2.prepared`.
#[derive(Debug, Clone)]
pub struct BackgroundSubagentPreparedLaunchV2 {
    pub authority: SubagentAuthorityV2,
    pub snapshot: SubagentRunSnapshotV2,
    pub task: String,
    pub group_id: String,
    pub resumed_from_run_id: Option<String>,
    pub output_schema_digest: Option<String>,
    pub acceptance_policy_digest: Option<String>,
    pub worktree_owner_run_id: Option<String>,
    pub custom_agent_name: Option<String>,
    pub custom_agent_digest: Option<String>,
}

/// The arguments TS passes to `createWatchdogController`.
#[derive(Debug, Clone)]
pub struct BackgroundWatchdogControllerRequest {
    pub run_id: String,
    pub child_id: String,
    pub generation_id: String,
    pub role: SubagentRole,
    pub label: String,
    pub task: String,
    pub workspace_root: PathBuf,
    pub child_thinking_level: String,
    pub depth: u32,
}

/// TS `BackgroundSubagentExecutionContextV2.createWatchdogController`.
pub type CreateBackgroundWatchdogControllerFn =
    Arc<dyn Fn(BackgroundWatchdogControllerRequest) -> Arc<SubagentWatchdogController> + Send + Sync>;

/// What the TS `prepareWorkspaceWriteApproval` / `prepareShellApproval` / `acceptanceHostShell`
/// closures capture: the launcher builds the brokers from this when the child's tools bind.
#[derive(Clone)]
pub struct BackgroundApprovalPlan {
    /// Fresh per-run ledger (never a replayed one).
    pub ledger: Arc<Mutex<SubagentApprovalLedgerV2>>,
    /// The workspace the brokers act on (the allocated worktree when there is one).
    pub effective_workspace: LiveSubagentWorkspace,
    pub parent_permission: String,
    pub workspace_root: String,
    pub child_id: String,
    pub child_label: String,
    pub implementer_run_grant: bool,
    pub write_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub shell_run_grant: Option<Arc<SubagentRunGrantV2>>,
    pub file_mutator_binary: Option<PathBuf>,
    pub shell_binary: Option<PathBuf>,
    /// Re-runs have no interactive prompt: approvals fail closed.
    pub fail_closed_approvals: bool,
}

/// TS `detachedRunner`: the still-running foreground child the background runtime adopts.
#[derive(Clone)]
pub struct DetachedForegroundRunner {
    pub wait_for_result: Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, SubagentTaskResult> + Send + Sync>,
    pub steer: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub cancel: Arc<dyn Fn(Option<String>) + Send + Sync>,
    pub worktree_owner_run_id: String,
}

/// Approved custom Markdown agent metadata carried across foreground -> background detach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundCustomAgent {
    pub name: String,
    pub prompt_body: String,
    pub digest: String,
}

/// TS `BackgroundSubagentLaunchInputV2.execution`.
#[derive(Clone, Default)]
pub struct BackgroundSubagentExecutionV2 {
    pub custom_agent: Option<BackgroundCustomAgent>,
    /// TS `agentRefinement` (carried across foreground -> background detach).
    pub agent_refinement: Option<aiden_subagents::role_catalog::SubagentRefinementPrompt>,
    /// TS `agentMemoryPrompt` (carried across foreground -> background detach).
    pub agent_memory_prompt: Option<String>,
    pub runtime: ResolvedSubagentModelRuntime,
    pub thinking_level: String,
    pub lsp_prepass_enabled: Option<bool>,
    /// TS `execution.responseModelVerification`: the child's response-model check for this launch.
    pub response_model_verification: Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy>,
    pub create_watchdog_controller: Option<CreateBackgroundWatchdogControllerFn>,
    pub workspace_root: String,
    pub permission: String,
    pub inherited_ceiling: Vec<String>,
    /// TS `customAgentAllowedWriteTools`: a custom agent's narrowed write tools (`None` = all).
    pub custom_agent_allowed_write_tools: Option<Vec<String>>,
    pub request: Option<SubagentTaskRequest>,
    pub has_allocated_worktree: bool,
    pub workspace_write_approval: Option<BackgroundApprovalPlan>,
    pub shell_approval: Option<BackgroundApprovalPlan>,
    pub acceptance_host_shell: Option<BackgroundApprovalPlan>,
    pub detached_runner: Option<DetachedForegroundRunner>,
}

/// TS `BackgroundSubagentLaunchInputV2`.
#[derive(Clone)]
pub struct BackgroundSubagentLaunchInputV2 {
    pub prepared: BackgroundSubagentPreparedLaunchV2,
    pub execution: BackgroundSubagentExecutionV2,
}

/// TS `BackgroundSubagentRuntimeV2.launch`.
pub type BackgroundLaunchFn =
    Arc<dyn Fn(BackgroundSubagentLaunchInputV2) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// TS `allocateSafeId`.
pub fn allocate_safe_subagent_id(
    prefix: &str,
    allocate_uuid: &(dyn Fn() -> String + Send + Sync),
) -> Result<String, String> {
    for _ in 0..128 {
        let candidate = format!("{prefix}-{}", allocate_uuid());
        if aiden_subagents::safe_text::is_safe_subagent_identifier(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("Could not allocate a safe subagent {prefix} identifier."))
}

/// TS `clipText` (code points).
pub fn clip_chars(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    (text.chars().take(max_chars).collect(), true)
}

/// TS `safeTaskPreview`.
pub fn safe_background_task_preview(task: &str) -> String {
    let sanitized = aiden_subagents::safe_text::sanitize_subagent_snapshot_text(task);
    let mut cleaned = String::with_capacity(sanitized.len());
    let mut in_break = false;
    for c in sanitized.chars() {
        if c == '\r' || c == '\n' {
            if !in_break {
                cleaned.push(' ');
            }
            in_break = true;
        } else {
            cleaned.push(c);
            in_break = false;
        }
    }
    let cleaned = cleaned.trim();
    clip_chars(if cleaned.is_empty() { "Background task" } else { cleaned }, 240).0
}

/// A background task after TS `applyCustomAgentNarrowing` (subagent-background-bridge.ts
/// `launchResolvedTasks`): the normalized task and the narrowed read-tool ceiling.
#[derive(Clone, Debug)]
pub struct CustomAgentNormalizedBackgroundTask {
    pub task: SubagentTaskRequest,
    pub read_tool_ceiling: Vec<String>,
    pub allowed_write_tools: Option<Vec<String>>,
}

/// TS background launch normalization of a custom-agent task: role, capabilities, the
/// definition's `maxTurns` ceiling (kept only when the task or the definition sets one), model /
/// effort when narrowed, and the canonical agent name. `defaultMaxTurns` is 24 there.
pub fn normalize_custom_agent_background_task(
    task: &SubagentTaskRequest,
    definition: &aiden_subagents::custom_agents::ParsedCustomSubagentDefinition,
    requested_capabilities: aiden_subagents::contracts::SubagentRequestedCapabilities,
    inherited_read_ceiling: Vec<String>,
) -> Result<CustomAgentNormalizedBackgroundTask, String> {
    let narrowed = aiden_subagents::custom_agents::apply_custom_agent_narrowing(
        aiden_subagents::custom_agents::CustomAgentNarrowingInput {
            definition,
            requested_role: task.role,
            requested_capabilities,
            inherited_read_ceiling,
            requested_max_turns: task.max_turns,
            default_max_turns: crate::workflow::supervisor::MAX_SUBAGENT_CHILD_TURNS,
            requested_model: task.model.clone(),
            requested_effort: task.effort.clone(),
        },
    )?;
    let mut task = task.clone();
    task.role = narrowed.role;
    task.capabilities = Some(narrowed.capabilities);
    if task.max_turns.is_some() || definition.max_turns.is_some() {
        task.max_turns = Some(narrowed.max_turns);
    }
    if narrowed.model.is_some() {
        task.model = narrowed.model;
    }
    if narrowed.effort.is_some() {
        task.effort = narrowed.effort;
    }
    task.agent = Some(definition.name.clone());
    Ok(CustomAgentNormalizedBackgroundTask {
        task,
        read_tool_ceiling: narrowed.read_tool_ceiling,
        allowed_write_tools: narrowed.allowed_write_tools,
    })
}

/// TS background authority `budgets.maxTurns: task.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS`.
pub fn background_authority_max_turns(task: &SubagentTaskRequest) -> u32 {
    task.max_turns.unwrap_or(crate::workflow::supervisor::MAX_SUBAGENT_CHILD_TURNS)
}

/// The live-launch facts TS `launchResolvedTasks` checks a background task's requested
/// capabilities against.
#[derive(Clone, Debug)]
pub struct BackgroundTaskCapabilityInput<'a> {
    /// The task's role after custom-agent normalization.
    pub role: SubagentRole,
    /// `effectiveSubagentTaskCapabilities(request, normalizedTask)`.
    pub requested: aiden_subagents::contracts::SubagentRequestedCapabilities,
    /// TS `callerOmittedCapabilities`: the caller's task carried no `capabilities` (checked
    /// before custom-agent normalization fills them in).
    pub caller_omitted_capabilities: bool,
    pub custom_definition: Option<&'a aiden_subagents::custom_agents::ParsedCustomSubagentDefinition>,
    pub read_only_generation: bool,
    pub write_enabled: bool,
    pub shell_enabled: bool,
    pub shell_binary: bool,
    pub web_enabled: bool,
    pub mcp_mutations_enabled: bool,
    pub effective_permission: WorkspacePermission,
}

/// TS background `effectiveRequestedCaps`: an implicit implementer (the caller omitted
/// capabilities and asked for nothing beyond reading) degrades write / shell it cannot get, unless
/// its custom agent explicitly declares that capability; an explicit request for an unavailable
/// capability (or for delegation) throws.
pub fn resolve_background_task_requested_capabilities(
    input: &BackgroundTaskCapabilityInput<'_>,
) -> Result<aiden_subagents::contracts::SubagentRequestedCapabilities, String> {
    let requested = &input.requested;
    if requested.delegate == Some(true) {
        return Err(
            "Background subagents cannot delegate nested subagents; pass execution: \"foreground\" or omit delegate."
                .to_owned(),
        );
    }
    let implicit_implementer_base = input.role == SubagentRole::Implementer
        && input.caller_omitted_capabilities
        && requested.workspace_read
        && !requested.web
        && requested.mcp.is_empty()
        && requested.mcp_mutations.as_ref().is_none_or(Vec::is_empty);
    let declared = input.custom_definition.and_then(|d| d.capabilities.as_ref());
    let implicit_write = implicit_implementer_base && declared.and_then(|c| c.workspace_write) != Some(true);
    let implicit_shell = implicit_implementer_base && declared.and_then(|c| c.shell) != Some(true);
    let permission_allows = matches!(input.effective_permission, WorkspacePermission::Ask | WorkspacePermission::Full);
    let write_allowed = !input.read_only_generation && input.write_enabled && permission_allows;
    let shell_allowed = !input.read_only_generation && input.shell_enabled && input.shell_binary && permission_allows;
    let mut effective = requested.clone();
    effective.workspace_write = requested.workspace_write && (!implicit_write || write_allowed);
    effective.shell = Some(requested.shell == Some(true) && (!implicit_shell || shell_allowed));
    if effective.workspace_write && !write_allowed {
        return Err("Requested subagent workspace-write capability is unavailable.".to_owned());
    }
    if effective.shell == Some(true) && !shell_allowed {
        return Err("Requested subagent shell capability is unavailable.".to_owned());
    }
    if effective.web && !input.web_enabled {
        return Err("Requested subagent web capability is unavailable.".to_owned());
    }
    if effective.mcp_mutations.as_ref().is_some_and(|m| !m.is_empty()) && !input.mcp_mutations_enabled {
        return Err("Requested subagent MCP mutation capability is unavailable.".to_owned());
    }
    Ok(effective)
}

/// TS background `manage` retry / resume custom-agent identity gate: a prior custom-agent run
/// (manifest name or snapshot `agentName`) needs its manifest name and digest, and a snapshot
/// `agentName` that matches; otherwise the rerun fails closed. Returns `(name, digest)` to
/// re-resolve, or `None` for a run without a custom agent.
pub fn custom_agent_rerun_identity(
    manifest_name: Option<&str>,
    manifest_digest: Option<&str>,
    snapshot_agent_name: Option<&str>,
    verb: &str,
) -> Result<Option<(String, String)>, String> {
    if manifest_name.is_none() && snapshot_agent_name.is_none() {
        return Ok(None);
    }
    let incomplete = || {
        format!(
            "Cannot {verb} this custom-agent helper because its original custom agent identity or digest is incomplete. Launch a fresh run with the approved custom agent instead."
        )
    };
    let (Some(name), Some(digest)) = (manifest_name, manifest_digest) else {
        return Err(incomplete());
    };
    if snapshot_agent_name.is_some_and(|a| a != name) {
        return Err(incomplete());
    }
    Ok(Some((name.to_owned(), digest.to_owned())))
}

/// TS `params.expectedCustomAgentDigest` check after the single live-workspace
/// `resolveCustomAgent` read: a definition whose approved digest drifted fails closed.
pub fn check_custom_agent_rerun_digest(
    agent_name: &str,
    expected_digest: Option<&str>,
    resolved_digest: &str,
) -> Result<(), String> {
    if expected_digest.is_some_and(|d| d != resolved_digest) {
        return Err(format!(
            "Cannot re-run custom agent \"{agent_name}\" because its definition changed on disk. Launch a fresh run after reviewing the updated agent."
        ));
    }
    Ok(())
}
