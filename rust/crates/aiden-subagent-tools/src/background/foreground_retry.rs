//! `createSubagentRetryPreparationAdapterV2` (subagent-retry-v2.ts): the production retry
//! preparation for depth-1 foreground runs. Enforces `reusableAuthority: false`: every retry
//! re-reads live chat, workspace, permission, and model state, mints a fresh
//! `SubagentAuthorityV2` and an empty approval ledger, and never replays persisted grants.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_subagents::approval_v2::SubagentApprovalLedgerV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, ResolveSubagentCapabilitiesV2Input, SubagentAuthorityV2, SubagentBudgetV2,
    SubagentCapabilitySetV2, SubagentRolloutPolicyV2, WorkspaceEgressApproval, create_subagent_authority_v2,
    resolve_subagent_capabilities_v2,
};
use aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES;
use aiden_subagents::contracts::{
    MAX_SUBAGENT_LAUNCHES_PER_GENERATION, MAX_SUBAGENT_SUMMARY_CHARS, SubagentTaskRequest, SubagentTaskResult,
    SubagentTaskStatus,
};
use aiden_subagents::control_ipc::persisted_chat_workspace_id;
use aiden_subagents::control_v2::{
    ControlSettleHook, ControlSteerHook, SubagentControlHooks, SubagentControlRegistration,
};
use aiden_subagents::eligibility::is_acp_harness_provider;
use aiden_subagents::forked_context::{SubagentContextCapture, create_fresh_subagent_context};
use aiden_subagents::run_store_v2::{SubagentManifestProvenanceV2, SubagentPrivateRunManifestV2};
use aiden_subagents::safe_text::{collapse_subagent_text_to_single_line, sanitize_subagent_snapshot_text};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
    merge_monotonic_subagent_run_usage, parse_subagent_run_snapshot_v2,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::launch::{
    BackgroundApprovalPlan, LiveSubagentWorkspace, ResolvedSubagentModelRuntime, allocate_safe_subagent_id,
};
use crate::workflow::supervisor::{CHAT_SUBAGENT_TIME_LIMIT_MS, MAX_SUBAGENT_CHILD_TURNS};

const MAX_RETRY_ACTIVITY_CHARS: usize = 160;
const MAX_RETRY_WARNING_CHARS: usize = 240;
const MAX_RETRY_TERMINAL_MARKDOWN_CHARS: usize = 12_000;
/// subagent-child-policy.ts.
const MAX_SUBAGENT_CHILD_TOOL_CALLS: u32 = 64;
const MAX_SUBAGENT_CHILD_OUTPUT_CHARS: u32 = 120_000;
/// concurrency-gate.ts.
const MAX_QUEUED_SUBAGENT_CHILDREN: u32 = 32;

type AsyncFn<I, O> = Arc<dyn Fn(I) -> BoxFuture<'static, O> + Send + Sync>;

/// TS `SubagentRetryChatRecord`.
#[derive(Debug, Clone, Default)]
pub struct SubagentRetryChatRecord {
    pub id: String,
    pub workspace_id: Option<String>,
    pub bot_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    pub updated_at: i64,
    pub messages: Vec<Value>,
    /// What a lead chat allowed at most when it started this chat (`none`, `ask` or `full`).
    pub permission_limit: Option<String>,
}

/// TS `deps.store`.
#[derive(Clone)]
pub struct SubagentRetryStoreV2 {
    pub selection_v2: bool,
    pub reserve_run: AsyncFn<String, Result<(), String>>,
    pub release_run_reservation: Arc<dyn Fn(&str) + Send + Sync>,
    pub upsert: AsyncFn<(SubagentRunSnapshotV2, SubagentPrivateRunManifestV2), Result<(), String>>,
    pub has_acceptance_record: Option<AsyncFn<String, bool>>,
}

/// The live child the retry can steer or cancel (TS `SubagentRuntimeChild`).
#[derive(Clone)]
pub struct SubagentRetryLiveChild {
    pub steer: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub cancel: Arc<dyn Fn(String) + Send + Sync>,
}

/// TS `RunSubagentChildInput` as the retry adapter fills it.
#[derive(Clone)]
pub struct SubagentRetryChildInput {
    pub generation_id: String,
    pub chat_id: String,
    pub workspace_id: String,
    pub run_id: String,
    pub child_id: String,
    pub group_id: String,
    pub runtime: ResolvedSubagentModelRuntime,
    pub thinking_level: String,
    pub lsp_prepass_enabled: Option<bool>,
    /// TS `responseModelVerification` passed to `runChild`.
    pub response_model_verification: Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy>,
    pub workspace_root: String,
    pub permission: String,
    pub inherited_ceiling: Vec<String>,
    pub v2_authority: SubagentAuthorityV2,
    pub current_v2_authority: Arc<dyn Fn() -> Option<SubagentAuthorityV2> + Send + Sync>,
    pub workspace_write_approval: Option<BackgroundApprovalPlan>,
    pub context: SubagentContextCapture,
    pub request: SubagentTaskRequest,
    pub signal: CancellationToken,
    pub on_child_created: Arc<dyn Fn(SubagentRetryLiveChild) + Send + Sync>,
    pub on_starting: Arc<dyn Fn() + Send + Sync>,
    pub on_running: Arc<dyn Fn() + Send + Sync>,
}

/// TS `SubagentRetryPreparationDependenciesV2`.
#[derive(Clone)]
#[allow(clippy::type_complexity, reason = "dependency bag mirrors the TS deps object one callback per field")]
pub struct SubagentRetryPreparationDependenciesV2 {
    pub store: SubagentRetryStoreV2,
    /// TS `control.update(runId, snapshot)`.
    pub control_update: AsyncFn<(String, SubagentRunSnapshotV2), Result<SubagentRunSnapshotV2, String>>,
    pub get_chat: AsyncFn<String, Option<SubagentRetryChatRecord>>,
    pub get_workspace: AsyncFn<String, Option<LiveSubagentWorkspace>>,
    pub validate_workspace: AsyncFn<LiveSubagentWorkspace, Result<(), String>>,
    pub resolve_runtime: AsyncFn<(String, String, String), Result<ResolvedSubagentModelRuntime, String>>,
    pub run_child: AsyncFn<SubagentRetryChildInput, Result<SubagentTaskResult, String>>,
    pub resolve_lsp_prepass_enabled: Option<AsyncFn<(), bool>>,
    /// TS `resolveResponseModelVerification`: the live response-model verification settings
    /// (`aliases`; the expected provider/model are bound from the re-run's runtime).
    pub resolve_response_model_verification:
        Option<AsyncFn<(), Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy>>>,
    pub write_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub file_mutator_binary: Option<PathBuf>,
    /// TS `typeof deps.requestApproval === "function"`.
    pub has_request_approval: bool,
    /// Fork retries capture fresh bounded persisted context (TS `capturePersistedSubagentContext` /
    /// `capturePrunedSubagentContext`). `None` fails fork retries closed.
    pub capture_fork_context:
        Option<Arc<dyn Fn(&SubagentRetryChatRecord) -> Result<SubagentContextCapture, String> + Send + Sync>>,
    pub on_snapshot: Option<Arc<dyn Fn(SubagentRunSnapshotV2) + Send + Sync>>,
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

/// TS `SubagentRetryPreparationRequestV2`.
#[derive(Debug, Clone)]
pub struct SubagentRetryPreparationRequestV2 {
    pub source: SubagentRunSnapshotV2,
    pub retry_of_run_id: String,
    pub owner_document_id: String,
    pub run_id: String,
    pub child_id: String,
    pub group_id: String,
}

/// TS `SubagentRetryPreparationMainV2`.
pub struct SubagentRetryPreparationMainV2 {
    pub registration: SubagentControlRegistration,
    pub start: Box<dyn FnOnce(CancellationToken) + Send>,
}

fn strip_control_chars(value: &str, allow_newlines: bool) -> String {
    value
        .chars()
        .map(|c| {
            let code = c as u32;
            if allow_newlines && (code == 10 || code == 13) {
                c
            } else if code <= 31 || (127..=159).contains(&code) || code == 0x2028 || code == 0x2029 {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn project_retry_text(mut safe: String, max_chars: usize, marker: &str) -> Option<String> {
    for _ in 0..8 {
        if safe.chars().count() <= max_chars {
            break;
        }
        let end = max_chars.saturating_sub(marker.chars().count());
        let head: String = safe.chars().take(end).collect();
        safe = sanitize_subagent_snapshot_text(&format!("{head}{marker}")).trim().to_owned();
    }
    if safe.is_empty() || safe.chars().count() > max_chars || sanitize_subagent_snapshot_text(&safe) != safe {
        return None;
    }
    Some(safe)
}

fn project_retry_single_line(value: &str, max_chars: usize) -> Option<String> {
    let safe =
        sanitize_subagent_snapshot_text(&collapse_subagent_text_to_single_line(&strip_control_chars(value, false)))
            .trim()
            .to_owned();
    project_retry_text(safe, max_chars, "...")
}

fn project_retry_markdown(value: &str) -> Option<String> {
    let safe = sanitize_subagent_snapshot_text(&strip_control_chars(value, true)).trim().to_owned();
    project_retry_text(safe, MAX_RETRY_TERMINAL_MARKDOWN_CHARS, "\n\n... [report truncated]")
}

fn fallback_terminal_activity(state: SubagentRunStateV2) -> &'static str {
    match state {
        SubagentRunStateV2::Completed => "Retry completed.",
        SubagentRunStateV2::TimedOut => "Retry timed out.",
        SubagentRunStateV2::Stopped => "Stopped by owner.",
        SubagentRunStateV2::Interrupted => "Retry interrupted.",
        _ => "Retry failed.",
    }
}

fn cumulative_token_budget(context_window: Option<u64>) -> u64 {
    aiden_subagents::foreground_persistence::cumulative_subagent_token_budget(context_window)
}

/// A partial snapshot update (TS `advance(patch)`).
#[derive(Default)]
struct AdvancePatch {
    state: Option<SubagentRunStateV2>,
    /// `Some(None)` clears the activity (TS `activity: undefined`).
    activity: Option<Option<String>>,
    terminal_markdown: Option<String>,
    warnings: Option<Vec<String>>,
    extra: serde_json::Map<String, Value>,
}

enum PersistJob {
    Write(Box<SubagentRunSnapshotV2>),
    Flush(oneshot::Sender<Option<String>>),
}

struct RetryRunState {
    latest: Mutex<SubagentRunSnapshotV2>,
    authority_revoked: AtomicBool,
    started: AtomicBool,
    live_child: Mutex<Option<SubagentRetryLiveChild>>,
    ledger: Mutex<SubagentApprovalLedgerV2>,
    stop: CancellationToken,
    persist_tx: mpsc::UnboundedSender<PersistJob>,
}

/// TS `createSubagentRetryPreparationAdapterV2(deps)` (returned as a callable adapter).
#[derive(Clone)]
pub struct SubagentRetryPreparationAdapterV2 {
    deps: SubagentRetryPreparationDependenciesV2,
    /// TS `forkOverflowProfileRoot` with `subagentForkModeV2Enabled()`: fork retries capture a
    /// 64 KiB pruned context and persist its overflow sidecar under the retried run id.
    pruned_fork_overflow_root: Option<PathBuf>,
}

pub fn create_subagent_retry_preparation_adapter_v2(
    deps: SubagentRetryPreparationDependenciesV2,
) -> SubagentRetryPreparationAdapterV2 {
    SubagentRetryPreparationAdapterV2 { deps, pruned_fork_overflow_root: None }
}

impl SubagentRetryPreparationAdapterV2 {
    /// TS `forkOverflowProfileRoot` + V2 fork mode: a fork retry captures the pruned context
    /// (`capturePrunedSubagentContext`) and `ensureInitialPersisted` writes its overflow sidecar
    /// (`writePrunedForkOverflowSidecar`) before the first upsert, removing it again when that
    /// upsert fails. With fork mode V2 off the retry keeps the bounded persisted capture.
    #[must_use]
    pub fn with_pruned_fork_retry(mut self, profile_root: PathBuf, fork_mode_v2_enabled: bool) -> Self {
        self.pruned_fork_overflow_root = fork_mode_v2_enabled.then_some(profile_root);
        self
    }

    pub async fn prepare(
        &self,
        request: SubagentRetryPreparationRequestV2,
    ) -> Result<SubagentRetryPreparationMainV2, String> {
        let deps = &self.deps;
        if !deps.store.selection_v2 {
            return Err("Subagent retry requires V2 persistence.".to_owned());
        }
        let source = &request.source;
        if source.execution != SubagentExecutionModeV2::Foreground || source.depth != 1 {
            return Err("Subagent retry is only available for depth-1 foreground runs.".to_owned());
        }
        let has_record = match &deps.store.has_acceptance_record {
            Some(read) => read(source.run_id.clone()).await,
            None => false,
        };
        if source.acceptance_status.is_some() || has_record {
            return Err("Cannot retry this helper because its original acceptance gate specification is no longer available. Launch a new subagent with the gate instead.".to_owned());
        }
        if source.agent_name.is_some() {
            return Err("Cannot retry a custom-agent helper through the legacy foreground retry adapter; re-launch with the approved custom agent instead.".to_owned());
        }

        let chat = (deps.get_chat)(source.chat_id.clone()).await;
        let Some(chat) = chat.filter(|c| {
            c.id == source.chat_id
                && c.bot_id.is_none()
                && persisted_chat_workspace_id(c.workspace_id.as_deref()) == source.workspace_id
        }) else {
            return Err("Subagent retry chat is unavailable or changed workspace.".to_owned());
        };

        let workspace = (deps.get_workspace)(source.workspace_id.clone()).await;
        let within = |workspace: &LiveSubagentWorkspace| {
            crate::background::retry_resume::permission_within(&workspace.permission, chat.permission_limit.as_deref())
        };
        let Some(workspace) =
            workspace.filter(|w| w.folder_path.as_deref().is_some_and(|p| !p.is_empty()) && within(w) != "none")
        else {
            return Err("Subagent retry workspace access was revoked.".to_owned());
        };
        let permission = within(&workspace);
        (deps.validate_workspace)(workspace.clone()).await?;
        let folder_path = workspace.folder_path.clone().unwrap_or_default();

        let is_implementer = source.role == SubagentRole::Implementer;
        let write_enabled = deps.write_enabled.as_ref().is_some_and(|f| f());
        let write_available = is_implementer
            && write_enabled
            && (permission == "ask" || permission == "full")
            && deps.has_request_approval;
        if is_implementer && !write_available {
            return Err("Subagent implementer retry requires live workspace write permission and approvals.".to_owned());
        }

        let provider_id = source.provider_id.clone().or_else(|| chat.provider_id.clone()).filter(|p| !p.is_empty());
        let model_id = Some(source.model_id.clone()).filter(|m| !m.is_empty()).or_else(|| chat.model.clone());
        let (Some(provider_id), Some(model_id)) = (provider_id, model_id.filter(|m| !m.is_empty())) else {
            return Err("Subagent retry model binding is unavailable.".to_owned());
        };
        if is_acp_harness_provider(&provider_id) {
            return Err("Subagent retry is unavailable for ACP harness providers.".to_owned());
        }
        let runtime = (deps.resolve_runtime)((provider_id, model_id, chat.id.clone())).await?;
        if is_acp_harness_provider(&runtime.provider.id) {
            return Err("Subagent retry is unavailable for ACP harness providers.".to_owned());
        }
        let thinking_level =
            source.thinking_level.clone().or_else(|| chat.thinking_level.clone()).unwrap_or_else(|| "off".to_owned());

        // Retries never reuse a stale cached parent prefix (reusableAuthority: false).
        let mut pruned_overflow: Option<(PathBuf, Vec<aiden_subagents::forked_context::PrunedForkOverflowEntry>)> =
            None;
        let context_capture = if source.context == SubagentContextModeV2::Fork
            && let Some(root) = self.pruned_fork_overflow_root.as_ref()
        {
            let pruned = aiden_subagents::forked_context::capture_pruned_subagent_context_from_raw(
                &chat.id,
                &chat.messages,
                aiden_subagents::forked_context::MAX_PRUNED_FORK_BYTES,
                &[],
            )?;
            if !pruned.spilled_entries.is_empty() {
                pruned_overflow = Some((root.clone(), pruned.spilled_entries));
            }
            pruned.capture
        } else if source.context == SubagentContextModeV2::Fork {
            match &deps.capture_fork_context {
                Some(capture) => capture(&chat)?,
                None => return Err("Subagent retry context is unavailable.".to_owned()),
            }
        } else {
            create_fresh_subagent_context(&chat.id, &source.generation_id)?
        };
        if context_capture.chat_id != chat.id {
            return Err("Subagent retry context does not belong to this chat.".to_owned());
        }

        let issued_at = (deps.now)();
        if issued_at < 0 {
            return Err("Invalid subagent retry clock.".to_owned());
        }
        let deadline_ms = CHAT_SUBAGENT_TIME_LIMIT_MS;
        let requested = SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: write_available,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        };
        let capabilities = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
            requested: &requested,
            root: &requested,
            parent: &requested,
            role: &requested,
            rollout: SubagentRolloutPolicyV2 {
                background: false,
                fork: source.context == SubagentContextModeV2::Fork,
                workspace_write: write_available,
                shell: false,
                web: false,
                mcp: false,
                delegation: false,
            },
            user_grant: &requested,
            workspace_permission: &permission,
            workspace_egress_approval: if write_available {
                WorkspaceEgressApproval::PerCall
            } else {
                WorkspaceEgressApproval::Unavailable
            },
        })?;

        let uuid = deps.random_uuid.as_ref();
        let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: allocate_safe_subagent_id("grant", uuid)?,
            tree_root_id: allocate_safe_subagent_id("tree", uuid)?,
            run_id: request.run_id.clone(),
            parent_run_id: None,
            depth: 1,
            authority_revision: 1,
            generation_id: source.generation_id.clone(),
            chat_id: chat.id.clone(),
            workspace_id: workspace.id.clone(),
            workspace_revision: crate::file_mutation::workspace_write::subagent_workspace_revision_v2(
                &workspace.to_record(),
            ),
            owner_document_id: request.owner_document_id.clone(),
            provider_fingerprint: runtime.provider_fingerprint(),
            model_fingerprint: runtime.foreground_model_fingerprint(),
            context_revision: context_capture.revision_hash.clone(),
            execution: SubagentExecutionModeV2::Foreground,
            context: source.context,
            thinking_level: thinking_level.clone(),
            capabilities,
            budgets: SubagentBudgetV2 {
                deadline_ms,
                max_turns: MAX_SUBAGENT_CHILD_TURNS,
                max_tool_calls: MAX_SUBAGENT_CHILD_TOOL_CALLS,
                max_output_chars: (MAX_SUBAGENT_SUMMARY_CHARS as u32).max(MAX_SUBAGENT_CHILD_OUTPUT_CHARS),
                max_tokens: cumulative_token_budget(runtime.model.context_window),
                max_launches: MAX_SUBAGENT_LAUNCHES_PER_GENERATION as u32,
                max_depth: 1,
                max_active: if runtime.provider.deployment.as_deref() == Some("local") { 1 } else { 2 },
                max_queued: MAX_QUEUED_SUBAGENT_CHILDREN,
                max_network_operations: 1,
            },
            expires_at: issued_at + deadline_ms as i64,
        })?;

        let mut queued = json!({
            "version": 2,
            "runId": request.run_id,
            "groupId": request.group_id,
            "generationId": source.generation_id,
            "childId": request.child_id,
            "chatId": chat.id,
            "workspaceId": workspace.id,
            "revision": 1,
            "role": source.role,
            "label": source.label,
            "taskPreview": source.task_preview,
            "state": "queued",
            "activity": "Queued",
            "startedAt": issued_at,
            "updatedAt": issued_at,
            "modelId": runtime.model.id,
            "turns": 0,
            "tools": 0,
            "tokens": 0,
            "warnings": [],
            "depth": 1,
            "execution": "foreground",
            "context": source.context,
            "authorityRevision": authority.authority_revision,
            "retryOfRunId": request.retry_of_run_id,
        });
        if let Some(obj) = queued.as_object_mut() {
            if let Some(p) = &source.provider_id {
                obj.insert("providerId".to_owned(), Value::String(p.clone()));
            }
            if let Some(t) = &source.thinking_level {
                obj.insert("thinkingLevel".to_owned(), Value::String(t.clone()));
            }
            if let Some(sel) = &source.model_selection {
                obj.insert("modelSelection".to_owned(), serde_json::to_value(sel).unwrap_or(Value::Null));
            }
        }
        let queued_snapshot = parse_subagent_run_snapshot_v2(&queued)
            .ok_or_else(|| "Could not construct a valid subagent retry snapshot.".to_owned())?;

        let manifest = SubagentPrivateRunManifestV2 {
            version: 2,
            provenance: SubagentManifestProvenanceV2::V2Native,
            run_id: queued_snapshot.run_id.clone(),
            generation_id: queued_snapshot.generation_id.clone(),
            child_id: queued_snapshot.child_id.clone(),
            chat_id: queued_snapshot.chat_id.clone(),
            workspace_id: queued_snapshot.workspace_id.clone(),
            task: queued_snapshot.task_preview.clone(),
            reusable_authority: false,
            authority: Some(authority.clone()),
            output_schema_digest: None,
            structured_output_status: None,
            acceptance_policy_digest: None,
            acceptance_status: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        };

        let (persist_tx, persist_rx) = mpsc::unbounded_channel();
        let state = Arc::new(RetryRunState {
            latest: Mutex::new(queued_snapshot.clone()),
            authority_revoked: AtomicBool::new(false),
            started: AtomicBool::new(false),
            live_child: Mutex::new(None),
            ledger: Mutex::new(SubagentApprovalLedgerV2::with_clock(Arc::clone(&deps.now))),
            stop: CancellationToken::new(),
            persist_tx,
        });
        let overflow = pruned_overflow.map(|(root, entries)| {
            (
                root,
                aiden_subagents::forked_context::PrunedForkOverflowPayload {
                    version: 1,
                    chat_id: chat.id.clone(),
                    run_id: request.run_id.clone(),
                    created_at: issued_at,
                    total_spilled_bytes: entries.iter().map(|e| e.bytes).sum(),
                    entries,
                },
            )
        });
        tokio::spawn(persistence_worker(
            persist_rx,
            deps.store.clone(),
            deps.on_snapshot.clone(),
            queued_snapshot.clone(),
            manifest,
            overflow,
        ));

        let run_id = request.run_id.clone();
        let revoke_state = Arc::clone(&state);
        let revoke_run = run_id.clone();
        let stop_state = Arc::clone(&state);
        let stop_run = run_id.clone();
        let steer_state = Arc::clone(&state);
        let current_state = Arc::clone(&state);
        let settle_state = Arc::clone(&state);
        let on_snapshot_state = Arc::clone(&state);
        let steer: ControlSteerHook = Arc::new(move |instruction| {
            let child = steer_state.live_child.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let revoked = steer_state.authority_revoked.load(Ordering::Acquire);
            Box::pin(async move {
                match child.and_then(|c| c.steer) {
                    Some(steer) if !revoked => {
                        steer(instruction);
                        Ok(())
                    }
                    _ => Err("Subagent retry child is not active for steering.".to_owned()),
                }
            })
        });
        let settle: ControlSettleHook = Arc::new(move || {
            let tx = settle_state.persist_tx.clone();
            Box::pin(async move {
                let (done_tx, done_rx) = oneshot::channel();
                if tx.send(PersistJob::Flush(done_tx)).is_err() {
                    return Ok(());
                }
                match done_rx.await {
                    Ok(Some(error)) => Err(error),
                    _ => Ok(()),
                }
            })
        });
        let registration = SubagentControlRegistration {
            snapshot: queued_snapshot,
            owner_document_id: request.owner_document_id.clone(),
            hooks: SubagentControlHooks {
                revoke_approvals: Arc::new(move || {
                    revoke_state.authority_revoked.store(true, Ordering::Release);
                    revoke_state.ledger.lock().unwrap_or_else(PoisonError::into_inner).cancel_run(&revoke_run);
                }),
                revoke_approvals_fallible: None,
                stop: Arc::new(move || {
                    stop_state.authority_revoked.store(true, Ordering::Release);
                    stop_state.ledger.lock().unwrap_or_else(PoisonError::into_inner).cancel_run(&stop_run);
                    stop_state.stop.cancel();
                    let child = stop_state.live_child.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    if let Some(child) = child {
                        (child.cancel)("Subagent run stopped by its owner.".to_owned());
                    }
                    Ok(())
                }),
                steer: Some(steer),
                settle: Some(settle),
                current_snapshot: Some(Arc::new(move || {
                    Some(current_state.latest.lock().unwrap_or_else(PoisonError::into_inner).clone())
                })),
                on_snapshot: Some(Arc::new(move |control_snapshot: SubagentRunSnapshotV2| {
                    if control_snapshot.state == SubagentRunStateV2::Stopped {
                        persist(&on_snapshot_state, control_snapshot);
                    }
                })),
            },
        };

        let deps = Arc::new(self.deps.clone());
        let start_state = Arc::clone(&state);
        let start: Box<dyn FnOnce(CancellationToken) + Send> = Box::new(move |control_signal: CancellationToken| {
            start_state.started.store(true, Ordering::Release);
            let run_signal = CancellationToken::new();
            {
                let run_signal = run_signal.clone();
                let stop = start_state.stop.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        () = control_signal.cancelled() => run_signal.cancel(),
                        () = stop.cancelled() => run_signal.cancel(),
                        () = run_signal.cancelled() => {}
                    }
                });
            }
            let ctx = RetryChildContext {
                deps,
                state: start_state,
                request,
                runtime,
                thinking_level,
                folder_path,
                workspace,
                authority,
                context_capture,
                permission,
                write_available,
                run_signal,
            };
            tokio::spawn(run_retry_child(ctx));
        });
        Ok(SubagentRetryPreparationMainV2 { registration, start })
    }
}

struct RetryChildContext {
    deps: Arc<SubagentRetryPreparationDependenciesV2>,
    state: Arc<RetryRunState>,
    request: SubagentRetryPreparationRequestV2,
    runtime: ResolvedSubagentModelRuntime,
    thinking_level: String,
    folder_path: String,
    workspace: LiveSubagentWorkspace,
    /// The workspace's permission within the chat's limit.
    permission: String,
    authority: SubagentAuthorityV2,
    context_capture: SubagentContextCapture,
    write_available: bool,
    run_signal: CancellationToken,
}

fn persist(state: &RetryRunState, next: SubagentRunSnapshotV2) {
    *state.latest.lock().unwrap_or_else(PoisonError::into_inner) = next.clone();
    if !state.started.load(Ordering::Acquire) {
        return;
    }
    drop(state.persist_tx.send(PersistJob::Write(Box::new(next))));
}

async fn advance(
    deps: &SubagentRetryPreparationDependenciesV2,
    state: &RetryRunState,
    run_id: &str,
    patch: AdvancePatch,
) {
    let Some(next_state) = patch.state else { return };
    if state.authority_revoked.load(Ordering::Acquire) && next_state != SubagentRunStateV2::Stopped {
        return;
    }
    let latest = state.latest.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let at = latest.updated_at.max((deps.now)());
    let terminal = next_state.is_terminal();
    let Ok(Value::Object(mut base)) = serde_json::to_value(&latest) else { return };
    let fallback_base = base.clone();
    base.insert("state".to_owned(), serde_json::to_value(next_state).unwrap_or(Value::Null));
    for (k, v) in patch.extra {
        base.insert(k, v);
    }
    match &patch.activity {
        Some(Some(activity)) => match project_retry_single_line(activity, MAX_RETRY_ACTIVITY_CHARS) {
            Some(a) => {
                base.insert("activity".to_owned(), Value::String(a));
            }
            None => {
                base.remove("activity");
            }
        },
        Some(None) => {
            base.remove("activity");
        }
        None => {}
    }
    if let Some(markdown) = patch.terminal_markdown.as_deref().and_then(project_retry_markdown) {
        base.insert("terminalMarkdown".to_owned(), Value::String(markdown));
    }
    let warnings: Vec<String> = match patch.warnings {
        Some(raw) => raw.iter().filter_map(|w| project_retry_single_line(w, MAX_RETRY_WARNING_CHARS)).collect(),
        None => latest.warnings.clone(),
    };
    base.insert("warnings".to_owned(), json!(warnings));
    base.insert("revision".to_owned(), json!(latest.revision + 1));
    base.insert("updatedAt".to_owned(), json!(at));
    if terminal {
        base.insert("finishedAt".to_owned(), json!(at));
    }
    let candidate = parse_subagent_run_snapshot_v2(&Value::Object(base)).or_else(|| {
        if !terminal {
            return None;
        }
        let mut fb = fallback_base;
        fb.insert("state".to_owned(), serde_json::to_value(next_state).unwrap_or(Value::Null));
        fb.insert("activity".to_owned(), Value::String(fallback_terminal_activity(next_state).to_owned()));
        fb.insert("warnings".to_owned(), json!([]));
        fb.insert("revision".to_owned(), json!(latest.revision + 1));
        fb.insert("updatedAt".to_owned(), json!(at));
        fb.insert("finishedAt".to_owned(), json!(at));
        parse_subagent_run_snapshot_v2(&Value::Object(fb))
    });
    let Some(candidate) = candidate else { return };
    // Control may already have stopped the run concurrently.
    if let Ok(updated) = (deps.control_update)((run_id.to_owned(), candidate)).await {
        persist(state, updated);
    }
}

async fn persistence_worker(
    mut rx: mpsc::UnboundedReceiver<PersistJob>,
    store: SubagentRetryStoreV2,
    on_snapshot: Option<Arc<dyn Fn(SubagentRunSnapshotV2) + Send + Sync>>,
    queued: SubagentRunSnapshotV2,
    manifest: SubagentPrivateRunManifestV2,
    overflow: Option<(PathBuf, aiden_subagents::forked_context::PrunedForkOverflowPayload)>,
) {
    let mut initial_persisted = false;
    let mut error: Option<String> = None;
    while let Some(job) = rx.recv().await {
        match job {
            PersistJob::Flush(done) => {
                drop(done.send(error.clone()));
            }
            PersistJob::Write(next) => {
                let result: Result<(), String> = async {
                    if !initial_persisted {
                        (store.reserve_run)(queued.run_id.clone()).await?;
                        // TS `ensureInitialPersisted`: the overflow sidecar lands before the
                        // first upsert and is removed again when that upsert fails.
                        let mut overflow_written: Option<&PathBuf> = None;
                        if let Some((root, payload)) = overflow.as_ref() {
                            if let Err(e) =
                                aiden_subagents::forked_context::write_pruned_fork_overflow_sidecar(root, payload)
                            {
                                (store.release_run_reservation)(&queued.run_id);
                                return Err(e);
                            }
                            overflow_written = Some(root);
                        }
                        if let Err(e) = (store.upsert)((queued.clone(), manifest.clone())).await {
                            if let Some(root) = overflow_written {
                                drop(std::fs::remove_dir_all(
                                    aiden_subagents::forked_context::subagent_forks_root_dir(root).join(&queued.run_id),
                                ));
                            }
                            (store.release_run_reservation)(&queued.run_id);
                            return Err(e);
                        }
                        initial_persisted = true;
                        if let Some(cb) = &on_snapshot {
                            cb(queued.clone());
                        }
                    }
                    let next = *next;
                    if next != queued {
                        (store.upsert)((next.clone(), manifest.clone())).await?;
                        if let Some(cb) = &on_snapshot {
                            cb(next);
                        }
                    }
                    Ok(())
                }
                .await;
                if let Err(e) = result {
                    error.get_or_insert(e);
                }
            }
        }
    }
}

async fn run_retry_child(ctx: RetryChildContext) {
    let RetryChildContext {
        deps,
        state,
        request,
        runtime,
        thinking_level,
        folder_path,
        workspace,
        authority,
        context_capture,
        permission,
        write_available,
        run_signal,
    } = ctx;
    let source = &request.source;
    // TS `ensureInitialPersisted()` before the child starts.
    let initial = state.latest.lock().unwrap_or_else(PoisonError::into_inner).clone();
    drop(state.persist_tx.send(PersistJob::Write(Box::new(initial))));
    let (flush_tx, flush_rx) = oneshot::channel();
    drop(state.persist_tx.send(PersistJob::Flush(flush_tx)));
    let initial_failed = matches!(flush_rx.await, Ok(Some(_)));

    let outcome: Result<(), ()> = async {
        if initial_failed {
            return Err(());
        }
        if run_signal.is_cancelled() || state.authority_revoked.load(Ordering::Acquire) {
            return Ok(());
        }
        let response_model_verification = match &deps.resolve_response_model_verification {
            Some(resolve) => resolve(())
                .await
                .map(|policy| crate::background::retry_resume::bind_verification_to_runtime(policy, &runtime)),
            None => None,
        };
        let lsp_prepass_enabled = match &deps.resolve_lsp_prepass_enabled {
            Some(resolve) => Some(resolve(()).await),
            None => None,
        };
        let current_state = Arc::clone(&state);
        let current_authority = authority.clone();
        let created_state = Arc::clone(&state);
        let created_signal = run_signal.clone();
        let starting = (Arc::clone(&deps), Arc::clone(&state), request.run_id.clone());
        let running = (Arc::clone(&deps), Arc::clone(&state), request.run_id.clone());
        let plan = (write_available && deps.has_request_approval).then(|| BackgroundApprovalPlan {
            ledger: Arc::new(Mutex::new(SubagentApprovalLedgerV2::with_clock(Arc::clone(&deps.now)))),
            effective_workspace: workspace.clone(),
            parent_permission: permission.clone(),
            workspace_root: folder_path.clone(),
            child_id: request.child_id.clone(),
            child_label: source.label.clone(),
            implementer_run_grant: source.role == SubagentRole::Implementer,
            write_run_grant: None,
            shell_run_grant: None,
            file_mutator_binary: deps.file_mutator_binary.clone(),
            shell_binary: None,
            fail_closed_approvals: false,
        });
        let result = (deps.run_child)(SubagentRetryChildInput {
            generation_id: source.generation_id.clone(),
            chat_id: source.chat_id.clone(),
            workspace_id: workspace.id.clone(),
            run_id: request.run_id.clone(),
            child_id: request.child_id.clone(),
            group_id: request.group_id.clone(),
            runtime,
            thinking_level,
            lsp_prepass_enabled,
            response_model_verification,
            workspace_root: folder_path.clone(),
            permission: permission.clone(),
            inherited_ceiling: SUBAGENT_READ_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect(),
            v2_authority: authority.clone(),
            current_v2_authority: Arc::new(move || {
                (!current_state.authority_revoked.load(Ordering::Acquire)).then(|| current_authority.clone())
            }),
            workspace_write_approval: plan,
            context: context_capture,
            request: SubagentTaskRequest {
                previous_run_id: None,
                role: source.role,
                label: source.label.clone(),
                task: source.task_preview.clone(),
                max_turns: None,
                capabilities: None,
                model: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: None,
                agent: None,
            },
            signal: run_signal.clone(),
            on_child_created: Arc::new(move |child: SubagentRetryLiveChild| {
                if created_signal.is_cancelled() {
                    (child.cancel)("Subagent retry stopped.".to_owned());
                }
                *created_state.live_child.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
            }),
            on_starting: Arc::new(move || {
                let (deps, state, run_id) = starting.clone();
                tokio::spawn(async move {
                    let patch = AdvancePatch {
                        state: Some(SubagentRunStateV2::Starting),
                        activity: Some(Some("Starting retry".to_owned())),
                        ..Default::default()
                    };
                    advance(&deps, &state, &run_id, patch).await;
                });
            }),
            on_running: Arc::new(move || {
                let (deps, state, run_id) = running.clone();
                tokio::spawn(async move {
                    let patch = AdvancePatch {
                        state: Some(SubagentRunStateV2::Running),
                        activity: Some(Some("Running retry".to_owned())),
                        ..Default::default()
                    };
                    advance(&deps, &state, &run_id, patch).await;
                });
            }),
        })
        .await
        .map_err(|_| ())?;
        if !state.authority_revoked.load(Ordering::Acquire) {
            let latest = state.latest.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let mut extra = serde_json::Map::new();
            if let Some(usage) = result.usage.as_ref()
                && let Some(merged) = merge_monotonic_subagent_run_usage(latest.usage.as_ref(), Some(usage))
            {
                extra.insert("turns".to_owned(), json!(latest.turns.max(merged.turns)));
                extra.insert("tokens".to_owned(), json!(latest.tokens.max(merged.total_tokens)));
                extra.insert("usage".to_owned(), serde_json::to_value(&merged).unwrap_or(Value::Null));
            }
            let patch = AdvancePatch {
                state: Some(task_status_state(result.status)),
                activity: Some(None),
                terminal_markdown: (!result.summary.is_empty()).then(|| result.summary.clone()),
                warnings: result.warning.clone().map(|w| vec![w]),
                extra,
            };
            advance(&deps, &state, &request.run_id, patch).await;
        }
        Ok(())
    }
    .await;
    if outcome.is_err() && !state.authority_revoked.load(Ordering::Acquire) {
        let patch = AdvancePatch {
            state: Some(if run_signal.is_cancelled() {
                SubagentRunStateV2::Interrupted
            } else {
                SubagentRunStateV2::Failed
            }),
            activity: Some(None),
            warnings: Some(vec!["This helper couldn't finish.".to_owned()]),
            ..Default::default()
        };
        advance(&deps, &state, &request.run_id, patch).await;
    }
    state.authority_revoked.store(true, Ordering::Release);
    state.ledger.lock().unwrap_or_else(PoisonError::into_inner).cancel_run(&request.run_id);
    *state.live_child.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn task_status_state(status: SubagentTaskStatus) -> SubagentRunStateV2 {
    match status {
        SubagentTaskStatus::Completed => SubagentRunStateV2::Completed,
        SubagentTaskStatus::Failed => SubagentRunStateV2::Failed,
        SubagentTaskStatus::TimedOut => SubagentRunStateV2::TimedOut,
        SubagentTaskStatus::Interrupted => SubagentRunStateV2::Interrupted,
    }
}
