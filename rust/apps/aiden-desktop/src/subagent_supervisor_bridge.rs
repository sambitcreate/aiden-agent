//! Routes the desktop `subagent` tool's task batches through [`SubagentSupervisor`]
//! (`main/services/subagents/subagent-supervisor-core.ts` + `subagent-child-runner.ts`):
//! TS request parsing (`parseSubagentToolRequest`), launch/tree budgets, V2 authority minted per
//! run in `prepareRun`, the role system prompt and turn/output/protocol limits of
//! `runSubagentChild`, and child tools assembled by `buildProductionSubagentChildTools` from the
//! run's authority (workspace read, write/shell brokers with approvals, web proxy, MCP read vs
//! mutating scopes with the network-operation budget).
//!
//! Child of `subagents_ui` so it can reach [`DesktopSubagentRuntime`]'s private state.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_agent_core::AgentToolResult;
use aiden_pi_ai::{AssistantMessageEvent, Content, Message, MessageContent, StopReason, Tool, UserMessage};
use aiden_subagent_tools::child_harness::{SubagentChildHarness, SubagentChildHarnessSpec};
use aiden_subagent_tools::file_mutation::workspace_write::{
    SubagentWorkspaceWriteApprovalBrokerV2, WorkspaceWriteBeforeToolCallContext, WorkspaceWriteExecuteInput,
};
use aiden_subagent_tools::mcp::mutation::{
    McpMutationBeforeToolCallContext, McpMutationExecuteInput, SubagentMcpMutationBrokerV2,
    subagent_mcp_mutation_bindings_v2,
};
use aiden_subagent_tools::shell::broker::{ShellBeforeToolCallContext, ShellExecuteInput, SubagentShellBrokerV2};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentMcpToolScopeV2};
use aiden_subagents::child_runtime::{
    BuildProductionChildToolsInput, ProductionChildToolExecutors, SubagentBeforeToolCallDecision,
    SubagentChildEventListener, SubagentChildMessage, SubagentChildSession, SubagentChildSessionInput,
    SubagentChildSessionPolicy, SubagentChildSpec, SubagentChildTelemetrySink, SubagentWorkspaceWriteHook,
    build_production_subagent_child_tools, run_subagent_child_session,
};
use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, SubagentTaskRequest, SubagentTaskResult, parse_subagent_tool_request,
};
use aiden_subagents::event_projector::{SubagentEventProjector, SubagentEventProjectorOptions};
use aiden_subagents::follow_up::LoadedHelperConversation;
use aiden_subagents::foreground_persistence::{
    ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundPrepareOptions, ForegroundRuntimeIdentity,
    ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta, PrepareForegroundRunInput,
    upgrade_subagent_run_snapshot_v1_to_v2,
};
use aiden_subagents::forked_context::SubagentContextCapture;
use aiden_subagents::outbound_approval_v2::{
    OutboundBeforeToolCallContext, OutboundConsumeInput, SubagentOutboundApprovalBrokerV2,
    SubagentOutboundMcpBindingV2, SubagentOutboundToolBindingV2, SubagentOutboundToolKindV2,
};
use aiden_subagents::run_store_v2::SubagentPrivateRunManifestV2;
use aiden_subagents::supervisor::{
    BoxFuture, PrepareSupervisorRunInput, PreparedSubagentRunV2, SubagentSupervisor, SubagentSupervisorConfig,
    SupervisorChildInput, SupervisorChildTelemetry, SupervisorHelperContextLoader, SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshot, SubagentRunSnapshotV1,
};
use aiden_tools::subagent_coding::SubagentToolName;
use tokio_util::sync::CancellationToken;

use super::DesktopSubagentRuntime;
use crate::subagent_tools::child_grant::ChildGrant;
use crate::subagent_tools::child_mcp_read::ChildMcpReadTools;

// NOTE O-subcore6: desktop background runtime host (coordinator, lifecycle records, re-run/detach).
#[path = "subagent_background_host.rs"]
pub(super) mod background_host;

/// TS `wrapBackgroundNeedsAttentionApproval` around one lane's interactive requester: a
/// background child's mid-run approval moves its durable run to `needs_attention` (with the
/// bounded activity) while a person decides, honours the 30-minute window and the run's stop
/// signal, and moves the run back to `running` on settle. Foreground runs keep the plain
/// interactive callback.
type LaneApprovalFn<D> = Arc<
    dyn Fn(
            D,
            CancellationToken,
            String,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>>
        + Send
        + Sync,
>;

fn background_lane_approval<D: Send + 'static>(
    runtime: &Arc<DesktopSubagentRuntime>,
    run_id: &str,
    request: LaneApprovalFn<D>,
    summary_of: fn(&D) -> Option<String>,
) -> LaneApprovalFn<D> {
    use aiden_subagents::hybrid_approvals::{
        WrapBackgroundNeedsAttentionApprovalInput, wrap_background_needs_attention_approval,
    };
    let weak = Arc::downgrade(runtime);
    let (enter_weak, enter_run) = (weak.clone(), run_id.to_owned());
    let (resume_weak, resume_run) = (weak, run_id.to_owned());
    let wrapped = wrap_background_needs_attention_approval::<D>(WrapBackgroundNeedsAttentionApprovalInput {
        request_approval: Arc::new(move |descriptor, signal, owner| {
            let request = Arc::clone(&request);
            Box::pin(async move { request(descriptor, signal.unwrap_or_default(), owner).await })
        }),
        on_needs_attention: Arc::new(move |activity| {
            let host = enter_weak.upgrade().and_then(|rt| background_host::existing_host(&rt));
            let run_id = enter_run.clone();
            Box::pin(async move {
                let host = host.ok_or_else(|| "Background runtime is unavailable.".to_owned())?;
                host.coordinator().mark_needs_attention(&run_id, &activity).await.map(drop)
            })
        }),
        on_resumed: Arc::new(move || {
            let host = resume_weak.upgrade().and_then(|rt| background_host::existing_host(&rt));
            let run_id = resume_run.clone();
            Box::pin(async move {
                if let Some(host) = host {
                    drop(host.coordinator().resume_from_needs_attention(&run_id).await);
                }
            })
        }),
        without_inference_lease: None,
        pause_deadline: None,
        resume_deadline: None,
        timeout_ms: None,
        summary_of: Arc::new(summary_of),
    });
    Arc::new(move |descriptor, signal, owner| wrapped(descriptor, Some(signal), owner))
}

/// Supervisors are per parent generation (tree/launch budgets); keep the most recent ones.
const MAX_LIVE_SUPERVISORS: usize = 32;

fn to_aj(v: &serde_json::Value) -> aiden_json::Value {
    aiden_json::parse(&v.to_string()).unwrap_or(aiden_json::Value::Null)
}

fn to_sj(v: &aiden_json::Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(v)).unwrap_or(serde_json::Value::Null)
}

/// Run id -> the V2 authority minted for it in `prepare_run_v2`. Kept after the child settles so
/// the projector's terminal snapshot is still published (and persisted) as V2.
type RunAuthorities = Arc<Mutex<HashMap<String, SubagentAuthorityV2>>>;

/// TS persistence `allocatedWorktrees` / `worktreeSummaries`: a foreground run's isolated
/// managed worktree (its effective workspace root) and its latest summary.
#[derive(Clone)]
pub(crate) struct RunWorktree {
    root: std::path::PathBuf,
    /// `None` for a run that only borrows another run's worktree (the acceptance reviewer).
    summary: Option<aiden_subagents::wire::SubagentWorktreeSummary>,
}

/// Run id -> the foreground worktree allocated in `prepare_run_v2`.
pub(crate) type RunWorktrees = Arc<Mutex<HashMap<String, RunWorktree>>>;

/// Run id -> the approved custom agent a foreground run launched as (TS snapshot `agentName`).
pub(crate) type RunAgentNames = Arc<Mutex<HashMap<String, String>>>;

/// TS `implementerShellGrants`: the run-scoped shell grant an implementer's shell broker and its
/// acceptance host verifier share, so an Ask-mode shell approval also covers the verify command.
pub(crate) type RunShellGrants =
    Arc<Mutex<HashMap<String, Arc<aiden_approvals::subagent_run_grant::SubagentRunGrantV2>>>>;

/// TS `subagentPersistence.rendererSnapshot`: a run with a minted grant is published as the V2
/// snapshot its authority describes (execution, context, depth, authority revision), so
/// background runs keep `execution: "background"` and the V2 run store accepts them.
fn published_snapshot(
    snap: SubagentRunSnapshotV1,
    runtime: &DesktopSubagentRuntime,
    auths: &RunAuthorities,
    worktrees: &RunWorktrees,
    agent_names: &RunAgentNames,
) -> SubagentRunSnapshot {
    let auth = auths.lock().unwrap_or_else(PoisonError::into_inner).get(&snap.run_id).cloned();
    match auth {
        Some(auth) => {
            let mut v2 = upgrade_subagent_run_snapshot_v1_to_v2(&snap, &auth);
            // TS `rendererSnapshot`: `...(worktreeSummary ? { worktreeSummary } : {})`.
            if let Some(summary) = worktrees
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&snap.run_id)
                .and_then(|wt| wt.summary.clone())
            {
                v2.worktree_summary = Some(summary);
            }
            if let Some(name) = agent_names.lock().unwrap_or_else(PoisonError::into_inner).get(&snap.run_id) {
                v2.agent_name = Some(name.clone());
            }
            // TS `canonicalSnapshot`: the acceptance gate's `verifying` milestone and status.
            if let Some(progress) = runtime.acceptance_progress(&snap.run_id) {
                if progress.milestone == Some(aiden_subagents::wire::SubagentMilestoneKind::Verifying) {
                    let milestones = v2.milestones.get_or_insert_with(Vec::new);
                    if milestones.last() != Some(&aiden_subagents::wire::SubagentMilestoneKind::Verifying)
                        && milestones.len() < aiden_subagents::wire::MAX_SUBAGENT_MILESTONES
                    {
                        milestones.push(aiden_subagents::wire::SubagentMilestoneKind::Verifying);
                    }
                }
                v2.acceptance_status = progress.acceptance_status;
                v2.watchdog_status = progress.watchdog_status;
            }
            SubagentRunSnapshot::V2(Box::new(v2))
        }
        None => SubagentRunSnapshot::V1(Box::new(snap)),
    }
}

// ============================================================================
// The child's provider transport (`childStreamOptions(...).agentOptions.streamFn`).
// ============================================================================

/// The child harness's provider transport: every request goes through the inference owner
/// (`ElectronSubagentInferenceIsolation.wrap(streamFn)`) as the parent chat's (TS
/// `childStreamOptions` owner `{ kind: "chat", id: authority.chatId }`): it waits out usage
/// limits, rechecks the chat cap before every send and counts its spending to the chat
/// ([`crate::turns::generation::PiRuntime::stream_child_for_chat`]).
struct DesktopChildStream {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
    provider_id: String,
    model_id: String,
}

#[async_trait::async_trait]
impl aiden_agent_core::StreamFn for DesktopChildStream {
    async fn stream(
        &self,
        request: aiden_agent_core::StreamRequest,
    ) -> Result<aiden_agent_core::AssistantEventStream, aiden_agent_core::AgentError> {
        let Some(pi) = self.runtime.pi_runtime.get() else {
            return Err(aiden_agent_core::AgentError::new("Model runtime is not ready."));
        };
        // The request's system head (prompt + declared tool deltas) becomes the isolated
        // request's `systemPrompt` and `tools`, as pi's `Context` carries them.
        let system_prompt = aiden_pi_ai::transcript::current_system_message(&request.messages)
            .map(|system| match system.content {
                MessageContent::Text(text) => text,
                MessageContent::Blocks(blocks) => blocks
                    .iter()
                    .filter_map(|block| if let Content::Text(t) = block { Some(t.text.as_str()) } else { None })
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .unwrap_or_default();
        let tools: Vec<Tool> = aiden_pi_ai::transcript::current_tools(&request.messages);
        let messages: Vec<Message> =
            request.messages.into_iter().filter(|message| !matches!(message, Message::System(_))).collect();
        let (mut stream, abort) = crate::subagent_inference::stream_helper_call_for_chat(
            &pi,
            Some(&self.chat_id),
            &self.provider_id,
            &self.model_id,
            request.reasoning.as_deref(),
            system_prompt,
            messages,
            tools,
        )
        .map_err(aiden_agent_core::AgentError::new)?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
        let signal = request.signal.clone();
        let watch_abort = abort.clone();
        tokio::spawn(async move {
            signal.cancelled().await;
            watch_abort.abort();
        });
        std::thread::spawn(move || {
            while let Some(event) = stream.next_event() {
                if tx.send(event).is_err() {
                    abort.abort();
                    break;
                }
            }
        });
        Ok(Box::pin(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (e, rx)) })))
    }
}

/// A child whose harness could not be built (no model runtime yet, an unknown model): its
/// `prompt` fails with the reason, before any provider work.
struct UnavailableChildSession(String);

impl SubagentChildSession for UnavailableChildSession {
    fn subscribe(&self, _listener: SubagentChildEventListener) {}

    fn state_messages(&self) -> Vec<SubagentChildMessage> {
        Vec::new()
    }

    fn prompt<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { Err(self.0.clone()) })
    }

    fn cancel(&self) {}
}

/// The summary accounting of a helper's compactions (`createPiCompactionModels(childRuntime,
/// recordUsage, beforeSendRefusal)`): each finished summary counts to the parent chat's
/// spending (`spendingMeter.count`) and is recorded as `compaction` usage; the chat cap is
/// checked before every summary request.
fn child_summary_accounting(
    pi: &crate::turns::generation::PiRuntime,
    chat_id: &str,
    model: &aiden_pi_ai::Model,
    local: bool,
) -> (Option<aiden_compaction::SummaryAccounting>, Option<aiden_compaction::SummaryRefusal>) {
    let Some(bridge) = pi.usage_limit_bridge().filter(|_| !chat_id.is_empty()) else { return (None, None) };
    let owner = aiden_limits::spending_core::SpendingOwner::chat(chat_id);
    let recorder = bridge.limits.usage_recorder(pi.provider_book());
    let accounting: aiden_compaction::SummaryAccounting = {
        let spending = Arc::clone(&bridge.limits.spending);
        let owner = owner.clone();
        let model = model.clone();
        let clock = Arc::clone(&bridge.clock);
        Arc::new(move |message: aiden_pi_ai::AssistantMessage| {
            if !local {
                drop(spending.record(&owner, message.usage.cost.total));
            }
            recorder.record(&aiden_chat_orchestration::usage::ResponseUsage::from_assistant(
                &message,
                &model,
                local,
                "compaction",
                clock.now_ms() as f64,
            ));
            Box::pin(async {})
        })
    };
    let refusal: aiden_compaction::SummaryRefusal = {
        let spending = Arc::clone(&bridge.limits.spending);
        Arc::new(move || {
            let refusal = spending.refusal(&owner, None).ok().flatten();
            Box::pin(async move { refusal })
        })
    };
    (Some(accounting), Some(refusal))
}

// ============================================================================
// Write-broker hook + telemetry sink.
// ============================================================================

/// The child's `beforeToolCall` approval chain (TS child runner `decide()`): the workspace-write
/// broker first, then the outbound (web / read-only MCP) one-shot approval broker.
struct BrokerWriteHook {
    broker: Option<SubagentWorkspaceWriteApprovalBrokerV2>,
    outbound: Option<Arc<SubagentOutboundApprovalBrokerV2>>,
    signal: CancellationToken,
}

impl SubagentWorkspaceWriteHook for BrokerWriteHook {
    fn before_tool_call<'a>(
        &'a self,
        tool_call_id: String,
        tool_name: String,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Option<SubagentBeforeToolCallDecision>> {
        Box::pin(async move {
            if let Some(ref broker) = self.broker
                && let Some(blocked) = broker
                    .before_tool_call(
                        WorkspaceWriteBeforeToolCallContext {
                            tool_call_id: tool_call_id.clone(),
                            tool_name: tool_name.clone(),
                            args: to_aj(&args),
                        },
                        Some(&self.signal),
                    )
                    .await
            {
                return Some(SubagentBeforeToolCallDecision { block: true, reason: Some(blocked.reason) });
            }
            let outbound = self.outbound.as_ref()?;
            outbound
                .before_tool_call(
                    &OutboundBeforeToolCallContext { tool_call_id, tool_name, args },
                    Some(self.signal.clone()),
                )
                .await
                .map(|blocked| SubagentBeforeToolCallDecision { block: true, reason: Some(blocked.reason) })
        })
    }

    fn execute<'a>(
        &'a self,
        tool_call_id: String,
        tool_name: String,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<AgentToolResult, String>> {
        Box::pin(async move {
            let Some(ref broker) = self.broker else {
                return Err("Subagent workspace-write approval is unavailable.".to_owned());
            };
            let res = broker
                .execute(WorkspaceWriteExecuteInput {
                    tool_call_id,
                    tool_name,
                    arguments: to_aj(&args),
                    signal: Some(self.signal.clone()),
                })
                .await?;
            Ok(AgentToolResult::text(res.text))
        })
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(ref broker) = self.broker {
                broker.shutdown().await;
            }
        })
    }
}

struct ProjectorTelemetry {
    supervisor: Arc<SupervisorChildTelemetry>,
    projector: Arc<tokio::sync::Mutex<SubagentEventProjector>>,
    run_id: String,
}

impl SubagentChildTelemetrySink for ProjectorTelemetry {
    fn turn_started(&self) {
        self.supervisor.turn_started();
    }
    fn tool_started(&self, tool_name: &str) {
        self.supervisor.tool_started(tool_name);
    }
    fn text_delta(&self, delta: &str) {
        self.supervisor.text_delta(delta);
        if let Ok(p) = self.projector.try_lock() {
            let _ = p.record_text_delta(&self.run_id, delta);
        }
    }
    fn usage(&self, total_tokens: u64) {
        self.supervisor.usage(total_tokens);
        // TS `projector.usage(runId, message)`: live context reading + cumulative tokens.
        if let Ok(p) = self.projector.try_lock() {
            p.usage(&self.run_id, total_tokens);
        }
    }
}

// ============================================================================
// Transcript sink: persisted saves → saved helper transcript; live deltas → panel.
// ============================================================================

struct DesktopTranscriptSink {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
}

impl aiden_subagents::transcript_store::SubagentTranscriptSink for DesktopTranscriptSink {
    fn persist<'a>(
        &'a self,
        transcript: aiden_subagents::wire::SubagentTranscriptV1,
        _is_final: bool,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let wire = serde_json::to_value(&transcript).map_err(|e| e.to_string())?;
            let parsed = aiden_transcript_core::subagent_transcript::parse_subagent_transcript(&to_aj(&wire))
                .ok_or_else(|| "The helper transcript could not be saved.".to_owned())?;
            self.runtime.emit_transcript(&self.chat_id, parsed);
            Ok(())
        })
    }

    fn publish(&self, update: aiden_subagents::wire::SubagentTranscriptUpdateV1) {
        let wire = serde_json::to_value(&update).unwrap_or(serde_json::Value::Null);
        if let Some(u) = aiden_transcript_core::subagent_transcript::parse_subagent_transcript_update(&to_aj(&wire)) {
            self.runtime.emit_transcript_update(&self.chat_id, u);
        }
    }
}

// ============================================================================
// Supervisor hooks.
// ============================================================================

struct DesktopSupervisorHooks {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
    workspace_id: String,
    workspace_root: Option<std::path::PathBuf>,
    generation_id: String,
    execution: SubagentExecutionModeV2,
    projector: Arc<tokio::sync::Mutex<SubagentEventProjector>>,
    authorities: RunAuthorities,
    worktrees: RunWorktrees,
    agent_names: RunAgentNames,
    shell_grants: RunShellGrants,
    /// TS `entry.runGrants.writeRunGrant`: a background launch's upfront write run grant.
    write_grants: RunShellGrants,
    /// TS `execution.responseModelVerification` / the retry adapter's `responseModelVerification`:
    /// a re-run carries the check it resolved at launch. `None` resolves it live per child.
    pub(crate) pinned_response_model_verification:
        Option<aiden_subagents::child_runtime::SubagentResponseModelVerificationPolicy>,
    /// TS `createForegroundSubagentPersistenceV2(...)` for this generation: the only place a
    /// foreground helper's grant is minted, revalidated and revoked. `None` for background lanes
    /// (their grants come from the background launch) and chats without a workspace folder.
    pub(crate) foreground: Option<Arc<ForegroundSubagentPersistenceV2>>,
    /// TS `compactionEngine` / `compactionModelOverrides`: the saved preferences when this run
    /// was launched, which every child it starts compacts with.
    pub(crate) compaction: aiden_chat_orchestration::turn_compaction::TurnCompactionPreferences,
}

impl DesktopSupervisorHooks {
    /// TS `effectiveWorkspaceRoot`: the run's allocated worktree, else the chat's workspace.
    fn run_root(&self, run_id: &str) -> Option<std::path::PathBuf> {
        self.worktrees
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run_id)
            .map(|wt| wt.root.clone())
            .or_else(|| self.workspace_root.clone())
    }

    /// TS foreground persistence `prepareRun`: decides D4 isolation for a top-level foreground
    /// run and allocates its managed worktree.
    async fn allocate_foreground_worktree(
        &self,
        input: &PrepareSupervisorRunInput,
    ) -> Result<aiden_subagent_tools::worktree_manager::PreparedForegroundWorktree, String> {
        let tools = &self.runtime.subagent_tools;
        let manager = tools.worktree_manager().filter(|_| self.execution == SubagentExecutionModeV2::Foreground);
        let Some(manager) = manager else {
            return Ok(aiden_subagent_tools::worktree_manager::PreparedForegroundWorktree {
                allocation: None,
                warning: None,
            });
        };
        let request = aiden_subagent_tools::worktree_manager::ForegroundWorktreeRequest {
            run_id: input.identity.run_id.clone(),
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            workspace_folder: self.workspace_root.clone(),
            role: input.task.role,
            requested_capabilities: input.requested_capabilities.clone(),
            requested_mode: input.task.worktree.map(|w| w.mode),
            batch_concurrent_writers: input.batch_concurrent_writers,
            nested: input.parent_authority.is_some(),
            worktree_enabled: tools.worktree_enabled(),
        };
        aiden_subagent_tools::worktree_manager::prepare_foreground_worktree(&manager, &request).await
    }

    /// TS foreground persistence `prepareRun`: mints the run's grant through the generation's
    /// [`ForegroundSubagentPersistenceV2`] (real provider / model fingerprints, the turn's
    /// capability ceilings, depth-2 only from the exact live parent).
    async fn mint_authority(
        &self,
        input: &PrepareSupervisorRunInput,
        worktree_root: Option<&std::path::Path>,
    ) -> Result<Option<SubagentAuthorityV2>, String> {
        let Some(persistence) = self.foreground.as_ref() else {
            return Ok(None);
        };
        let tools = &self.runtime.subagent_tools;
        let root = worktree_root.or(self.workspace_root.as_deref());
        let Some(ws) = tools.resolve_workspace_record(&self.workspace_id, root) else {
            return Ok(None);
        };
        let child_model_override = input.resolved_model.as_ref().map(|model| ForegroundModelMeta {
            provider_id: model.provider_id.clone(),
            model_id: model.model_id.clone(),
            context_window: model.context_window,
            thinking_level: model.thinking_level.clone(),
        });
        let child_runtime = input.resolved_model.as_ref().map(|model| {
            foreground_runtime_identity(&self.runtime, &model.provider_id, &model.model_id, model.context_window)
        });
        let stop_fn = Arc::clone(&input.stop_fn);
        let stop_run = input.identity.run_id.clone();
        let prepared = persistence
            .prepare_run_with_options(
                PrepareForegroundRunInput {
                    run_id: input.identity.run_id.clone(),
                    group_id: input.identity.group_id.clone(),
                    child_id: input.identity.child_id.clone(),
                    task: input.task.clone(),
                    requested_capabilities: input.requested_capabilities.clone(),
                    context_mode: input.context_mode,
                    context_revision: input.context_revision.clone(),
                    deadline_ms: input.deadline_ms,
                    child_model_override,
                },
                ForegroundPrepareOptions {
                    parent_authority: input.parent_authority.clone(),
                    child_runtime,
                    // The run's effective workspace (its managed worktree when isolated).
                    workspace_revision_override: Some(
                        aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(&ws),
                    ),
                    stop: Some(Arc::new(move || stop_fn(stop_run.clone()))),
                    ..ForegroundPrepareOptions::default()
                },
            )
            .await?;
        Ok(prepared.authority)
    }

    fn history_for(&self, run_id: &str) -> Vec<Message> {
        self.runtime.histories.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned().unwrap_or_default()
    }

    fn seed_messages(&self, request: &SubagentTaskRequest, context: &SubagentContextCapture) -> Vec<Message> {
        if let Some(ref prev) = request.previous_run_id {
            return self.history_for(prev);
        }
        context
            .messages
            .iter()
            .filter_map(|m| match m.role.as_str() {
                "user" => Some(Message::User(UserMessage {
                    content: MessageContent::Text(m.content.clone()),
                    timestamp: m.created_at as f64,
                })),
                "assistant" => Some(Message::User(UserMessage {
                    content: MessageContent::Text(format!("[Earlier assistant reply]\n{}", m.content)),
                    timestamp: m.created_at as f64,
                })),
                _ => None,
            })
            .collect()
    }

    fn build_executors(
        &self,
        input: &SupervisorChildInput,
        auth: &SubagentAuthorityV2,
        signal: &CancellationToken,
    ) -> (ProductionChildToolExecutors, Option<Arc<dyn SubagentWorkspaceWriteHook>>, Vec<BrokerShutdown>) {
        let tools = &self.runtime.subagent_tools;
        let mut execs = ProductionChildToolExecutors::default();
        let mut shutdowns: Vec<BrokerShutdown> = Vec::new();
        let run_root = self.run_root(&input.identity.run_id);
        let ws = tools.resolve_workspace_record(&self.workspace_id, run_root.as_deref());
        let label = input.request.label.clone();
        let child_id = input.identity.child_id.clone();

        let authorities = Arc::clone(&self.authorities);
        let foreground = self.foreground.clone();
        let mut current: aiden_subagent_tools::shell::broker::ShellCurrentAuthorityFn = Arc::new(move |run_id| {
            let launched = authorities.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned()?;
            match foreground.as_ref() {
                Some(foreground) => foreground.live_authority_for(&launched),
                None => Some(launched),
            }
        });
        if self.execution == SubagentExecutionModeV2::Background
            && let Some(host) = background_host::existing_host(&self.runtime)
        {
            current = host.live_authorities().live_current_authority(current);
        }
        // Every tool that reaches outside asks this before each call.
        let grant = ChildGrant::new(auth.clone(), current, input.consume_network_operation.clone());

        let mut write_broker: Option<SubagentWorkspaceWriteApprovalBrokerV2> = None;
        if auth.capabilities.workspace_write
            && let Some(ref ws) = ws
        {
            let mut approval = tools.write_approval_callback(self.generation_id.clone());
            if self.execution == SubagentExecutionModeV2::Background {
                approval = background_lane_approval(&self.runtime, &input.identity.run_id, approval, |d| {
                    Some(d.summary.clone())
                });
            }
            // TS `preGrantedRunGrant: entry.runGrants.writeRunGrant` (background launches).
            let pre_granted =
                self.write_grants.lock().unwrap_or_else(PoisonError::into_inner).get(&input.identity.run_id).cloned();
            if let Ok(broker) = tools.create_workspace_write_broker_with_grant(
                &grant,
                child_id.clone(),
                label.clone(),
                ws.clone(),
                approval,
                Some(signal.clone()),
                pre_granted,
            ) {
                write_broker = Some(broker);
            }
        }

        if auth.capabilities.shell
            && let Some(ref ws) = ws
        {
            let mut approval = tools.shell_approval_callback(self.generation_id.clone());
            if self.execution == SubagentExecutionModeV2::Background {
                approval = background_lane_approval(&self.runtime, &input.identity.run_id, approval, |d| {
                    Some(d.summary.clone())
                });
            }
            // TS `sharedShellGrant`: an implementer's shell approval also covers its acceptance
            // verify command (the host verifier holds the same grant).
            // A background launch's upfront shell grant (TS `preGrantedRunGrant:
            // entry.runGrants.shellRunGrant`) is already in the map for any role.
            let shared_grant = {
                let mut grants = self.shell_grants.lock().unwrap_or_else(PoisonError::into_inner);
                match grants.get(&input.identity.run_id) {
                    Some(grant) => Some(Arc::clone(grant)),
                    None if input.request.role == aiden_subagents::wire::SubagentRole::Implementer => {
                        match self.foreground.as_ref() {
                            // TS `sharedShellGrant`: the persistence's one run-scoped grant (Full
                            // only when the run's workspace and the turn are both Full).
                            Some(foreground) => foreground.implementer_shell_grant(
                                &input.identity.run_id,
                                workspace_permission_str(ws.permission),
                            ),
                            None => Some(Arc::clone(
                                grants
                                    .entry(input.identity.run_id.clone())
                                    .or_insert_with(|| tools.implementer_shell_run_grant(auth, ws)),
                            )),
                        }
                    }
                    None => None,
                }
            };
            if let Ok(broker) = tools.create_shell_broker_with_grant(
                &grant,
                child_id.clone(),
                label.clone(),
                ws.clone(),
                approval,
                Some(signal.clone()),
                shared_grant,
            ) {
                let broker = Arc::new(broker);
                let sig = signal.clone();
                let b = Arc::clone(&broker);
                execs.run_command = Some(Arc::new(move |call_id, args| {
                    let b = Arc::clone(&b);
                    let sig = sig.clone();
                    Box::pin(async move {
                        let aj = to_aj(&args);
                        if let Some(blocked) = b
                            .before_tool_call(
                                ShellBeforeToolCallContext {
                                    tool_call_id: call_id.clone(),
                                    tool_name: "run_command".to_owned(),
                                    arguments: aj.clone(),
                                },
                                Some(&sig),
                            )
                            .await
                        {
                            return Err(blocked.reason);
                        }
                        let res = b
                            .execute(ShellExecuteInput {
                                tool_call_id: call_id,
                                tool_name: "run_command".to_owned(),
                                arguments: aj,
                                signal: Some(sig),
                            })
                            .await?;
                        if res.is_error { Err(res.text) } else { Ok(AgentToolResult::text(res.text)) }
                    })
                }));
                shutdowns.push(BrokerShutdown::Shell(broker));
            }
        }

        // TS `prepareOutboundApproval`: every exact child web / read-only MCP call gets one
        // owner-bound, one-shot person approval (`createSubagentOutboundApprovalBrokerV2`); with
        // no broker the child fails closed ("Subagent outbound approval is unavailable.").
        let outbound_bindings = subagent_outbound_bindings(auth);
        let outbound: Option<Arc<SubagentOutboundApprovalBrokerV2>> = if outbound_bindings.is_empty() {
            None
        } else {
            let mut approval = tools.outbound_approval_callback(self.generation_id.clone());
            if self.execution == SubagentExecutionModeV2::Background {
                approval = background_lane_approval(&self.runtime, &input.identity.run_id, approval, |d| {
                    Some(d.summary.clone())
                });
            }
            let request: aiden_subagents::outbound_approval_v2::RequestOutboundApprovalFn =
                Arc::new(move |prompt, cancel, owner| approval(prompt, cancel.unwrap_or_default(), owner));
            tools
                .create_outbound_approval_broker(
                    auth.clone(),
                    child_id.clone(),
                    outbound_bindings,
                    grant.current(),
                    request,
                )
                .ok()
                .map(Arc::new)
        };
        let consume_outbound = |outbound: &Option<Arc<SubagentOutboundApprovalBrokerV2>>,
                                call_id: &str,
                                tool_name: &str,
                                args: &serde_json::Value|
         -> Result<(), String> {
            let Some(broker) = outbound else {
                return Err("Subagent outbound approval is unavailable.".to_owned());
            };
            broker.consume(&OutboundConsumeInput {
                tool_call_id: call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                arguments: args.clone(),
            })
        };

        if auth.capabilities.web
            && let Some(web) = tools.create_web_proxy_tool(&grant)
        {
            let web = Arc::new(web);
            let sig = signal.clone();
            let outbound = outbound.clone();
            execs.web_search = Some(Arc::new(move |call_id, args| {
                let web = Arc::clone(&web);
                let sig = sig.clone();
                let consumed = consume_outbound(&outbound, &call_id, "web_search", &args);
                Box::pin(async move {
                    consumed?;
                    web.execute(&to_aj(&args), Some(&sig)).await.map(AgentToolResult::text)
                })
            }));
        }

        if !auth.capabilities.mcp.is_empty() {
            let read_scopes: Vec<_> = auth
                .capabilities
                .mcp
                .iter()
                .map(|s| {
                    let mut s = s.clone();
                    s.tools.retain(|t| matches!(t, SubagentMcpToolScopeV2::Read { .. }));
                    s
                })
                .filter(|s| !s.tools.is_empty())
                .collect();
            let has_mutations = auth
                .capabilities
                .mcp
                .iter()
                .any(|s| s.tools.iter().any(|t| matches!(t, SubagentMcpToolScopeV2::Mutating { .. })));
            let mutation_broker: Option<Arc<SubagentMcpMutationBrokerV2>> = has_mutations
                .then(|| {
                    let mut approval = tools.mcp_mutation_approval_callback(self.generation_id.clone());
                    if self.execution == SubagentExecutionModeV2::Background {
                        approval = background_lane_approval(&self.runtime, &input.identity.run_id, approval, |d| {
                            Some(d.summary.clone())
                        });
                    }
                    tools
                        .create_mcp_mutation_broker(
                            &grant,
                            child_id.clone(),
                            label.clone(),
                            subagent_mcp_mutation_bindings_v2(&auth.capabilities.mcp, |server, tool| {
                                format!("mcp__{server}__{tool}")
                            }),
                            approval,
                            Some(signal.clone()),
                        )
                        .ok()
                        .map(Arc::new)
                })
                .flatten();
            if let Some(ref b) = mutation_broker {
                shutdowns.push(BrokerShutdown::Mcp(Arc::clone(b)));
            }
            let sig = signal.clone();
            let read_tools = Arc::new(ChildMcpReadTools::new(Arc::clone(tools), grant, read_scopes, signal.clone()));
            let outbound = outbound.clone();
            execs.mcp_tool = Some(Arc::new(move |server_id, remote_name, call_id, args| {
                let sig = sig.clone();
                let read_tools = Arc::clone(&read_tools);
                let mutation_broker = mutation_broker.clone();
                // TS: the outbound one-shot approval is consumed as the read tool executes.
                let consumed = read_tools
                    .grants(&server_id, &remote_name)
                    .then(|| consume_outbound(&outbound, &call_id, &format!("mcp__{server_id}__{remote_name}"), &args));
                Box::pin(async move {
                    if let Some(consumed) = consumed {
                        consumed?;
                        let tool = read_tools.tool(&server_id, &remote_name).await?;
                        return tool
                            .execute(&to_aj(&args), Some(&sig))
                            .await
                            .map(AgentToolResult::text)
                            .map_err(|e| e.message);
                    }
                    let Some(broker) = mutation_broker else {
                        return Err("Subagent MCP mutation broker is unavailable.".to_owned());
                    };
                    let tool_name = format!("mcp__{server_id}__{remote_name}");
                    if let Some(blocked) = broker
                        .before_tool_call(
                            McpMutationBeforeToolCallContext {
                                tool_call_id: call_id.clone(),
                                tool_name: tool_name.clone(),
                                args: to_aj(&args),
                            },
                            Some(&sig),
                        )
                        .await
                    {
                        return Err(blocked.reason);
                    }
                    broker
                        .execute(McpMutationExecuteInput {
                            tool_call_id: call_id,
                            tool_name,
                            arguments: to_aj(&args),
                            signal: Some(sig),
                        })
                        .await
                        .map(AgentToolResult::text)
                })
            }));
        }
        let write_hook: Option<Arc<dyn SubagentWorkspaceWriteHook>> = (write_broker.is_some() || outbound.is_some())
            .then(|| Arc::new(BrokerWriteHook { broker: write_broker, outbound, signal: signal.clone() }) as _);
        (execs, write_hook, shutdowns)
    }
}

/// TS `assembleSubagentTools` `outboundApprovalBindings`: `web_search` when web is granted, and
/// one binding per read-only MCP tool (`mcp__<server>__<tool>`, the child tool name).
fn subagent_outbound_bindings(auth: &SubagentAuthorityV2) -> Vec<SubagentOutboundToolBindingV2> {
    let mut bindings = Vec::new();
    if auth.capabilities.web {
        bindings.push(SubagentOutboundToolBindingV2 {
            tool_name: "web_search".to_owned(),
            kind: SubagentOutboundToolKindV2::Web,
            mcp: None,
        });
    }
    for scope in &auth.capabilities.mcp {
        for tool in scope.tools.iter().filter(|t| matches!(t, SubagentMcpToolScopeV2::Read { .. })) {
            bindings.push(SubagentOutboundToolBindingV2 {
                tool_name: format!("mcp__{}__{}", scope.server_id, tool.tool_name()),
                kind: SubagentOutboundToolKindV2::Mcp,
                mcp: Some(SubagentOutboundMcpBindingV2 {
                    server_id: scope.server_id.clone(),
                    connection_fingerprint: scope.connection_fingerprint.clone(),
                    tool: tool.clone(),
                }),
            });
        }
    }
    bindings
}

enum BrokerShutdown {
    Shell(Arc<SubagentShellBrokerV2>),
    Mcp(Arc<SubagentMcpMutationBrokerV2>),
}

/// `WatchdogModelCaller` over the desktop model runtime: a tool-free, single-turn call.
fn pi_watchdog_caller(
    runtime: Arc<DesktopSubagentRuntime>,
) -> aiden_subagent_tools::watchdog::runner::WatchdogModelCaller {
    use aiden_subagent_tools::watchdog::runner::WatchdogModelResponse;
    Arc::new(move |req, signal| {
        let runtime = Arc::clone(&runtime);
        Box::pin(async move {
            let pi = runtime.pi_runtime.get().ok_or("Model runtime is not ready.")?;
            let messages = vec![Message::User(UserMessage {
                content: MessageContent::Text(req.user_prompt),
                timestamp: runtime.subagent_tools.now_ms() as f64,
            })];
            // TS wraps the Watchdog's stream with the same inference isolation.
            let (mut stream, abort) = crate::subagent_inference::stream_helper_call(
                &pi,
                &req.provider_id,
                &req.model_id,
                None,
                req.system_prompt,
                messages,
                Vec::new(),
            )?;
            let reader = tokio::task::spawn_blocking(move || {
                let mut last: Option<(aiden_pi_ai::AssistantMessage, StopReason)> = None;
                let poll = std::time::Duration::from_millis(25);
                loop {
                    if signal.is_cancelled() {
                        abort.abort();
                        break;
                    }
                    let ev = match stream.next_event_timeout(poll) {
                        Ok(Some(ev)) => ev,
                        Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    };
                    match ev {
                        AssistantMessageEvent::Done { reason, message } => last = Some((message, reason)),
                        AssistantMessageEvent::Error { reason, error } => last = Some((error, reason)),
                        _ => {}
                    }
                }
                last
            });
            let Some((msg, stop)) = reader.await.map_err(|e| e.to_string())? else {
                return Ok(WatchdogModelResponse {
                    observed_model: None,
                    stop_reason: "aborted".to_owned(),
                    text: String::new(),
                    had_tool_calls: false,
                });
            };
            let text = msg
                .content
                .iter()
                .filter_map(|c| if let Content::Text(t) = c { Some(t.text.as_str()) } else { None })
                .collect::<Vec<_>>()
                .join("");
            let had_tool_calls = msg.content.iter().any(|c| matches!(c, Content::ToolCall(_)));
            let stop_reason = match stop {
                StopReason::Error => "error",
                StopReason::Aborted => "aborted",
                StopReason::Length => "length",
                StopReason::ToolUse => "toolUse",
                _ => "stop",
            };
            Ok(WatchdogModelResponse {
                observed_model: msg.response_model.clone().or_else(|| Some(msg.model.clone())),
                stop_reason: stop_reason.to_owned(),
                text,
                had_tool_calls,
            })
        })
    })
}

impl DesktopSupervisorHooks {
    /// TS `createForegroundSubagentPersistenceV2({ acceptanceGatesEnabled,
    /// acceptanceReviewerAvailable })` `acceptancePolicyDigests`: the desktop installs the
    /// read-only acceptance reviewer whenever gates are enabled, so an active policy is pinned.
    fn foreground_acceptance_policy_digest(
        &self,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> Option<String> {
        let env = self.runtime.subagent_tools.env_map();
        let gates_enabled = aiden_subagents::feature_flag::subagent_acceptance_gates_enabled(env);
        aiden_subagents::foreground_persistence::foreground_acceptance_policy_digest(
            task,
            authority,
            gates_enabled,
            aiden_subagents::feature_flag::subagent_child_shell_enabled(env)
                && self.runtime.subagent_tools.run_store_v2.is_some(),
            gates_enabled,
        )
    }

    /// TS `preparedRun.acceptanceHostShell` (shell enabled, V2 store, a workspace root),
    /// `runAcceptanceReviewer` (gates available) and `recordAcceptance` (V2 store:
    /// `upsertAcceptanceRecord`).
    fn install_acceptance_collaborators(
        &self,
        deps: &mut aiden_subagents::supervisor::SupervisorAcceptanceDependencies,
        env: &HashMap<String, String>,
        run_id: &str,
    ) {
        if deps.gates_disabled {
            return;
        }
        let tools = &self.runtime.subagent_tools;
        // The reviewer runs its fresh read-only child through this same production child path.
        deps.run_reviewer = Some(Arc::new(DesktopAcceptanceReviewer {
            hooks: Arc::new(DesktopSupervisorHooks {
                runtime: Arc::clone(&self.runtime),
                chat_id: self.chat_id.clone(),
                workspace_id: self.workspace_id.clone(),
                workspace_root: self.workspace_root.clone(),
                generation_id: self.generation_id.clone(),
                execution: SubagentExecutionModeV2::Foreground,
                projector: Arc::clone(&self.projector),
                authorities: Arc::clone(&self.authorities),
                worktrees: Arc::clone(&self.worktrees),
                agent_names: Arc::clone(&self.agent_names),
                shell_grants: Arc::clone(&self.shell_grants),
                write_grants: Arc::clone(&self.write_grants),
                pinned_response_model_verification: self.pinned_response_model_verification.clone(),
                foreground: self.foreground.clone(),
                compaction: self.compaction.clone(),
            }),
        }));
        if let Some(store) = tools.run_store_v2.clone() {
            // TS `recordAcceptance: async (record) => upsertAcceptanceRecord(record)`: the gate
            // awaits each write in emission order (pending -> pending_review -> terminal), so the
            // store's monotonic check holds and the run settles only after its record is saved.
            deps.record_acceptance = Some(Arc::new(move |record| {
                let store = store.clone();
                Box::pin(async move {
                    drop(store.upsert_acceptance_record(record).await);
                })
            }));
        }
        // The verify command runs in the run's effective workspace (its worktree when isolated).
        let run_root = self.run_root(run_id);
        let ws = tools.resolve_workspace_record(&self.workspace_id, run_root.as_deref());
        if aiden_subagents::feature_flag::subagent_child_shell_enabled(env)
            && tools.run_store_v2.is_some()
            && let Some(ws) = ws
            && ws.folder_path.is_some()
        {
            let authorities = Arc::clone(&self.authorities);
            let current: aiden_subagent_tools::shell::broker::ShellCurrentAuthorityFn =
                Arc::new(move |run_id| authorities.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned());
            let mut current = current;
            let mut approval = tools.shell_approval_callback(self.generation_id.clone());
            if self.execution == SubagentExecutionModeV2::Background {
                // Detached runs answer host-gate approvals through the needs-attention path.
                approval = background_lane_approval(&self.runtime, run_id, approval, |d| Some(d.summary.clone()));
                // TS runtime-core `liveAcceptanceHostShell`: a Stop revokes the run's live
                // authority, so a verify approved afterwards never dispatches.
                if let Some(host) = background_host::existing_host(&self.runtime) {
                    current = host.live_authorities().live_current_authority(current);
                }
            }
            let parent = Some(ws.permission);
            let pre_granted = self.shell_grants.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned();
            deps.host_verifier =
                Some(Arc::new(tools.create_acceptance_host_verifier(ws, parent, current, approval, pre_granted)));
        }
    }
}

/// TS `runAcceptanceReviewer`: a fresh-context, read-only reviewer child run through the same
/// production child path; fails closed when workspace access was revoked.
struct DesktopAcceptanceReviewer {
    hooks: Arc<DesktopSupervisorHooks>,
}

impl aiden_subagents::acceptance::SubagentAcceptanceReviewerRunnerV2 for DesktopAcceptanceReviewer {
    fn run<'a>(
        &'a self,
        input: aiden_subagents::acceptance::SubagentAcceptanceReviewerDispatchInput,
    ) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        Box::pin(async move {
            let hooks = &self.hooks;
            let tools = &hooks.runtime.subagent_tools;
            let live = tools.resolve_workspace_record(
                &input.authority.workspace_id,
                Some(std::path::Path::new(&input.workspace_root)),
            );
            if live.is_none_or(|ws| {
                ws.permission == aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission::Read
            }) {
                return Err("Workspace access has been revoked; acceptance reviewer cannot inspect files.".to_owned());
            }
            let fresh = aiden_subagents::forked_context::create_fresh_subagent_context(
                &input.authority.chat_id,
                &input.authority.generation_id,
            )?;
            let (_, provider_id, model_id) = hooks.runtime.turn_context(&hooks.chat_id);
            let run_id = input.reviewer_run_id.clone();
            let signal = input.signal.clone();
            // The reviewer inspects the reviewed run's effective workspace (its worktree).
            let reviewed_root = std::path::PathBuf::from(&input.workspace_root);
            let borrowed = !input.workspace_root.is_empty() && hooks.workspace_root.as_ref() != Some(&reviewed_root);
            if borrowed {
                hooks
                    .worktrees
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(run_id.clone(), RunWorktree { root: reviewed_root, summary: None });
            }
            let result = hooks
                .run_child(SupervisorChildInput {
                    identity: aiden_subagents::supervisor::SubagentRunIdentity {
                        run_id: run_id.clone(),
                        group_id: format!("accept-review-{run_id}"),
                        child_id: format!("child-{run_id}"),
                    },
                    max_turns: input.authority.budgets.max_turns,
                    deadline_ms: input.authority.budgets.deadline_ms,
                    request: input.request,
                    context: fresh,
                    provider_id,
                    model_id,
                    thinking_level: input.thinking_level,
                    authority: Some(input.authority),
                    stop_flag: Arc::new(AtomicBool::new(false)),
                    signal: signal.clone(),
                    cancel_reason: Arc::new(Mutex::new(None)),
                    compaction_engine: None,
                    workspace_root: input.workspace_root,
                    // Reviewer role + read-only V2 authority lock writes/shell/web/MCP/delegation off.
                    permission: "ask".to_owned(),
                    telemetry: Arc::new(aiden_subagents::supervisor::SupervisorChildTelemetry::standalone(
                        &run_id, signal,
                    )),
                    consume_network_operation: None,
                    execute_nested: None,
                    transcript: None,
                    on_cleanup_failure: Arc::new(|| {}),
                    model_selection: None,
                    steer_slot: aiden_subagents::supervisor::ChildSteerSlot::default(),
                    custom_agent: None,
                    watchdog: None,
                    read_tool_ceiling: None,
                    allowed_write_tools: None,
                    agent_profile: None,
                    acceptance_attestation_required: false,
                    contact_supervisor: None,
                    cached_fork: None,
                })
                .await;
            if borrowed {
                hooks.worktrees.lock().unwrap_or_else(PoisonError::into_inner).remove(&run_id);
            }
            result
        })
    }
}

impl DesktopSupervisorHooks {
    /// TS `createWatchdogController({ ... })` for one prepared depth-1 run: built before the
    /// child starts so mid-run checks, the boundary review and a detach share one controller.
    pub(crate) fn prepared_watchdog_controller(
        &self,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> Option<Arc<aiden_subagent_tools::watchdog::runner::SubagentWatchdogController>> {
        use aiden_subagent_tools::watchdog::runner::{RunSubagentWatchdogCallInput, run_subagent_watchdog_call};
        let tools = &self.runtime.subagent_tools;
        // TS: `createWatchdogController` only for depth-1, non-Bot runs with a workspace; the
        // canonical workspace root (never a child worktree) resolves approved WATCHDOG.md.
        let root = self.workspace_root.clone()?;
        if authority.depth != 1 {
            return None;
        }
        let config = tools.effective_watchdog_config();
        let (turn_provider, turn_model) = {
            let (_, p, m) = self.runtime.turn_context(&self.chat_id);
            (p, m)
        };
        let (provider_id, model_id) = match config.model.as_deref().and_then(|m| m.split_once('/')) {
            Some((p, m)) if !p.is_empty() && !m.is_empty() => (p.to_owned(), m.to_owned()),
            _ => (turn_provider, turn_model),
        };
        let thinking = config.effort.clone().or_else(|| Some(authority.thinking_level.clone()));
        let caller = pi_watchdog_caller(Arc::clone(&self.runtime));
        let role = task.role.as_str().to_owned();
        let label = task.label.clone();
        let child_task = task.task.clone();
        let invoke: aiden_subagent_tools::watchdog::runner::WatchdogInvokeFn =
            Arc::new(move |trigger, changed_files, lsp, recent_work, tool_events, guidance, signal| {
                let input = RunSubagentWatchdogCallInput {
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                    thinking_level: thinking.clone(),
                    trigger,
                    child_role: role.clone(),
                    child_label: label.clone(),
                    child_task: child_task.clone(),
                    changed_files,
                    lsp_diagnostics: lsp,
                    recent_work,
                    recent_tool_events: tool_events,
                    trusted_watchdog_guidance: guidance.map(|g| g.content),
                    verify_response_model: false,
                    model_aliases: HashMap::new(),
                    check_spending_refusal: None,
                    record_usage: None,
                    record_spending: None,
                    caller: Arc::clone(&caller),
                    signal,
                    timeout_ms: None,
                };
                Box::pin(run_subagent_watchdog_call(input))
            });
        Some(Arc::new(tools.create_watchdog_controller(root, true, invoke)))
    }
}

impl SupervisorHooks for DesktopSupervisorHooks {
    /// TS llm-client `loadPersistedChatForFork`: the chat's saved conversation, only on the V2
    /// run store and only while the chat still belongs to this workspace.
    fn load_persisted_chat_messages_for_fork<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Option<Vec<serde_json::Value>>, String>> {
        Box::pin(async move {
            if self.runtime.subagent_tools.run_store_v2.is_none() {
                return Err("Forked subagent context is unavailable during V1 rollback.".to_owned());
            }
            let chats = &self.runtime.chats;
            let chat = chats.get(&self.chat_id).ok().flatten();
            // `persistedChatWorkspaceId`: a chat saved without a workspace is the default one.
            let workspace_id = chats
                .get_meta(&self.chat_id)
                .ok()
                .flatten()
                .and_then(|meta| meta.get("workspaceId").and_then(aiden_json::Value::as_str).map(str::to_owned))
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| aiden_chats::DEFAULT_WORKSPACE_ID.to_owned());
            let Some(chat) = chat.filter(|_| workspace_id == self.workspace_id) else {
                return Err("Forked subagent context no longer belongs to this workspace.".to_owned());
            };
            let messages = chat.get("messages").map(to_sj).and_then(|m| m.as_array().cloned()).unwrap_or_default();
            Ok(Some(messages))
        })
    }

    fn resolve_custom_agent<'a>(
        &'a self,
        agent_name: &'a str,
        workspace_root: &'a str,
    ) -> BoxFuture<'a, Result<aiden_subagents::agent_discovery::ResolvedApprovedCustomSubagent, String>> {
        Box::pin(async move {
            // TS `resolveCustomAgent: (agentName, wsRoot) => service.resolveForLaunch(...)`.
            let service = self
                .runtime
                .subagent_tools
                .custom_agent_resolver()
                .ok_or_else(|| "Custom subagents are unavailable for this run.".to_owned())?;
            let root = (!workspace_root.is_empty()).then(|| std::path::Path::new(workspace_root));
            service.resolve_for_launch(agent_name, root)
        })
    }

    fn acceptance_dependencies(
        &self,
        identity: &aiden_subagents::supervisor::SubagentRunIdentity,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
        let env: HashMap<String, String> = self.runtime.subagent_tools.env_map().clone();
        let mut deps = aiden_subagents::supervisor::SupervisorAcceptanceDependencies {
            gates_disabled: !aiden_subagents::feature_flag::subagent_acceptance_gates_enabled(&env),
            shell_enabled: aiden_subagents::feature_flag::subagent_child_shell_enabled(&env),
            lsp_prepass_disabled: !self.runtime.subagent_tools.lsp_prepass_enabled(),
            ..Default::default()
        };
        self.install_acceptance_collaborators(&mut deps, &env, &identity.run_id);
        // The watchdog boundary is the prepared run's controller (`create_watchdog_controller`),
        // which the supervisor passes in alongside these collaborators.
        let _ = (task, authority);
        deps
    }

    fn create_watchdog_controller(
        &self,
        _identity: &aiden_subagents::supervisor::SubagentRunIdentity,
        task: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
    ) -> Option<aiden_subagents::acceptance::SupervisorWatchdogController> {
        self.prepared_watchdog_controller(task, authority)
            .map(aiden_subagent_tools::watchdog::runner::supervisor_watchdog_controller)
    }

    fn prepare_run_v2<'a>(
        &'a self,
        input: PrepareSupervisorRunInput,
    ) -> BoxFuture<'a, Result<PreparedSubagentRunV2, String>> {
        Box::pin(async move {
            let aiden_subagent_tools::worktree_manager::PreparedForegroundWorktree {
                allocation,
                warning: worktree_warning,
            } = self.allocate_foreground_worktree(&input).await?;
            let run_id = input.identity.run_id.clone();
            let manager = self.runtime.subagent_tools.worktree_manager();
            let authority =
                match self.mint_authority(&input, allocation.as_ref().map(|a| a.worktree_root.as_path())).await {
                    Ok(authority) => authority,
                    Err(error) => {
                        // TS: a failed preparation rolls the pre-launch worktree back.
                        if allocation.is_some()
                            && let Some(manager) = manager.as_ref()
                        {
                            drop(manager.rollback_pre_launch(&run_id).await);
                        }
                        return Err(error);
                    }
                };
            let manifest = authority.as_ref().map(|auth| {
                // TS `prepareRun`: the immutable launch manifest carries the minted grant; the V2
                // run store only accepts snapshots that match it.
                let mut manifest = SubagentPrivateRunManifestV2::v2_native(
                    input.identity.run_id.clone(),
                    self.generation_id.clone(),
                    input.identity.child_id.clone(),
                    self.chat_id.clone(),
                    self.workspace_id.clone(),
                    input.task.task.clone(),
                    auth.clone(),
                );
                // TS `outputSchemaDigests`: the manifest keeps only the schema digest.
                manifest.output_schema_digest = input
                    .task
                    .output_schema
                    .as_ref()
                    .map(aiden_subagents::structured_output::subagent_output_schema_digest);
                // TS `acceptancePolicyDigests`: pinned when the run's resolved policy is active.
                manifest.acceptance_policy_digest = self.foreground_acceptance_policy_digest(&input.task, auth);
                manifest
            });
            if let Some(agent) = input.task.agent.as_ref() {
                self.agent_names
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(input.identity.run_id.clone(), agent.clone());
            }
            if let Some(ref auth) = authority {
                self.authorities
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(input.identity.run_id.clone(), auth.clone());
            }
            if let Some(ref manifest) = manifest {
                self.runtime.register_manifest(manifest.clone());
            }
            // Web and MCP calls debit the run's network budget inside
            // `build_production_subagent_child_tools` (TS `consumeNetworkOperation`).
            // TS `prepared.complete(result)` -> `structuredOutputStatuses`: the terminal snapshot
            // (projected after `complete`) persists the digest-only status beside the digest.
            // TS `prepared.complete(result)` -> `structuredOutputStatuses` / `acceptanceStatuses`
            // (a status lands only beside an output-schema or acceptance-policy digest).
            // TS `prepared.complete(result)` also revokes the run's grant and approvals.
            let complete: Option<aiden_subagents::supervisor::PreparedRunCompleteFn> = manifest
                .as_ref()
                .filter(|m| {
                    self.foreground.is_some()
                        || m.output_schema_digest.is_some()
                        || m.acceptance_policy_digest.is_some()
                })
                .map(|m| {
                    let runtime = Arc::clone(&self.runtime);
                    let run_id = m.run_id.clone();
                    let foreground = self.foreground.clone();
                    Arc::new(move |result: &aiden_subagents::contracts::SubagentTaskResult| {
                        if let Some(foreground) = foreground.as_ref() {
                            foreground.complete(&run_id, Some(result));
                        }
                        let status = result.structured_output_status.as_deref().and_then(|status| {
                            serde_json::from_value(serde_json::Value::String(status.to_owned())).ok()
                        });
                        if let Some(mut terminal) = runtime.manifest_for_run(&run_id) {
                            if status.is_some() {
                                terminal.structured_output_status = status;
                            }
                            if result.acceptance_status.is_some() && terminal.acceptance_policy_digest.is_some() {
                                terminal.acceptance_status = result.acceptance_status;
                            }
                            runtime.register_manifest(terminal);
                        }
                        aiden_subagents::supervisor::PreparedRunDisposition::Accepted
                    }) as aiden_subagents::supervisor::PreparedRunCompleteFn
                });
            let record_acceptance_progress: Option<aiden_subagents::supervisor::RecordAcceptanceProgressFn> =
                authority.as_ref().map(|_| {
                    let (runtime, progress_run) = (Arc::clone(&self.runtime), run_id.clone());
                    Arc::new(move |update| runtime.record_acceptance_progress(&progress_run, update))
                        as aiden_subagents::supervisor::RecordAcceptanceProgressFn
                });
            // TS `abortPreparation`: a run that never launches loses its grant at once.
            let abort_preparation: Option<Arc<dyn Fn() + Send + Sync>> =
                self.foreground.as_ref().filter(|_| authority.is_some()).map(|foreground| {
                    let (foreground, abort_run) = (Arc::clone(foreground), run_id.clone());
                    Arc::new(move || {
                        foreground.revoke_run(&abort_run);
                        // TS `abortPreparation` also returns the run's reserved tree turns.
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            let (foreground, abort_run) = (Arc::clone(&foreground), abort_run.clone());
                            handle.spawn(async move { foreground.abort_preparation(&abort_run).await });
                        }
                    }) as Arc<dyn Fn() + Send + Sync>
                });
            // TS `consumeNetworkOperation`: one atomic budget shared by every outbound proxy.
            let consume_network_operation: Option<aiden_subagents::supervisor::ConsumeNetworkOpFn> =
                self.foreground.as_ref().map(|foreground| {
                    let foreground = Arc::clone(foreground);
                    Arc::new(move |auth: &SubagentAuthorityV2| {
                        foreground.consume_network_operation(auth).unwrap_or(false)
                    }) as aiden_subagents::supervisor::ConsumeNetworkOpFn
                });
            let mut prepared = PreparedSubagentRunV2 {
                authority,
                manifest,
                worktree_warning,
                complete,
                abort_preparation,
                consume_network_operation,
                record_acceptance_progress,
                ..PreparedSubagentRunV2::default()
            };
            if let (Some(allocation), Some(manager)) = (allocation, manager) {
                self.worktrees.lock().unwrap_or_else(PoisonError::into_inner).insert(
                    run_id.clone(),
                    RunWorktree { root: allocation.worktree_root.clone(), summary: Some(allocation.summary.clone()) },
                );
                let (worktrees, summary_run) = (Arc::clone(&self.worktrees), run_id.clone());
                aiden_subagent_tools::worktree_manager::attach_foreground_worktree(
                    &mut prepared,
                    &manager,
                    &run_id,
                    allocation,
                    Arc::new(move |summary| {
                        let mut worktrees = worktrees.lock().unwrap_or_else(PoisonError::into_inner);
                        match summary {
                            // `complete` -> the finalized summary the terminal snapshot carries.
                            Some(summary) => {
                                if let Some(wt) = worktrees.get_mut(&summary_run) {
                                    wt.summary = Some(summary);
                                }
                            }
                            None => {
                                worktrees.remove(&summary_run);
                            }
                        }
                    }),
                );
            }
            Ok(prepared)
        })
    }

    fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
        Box::pin(async move {
            let signal = input.signal.clone();
            // TS `subagentRuntimeRegistry.create(spec)`: the app-wide registry owns every live
            // child, so the parent run's end (`abortGeneration`), chat deletion (`abortChat`) and
            // quitting (`shutdown`) reach it, and detaching moves it out of the parent's lane.
            let registry = self.runtime.runtime_registry();
            let registered = registry
                .create_for_run(
                    format!("{}/{}", input.identity.group_id, input.identity.child_id),
                    Some(input.identity.run_id.clone()),
                    aiden_subagents::child_runtime::ChildScope {
                        generation_id: self.generation_id.clone(),
                        chat_id: self.chat_id.clone(),
                        workspace_id: self.workspace_id.clone(),
                        execution: self.execution,
                    },
                    None,
                )
                .await?;
            registered.set_abort_hook({
                let signal = signal.clone();
                Arc::new(move |reason| {
                    use aiden_subagent_tools::abort::CancellationReasonExt;
                    signal.cancel_with_reason(registry_abort_message(reason));
                })
            });
            registered.mark_started();
            // `AbortSignal.any([signal])`: keeps the abort reason (an owner Stop rejects the
            // child's shell/MCP calls with "Subagent run stopped by its owner.", not a generic abort).
            let run_signal = aiden_subagent_tools::abort::any_cancellation(&[Some(&signal)]);
            live_run_signals()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(input.identity.run_id.clone(), signal.clone());
            let auth = input.authority.clone();
            let (executors, write_hook, shutdowns) = match auth.as_ref() {
                Some(a) => self.build_executors(&input, a, &run_signal),
                None => (ProductionChildToolExecutors::default(), None, Vec::new()),
            };
            let auth_for_tools = auth.clone();
            let root = self.run_root(&input.identity.run_id);
            // TS `inheritedCeiling` (a custom agent's narrowed read tools, else every read tool).
            let read_tool_ceiling: Vec<SubagentToolName> = match input.read_tool_ceiling.as_ref() {
                Some(ceiling) => ceiling
                    .iter()
                    .filter_map(|name| match name.as_str() {
                        "read_file" => Some(SubagentToolName::ReadFile),
                        "list_dir" => Some(SubagentToolName::ListDir),
                        "glob" => Some(SubagentToolName::Glob),
                        "grep" => Some(SubagentToolName::Grep),
                        _ => None,
                    })
                    .collect(),
                None => vec![
                    SubagentToolName::ReadFile,
                    SubagentToolName::ListDir,
                    SubagentToolName::Glob,
                    SubagentToolName::Grep,
                ],
            };
            let lsp_prepass = self.runtime.subagent_tools.lsp_prepass(root.as_deref());
            let shell_enabled = auth.as_ref().is_some_and(|a| a.capabilities.shell);
            let mcp_mutations = auth.as_ref().is_some_and(|a| {
                a.capabilities
                    .mcp
                    .iter()
                    .any(|s| s.tools.iter().any(|t| matches!(t, SubagentMcpToolScopeV2::Mutating { .. })))
            });
            // TS `resolveAgentProfileContext` (llm-client: only for ordinary chats on the V2
            // store): the per-agent memory block, `agent_memory` tool and refinement overlay.
            let tools_for_profile = Arc::clone(&self.runtime.subagent_tools);
            let profile_context = match (&input.agent_profile, auth.as_ref()) {
                (Some(profile), Some(a))
                    if tools_for_profile.run_store_v2.is_some()
                        && a.depth == 1
                        && self.runtime.agent_profile_lookup_allowed(&self.chat_id) =>
                {
                    tools_for_profile.agent_profile_context(
                        &self.chat_id,
                        self.workspace_root.as_deref(),
                        profile,
                        a.capabilities.workspace_write,
                        a.depth,
                    )
                }
                _ => None,
            };
            // TS `customAgentAllowedWriteTools` -> `assembleSubagentTools({ allowedWriteTools })`.
            let allowed_write_tools = input.allowed_write_tools.clone();
            // TS `permission`: a `"none"` workspace mounts no tools for the child.
            let tool_permission = input.permission.clone();
            let current_auth_map = Arc::new(Mutex::new(auth.clone()));
            let cur = Arc::clone(&current_auth_map);
            let foreground_for_tools = self.foreground.clone();
            let child_role = input.request.role;
            // One app clock mints and checks every grant (TS reads one `Date.now()`).
            let app_clock = tools_for_profile.clock();
            let tools_clock = Arc::clone(&app_clock);
            let build_tools: aiden_subagents::child_runtime::BuildChildToolsFn = Arc::new(move || {
                let input = BuildProductionChildToolsInput {
                    authority: auth_for_tools.clone(),
                    current_authority: Some({
                        let cur = Arc::clone(&cur);
                        let foreground = foreground_for_tools.clone();
                        Arc::new(move || live_grant(&cur, foreground.as_deref()))
                    }),
                    require_current_authority: false,
                    workspace_root: root.clone(),
                    read_tool_ceiling: read_tool_ceiling.clone(),
                    allowed_write_tools: allowed_write_tools.clone(),
                    network_budget: None,
                    mcp_mutations_enabled: mcp_mutations,
                    shell_enabled,
                    executors: executors.clone(),
                    contact_supervisor: None,
                    clock: Some(Arc::clone(&tools_clock)),
                    permission: Some(tool_permission.clone()),
                    role: Some(child_role),
                };
                Box::pin(async move { build_production_subagent_child_tools(input) })
            });

            let runtime = Arc::clone(&self.runtime);
            let provider_id = input.provider_id.clone();
            let model_id = input.model_id.clone();
            let child_thinking = input.thinking_level.clone();
            // TS cached "full" fork: the child's transcript is the parent's request, its reply and
            // a synthetic result per open tool call (`buildCachedForkInitialMessages`).
            let seed = match input.cached_fork.as_ref() {
                Some(prefix) => {
                    aiden_subagents::forked_context::cached_fork_initial_messages(prefix, app_clock.now_ms() as f64)
                }
                None => self.seed_messages(&input.request, &input.context),
            };
            let child_chat_id = self.chat_id.clone();
            let session_slot: Arc<Mutex<Option<Arc<SubagentChildHarness>>>> = Arc::new(Mutex::new(None));
            let slot_for_create = Arc::clone(&session_slot);
            let steer_slot = input.steer_slot.clone();
            let child_run_id = input.identity.run_id.clone();
            let compaction = self.compaction.clone();
            let child_generation_id = self.generation_id.clone();
            let harness_clock = Arc::clone(&app_clock);
            let create_child: aiden_subagents::child_runtime::CreateChildSessionFn =
                Arc::new(move |spec: SubagentChildSpec| {
                    // TS `registry.create(spec)`: the child is a Pi runtime harness with its own
                    // in-memory session, compaction and context transform.
                    let built = (|| {
                        let pi = runtime.pi_runtime.get().ok_or("Model runtime is not ready.")?;
                        let model: aiden_pi_ai::Model =
                            serde_json::from_value(pi.child_model_value(&provider_id, &model_id)?)
                                .map_err(|_| "The helper's model could not be resolved.".to_owned())?;
                        let local = pi
                            .provider_book()
                            .get(&provider_id)
                            .is_some_and(|provider| provider.deployment.as_deref() == Some("local"));
                        let (summary_accounting, summary_refusal) =
                            child_summary_accounting(&pi, &child_chat_id, &model, local);
                        let clock: Arc<dyn aiden_core::Clock> = Arc::clone(&harness_clock);
                        let ids: Arc<dyn aiden_core::IdSource> = Arc::new(aiden_core::RandomIds);
                        let (_, session_id) = aiden_subagent_tools::child_harness::child_identity(
                            &child_generation_id,
                            Some(&child_run_id),
                            ids.as_ref(),
                        );
                        SubagentChildHarness::create(SubagentChildHarnessSpec {
                            session_id,
                            run_id: child_run_id.clone(),
                            parent_run_id: child_generation_id.clone(),
                            model,
                            thinking_level: child_thinking.clone(),
                            system_prompt: spec.system_prompt,
                            tools: spec.tools,
                            initial_messages: seed.iter().cloned().map(aiden_agent_core::AgentMessage::from).collect(),
                            before_tool_call: spec.before_tool_call,
                            prepare_next_turn: spec.prepare_next_turn,
                            stream: Arc::new(DesktopChildStream {
                                runtime: Arc::clone(&runtime),
                                chat_id: child_chat_id.clone(),
                                provider_id: provider_id.clone(),
                                model_id: model_id.clone(),
                            }),
                            runtime: Arc::new(pi),
                            compaction_overrides: compaction.model_overrides.clone(),
                            compaction_engine: compaction.engine,
                            summary_accounting,
                            summary_refusal,
                            append_messages: None,
                            on_journal_error: None,
                            provider_retry: aiden_compaction::ProviderRetry::default(),
                            clock,
                            ids,
                            // A desktop helper is a chat's (Bot helpers are not in this build), so
                            // its compactions continue its own last request (TS `!transformRuntime`).
                            keeps_prefix: true,
                            cached_fork_prefix: spec.cached_fork_prefix,
                        })
                    })();
                    let child = match built {
                        Ok(child) => child,
                        Err(reason) => {
                            return Arc::new(UnavailableChildSession(reason)) as Arc<dyn SubagentChildSession>;
                        }
                    };
                    *slot_for_create.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&child));
                    // TS `onChildCreated(child)`: the live handle control-plane steering reaches.
                    let weak = Arc::downgrade(&child);
                    steer_slot.install(Arc::new(move |instruction: String| {
                        if let Some(child) = weak.upgrade() {
                            drop(child.queue_steer(&instruction));
                        }
                    }));
                    let session = child as Arc<dyn SubagentChildSession>;
                    // NOTE O-subui7: quitting cancels it (see `track_child_session`).
                    runtime.track_child_session(&session);
                    session
                });

            let telemetry: Arc<dyn SubagentChildTelemetrySink> = Arc::new(ProjectorTelemetry {
                supervisor: Arc::clone(&input.telemetry),
                projector: Arc::clone(&self.projector),
                run_id: input.identity.run_id.clone(),
            });
            let result = run_subagent_child_session(SubagentChildSessionInput {
                chat_id: self.chat_id.clone(),
                generation_id: self.generation_id.clone(),
                workspace_root: input.workspace_root.clone(),
                permission: input.permission.clone(),
                thinking_level: input.thinking_level.clone(),
                context_mode: input.context.mode,
                request: input.request.clone(),
                v2_authority: auth.clone(),
                // TS `executeNested`: a depth-1 helper granted delegation runs one bounded
                // depth-2 batch through this generation's supervisor.
                execute_nested: input.execute_nested.clone(),
                policy: SubagentChildSessionPolicy {
                    max_turns: input.max_turns,
                    deadline_ms: input.deadline_ms.clamp(1, 30 * 60_000),
                    // TS `policy: { maxTokens: tokenShare, timeLimit }`: only a supervisor batch
                    // hands its child a token allowance. A background / standalone child
                    // (`background-subagent-runtime-core.ts` `policy: { deadlineMs, maxTurns,
                    // maxToolCalls, maxOutputChars }`) has none: its authority's
                    // `cumulativeTokenBudget` bounds the delegation tree it may start, not its own
                    // loop.
                    max_tokens: input.telemetry.child_limits().max_tokens,
                    max_tool_calls: Some(input.telemetry.child_limits().max_tool_calls.unwrap_or_else(|| {
                        auth.as_ref().map_or(aiden_subagents::child_runtime::MAX_SUBAGENT_CHILD_TOOL_CALLS, |a| {
                            a.budgets.max_tool_calls
                        })
                    })),
                    time_limit: input.telemetry.child_limits().time_limit,
                    ..SubagentChildSessionPolicy::default()
                },
                signal: Some(signal),
                cancel_reason: Some(Arc::clone(&input.cancel_reason)),
                transcript: input.transcript.clone(),
                telemetry: Some(telemetry),
                prepare_workspace_write_approval: write_hook,
                on_cleanup_failure: Some(Arc::clone(&input.on_cleanup_failure)),
                record_usage: None,
                now_ms: None,
                build_tools,
                create_child,
                options: aiden_subagents::child_runtime::SubagentChildSessionOptions {
                    custom_agent: input.custom_agent.as_ref().map(|a| {
                        aiden_subagents::role_catalog::SubagentCustomAgentPrompt {
                            name: a.name.clone(),
                            prompt_body: a.prompt_body.clone(),
                        }
                    }),
                    watchdog: input.watchdog.clone(),
                    agent_memory_prompt: profile_context.as_ref().and_then(|c| c.agent_memory_prompt.clone()),
                    agent_refinement: profile_context.as_ref().and_then(|c| c.agent_refinement.clone()),
                    create_agent_memory_tool: profile_context.as_ref().and_then(|c| c.create_agent_memory_tool.clone()),
                    agent_memory_enabled: aiden_subagents::feature_flag::subagent_agent_memory_enabled(
                        tools_for_profile.env_map(),
                    ),
                    current_v2_authority: Some({
                        let cur = Arc::clone(&current_auth_map);
                        let foreground = self.foreground.clone();
                        Arc::new(move || live_grant(&cur, foreground.as_deref()))
                    }),
                    acceptance_attestation_required: input.acceptance_attestation_required,
                    // TS `responseModelVerification: await resolveLiveResponseModelVerification()`.
                    response_model_verification: self.pinned_response_model_verification.clone().or_else(|| {
                        crate::subagent_model_policy::live_response_model_verification(
                            &tools_for_profile,
                            &input.provider_id,
                            &input.model_id,
                        )
                    }),
                    // TS `contactSupervisor`: the supervisor's question tool for this run.
                    contact_supervisor: input.contact_supervisor.clone(),
                    cached_fork: input
                        .cached_fork
                        .clone()
                        .map(aiden_subagents::child_runtime::SubagentCachedForkContext::from_prefix),
                    authority_clock: Some(Arc::clone(&app_clock)),
                    lsp_prepass,
                    // TS `nestedModelOptions: this.input.modelOptions` (llm-client's
                    // `subagentModelOptions` from the chat's bound model policy).
                    nested_model_options: self.runtime.model_policies.get(&self.chat_id).and_then(|binding| {
                        aiden_subagents::model_selection::subagent_model_tool_options(&binding.policy)
                    }),
                },
            })
            .await;
            registry.release(&registered.child_id).await;
            input.steer_slot.clear();
            run_signal.cancel();
            live_run_signals().lock().unwrap_or_else(PoisonError::into_inner).remove(&input.identity.run_id);
            for s in shutdowns {
                match s {
                    BrokerShutdown::Shell(b) => b.shutdown().await,
                    BrokerShutdown::Mcp(b) => b.shutdown().await,
                }
            }
            *current_auth_map.lock().unwrap_or_else(PoisonError::into_inner) = None;
            // Keep the conversation for `previousRunId` follow-ups (helper chat).
            if let Some(session) = session_slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                // The conversation without its system head (the next run states its own).
                let msgs: Vec<Message> = aiden_agent_core::default_convert_to_llm(&session.messages())
                    .into_iter()
                    .filter(|message| !matches!(message, Message::System(_)))
                    .collect();
                self.runtime
                    .histories
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(input.identity.run_id.clone(), msgs);
            }
            result
        })
    }

    fn launch_background_batch<'a>(
        &'a self,
        request: aiden_subagents::contracts::SubagentToolRequest,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            // TS `launchBackgroundBatch`: each task is accepted by the background runtime
            // (`backgroundSubagentMain.launch`), which owns its lifecycle record and child.
            let host = background_host::host_for(&self.runtime);
            host.launch_background_batch(self, request).await
        })
    }

    fn manage_action<'a>(
        &'a self,
        action: aiden_subagents::contracts::SubagentManagementToolAction,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let host = background_host::host_for(&self.runtime);
            host.manage(self, action).await
        })
    }
}

struct DesktopHelperLoader {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
}

impl SupervisorHelperContextLoader for DesktopHelperLoader {
    fn load<'a>(&'a self, previous_run_id: String) -> BoxFuture<'a, Result<LoadedHelperConversation, String>> {
        Box::pin(async move {
            if !self.runtime.histories.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&previous_run_id) {
                return Err("That helper's saved conversation is not available.".to_owned());
            }
            let snap = self
                .runtime
                .snapshots_for_chat(&self.chat_id)
                .into_iter()
                .find(|s| match s {
                    SubagentRunSnapshot::V1(v) => v.run_id == previous_run_id,
                    SubagentRunSnapshot::V2(v) => v.run_id == previous_run_id,
                })
                .ok_or_else(|| "That helper's saved conversation is not available.".to_owned())?;
            let (role, label) = match snap {
                SubagentRunSnapshot::V1(v) => (v.role, v.label.clone()),
                SubagentRunSnapshot::V2(v) => (v.role, v.label.clone()),
            };
            Ok(LoadedHelperConversation {
                capture: SubagentContextCapture {
                    mode: SubagentContextModeV2::Fresh,
                    revision_hash: "0".repeat(64),
                    chat_id: self.chat_id.clone(),
                    messages: Vec::new(),
                },
                run_id: previous_run_id,
                label,
                role,
            })
        })
    }
}

struct SupervisorScope {
    chat_id: String,
    workspace_id: String,
    workspace_root: Option<std::path::PathBuf>,
    generation_id: String,
    provider_id: String,
    model_id: String,
}

fn new_supervisor(
    runtime: Arc<DesktopSubagentRuntime>,
    scope: SupervisorScope,
    execution: SubagentExecutionModeV2,
    turn: (String, String, String),
) -> Arc<SubagentSupervisor> {
    let (_, turn_provider, turn_model) = turn;
    let scope_chat_id = scope.chat_id.clone();
    let foreground_scope = SupervisorScope {
        chat_id: scope.chat_id.clone(),
        workspace_id: scope.workspace_id.clone(),
        workspace_root: scope.workspace_root.clone(),
        generation_id: scope.generation_id.clone(),
        provider_id: if scope.provider_id.is_empty() { turn_provider.clone() } else { scope.provider_id.clone() },
        model_id: if scope.model_id.is_empty() { turn_model.clone() } else { scope.model_id.clone() },
    };
    let model_binding = runtime.model_policies.get(&scope.chat_id);
    let provider_id = if scope.provider_id.is_empty() { turn_provider } else { scope.provider_id };
    let model_id = if scope.model_id.is_empty() { turn_model } else { scope.model_id };
    let chat_for_publish = scope.chat_id.clone();
    let rt_publish = Arc::clone(&runtime);
    let authorities: RunAuthorities = Arc::new(Mutex::new(HashMap::new()));
    let auths_publish = Arc::clone(&authorities);
    let auths_live = Arc::clone(&authorities);
    let worktrees: RunWorktrees = Arc::new(Mutex::new(HashMap::new()));
    let (worktrees_publish, worktrees_live) = (Arc::clone(&worktrees), Arc::clone(&worktrees));
    let agent_names: RunAgentNames = Arc::new(Mutex::new(HashMap::new()));
    let (agents_publish, agents_live) = (Arc::clone(&agent_names), Arc::clone(&agent_names));
    let row = (Arc::clone(&authorities), Arc::clone(&worktrees), Arc::clone(&agent_names));
    let published_row = move |snap, rt: &DesktopSubagentRuntime| published_snapshot(snap, rt, &row.0, &row.1, &row.2);
    let projector = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: scope.generation_id.clone(),
        chat_id: scope.chat_id.clone(),
        workspace_id: scope.workspace_id.clone(),
        persist: Some(crate::subagents_core::new_run_persister(&runtime, published_row)),
        publish: Some(Arc::new(move |snaps| {
            for s in snaps {
                rt_publish.emit_snapshot(
                    &chat_for_publish,
                    published_snapshot(s, &rt_publish, &auths_publish, &worktrees_publish, &agents_publish),
                );
            }
        })),
        publish_context_usage: Some(runtime.context_usage_publisher(&scope.chat_id)),
        now: None,
    })));
    let chat_for_live = scope.chat_id.clone();
    let rt_live = Arc::clone(&runtime);
    let chat_for_tr = scope.chat_id.clone();
    let rt_tr = Arc::clone(&runtime);
    let hooks = Arc::new(DesktopSupervisorHooks {
        runtime: Arc::clone(&runtime),
        chat_id: scope.chat_id.clone(),
        workspace_id: scope.workspace_id.clone(),
        workspace_root: scope.workspace_root.clone(),
        generation_id: scope.generation_id.clone(),
        execution,
        projector: Arc::clone(&projector),
        authorities,
        worktrees: Arc::clone(&worktrees),
        agent_names,
        shell_grants: Arc::default(),
        write_grants: Arc::default(),
        pinned_response_model_verification: None,
        foreground: generation_foreground_persistence(&runtime, &foreground_scope, Some(Arc::clone(&worktrees))),
        compaction: crate::turns::context_lifecycle::turn_compaction_preferences(
            runtime.subagent_tools.config_stores(),
        ),
    });
    let root = scope.workspace_root.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let has_ws = scope.workspace_root.is_some();
    // TS llm-client `workspaceRevision: subagentWorkspaceRevisionV2(workspace)` (the chat's
    // side-call prefix ledger records the same revision with each request).
    let workspace_revision = runtime
        .subagent_tools
        .resolve_workspace_record(&scope.workspace_id, scope.workspace_root.as_deref())
        .map(|record| aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(&record));
    let prefix_chat_id = scope.chat_id.clone();
    let sup = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: scope.generation_id,
            chat_id: scope.chat_id.clone(),
            workspace_id: scope.workspace_id,
            provider_id,
            model_id,
            // TS `thinkingLevel`: the turn's level resolved against the parent runtime.
            thinking_level: model_binding
                .as_ref()
                .map_or_else(|| "medium".to_owned(), |binding| binding.policy.parent_effort.clone()),
            default_execution: SubagentExecutionModeV2::Background,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: Some(projector),
            health_metrics: Some(runtime.subagent_tools.health_metrics.sink()),
            on_live_snapshots: Some(Arc::new(move |snaps| {
                for s in snaps {
                    let s = match s {
                        SubagentRunSnapshot::V1(v1) => {
                            published_snapshot(*v1, &rt_live, &auths_live, &worktrees_live, &agents_live)
                        }
                        v2 => v2,
                    };
                    rt_live.emit_snapshot(&chat_for_live, s);
                }
            })),
            on_live_transcript: Some(Arc::new(move |update| {
                let wire = serde_json::to_value(&update).unwrap_or(serde_json::Value::Null);
                if let Some(u) =
                    aiden_transcript_core::subagent_transcript::parse_subagent_transcript_update(&to_aj(&wire))
                {
                    rt_tr.emit_transcript_update(&chat_for_tr, u);
                }
            })),
        },
        hooks,
    )
    .with_workspace_root(root, has_ws)
    // TS `forkOverflowProfileRoot: app.getPath("userData")` and `isAttendedWorkspaceChat` (no
    // Bot, not unattended; the desktop has no assistant mode and ACP turns get no subagents).
    .with_fork_overflow_profile_root(runtime.subagent_tools.user_data_dir().to_path_buf())
    .with_attended_workspace_chat({
        let audience = runtime.turn_audience(&scope.chat_id);
        !audience.bot && !audience.unattended
    })
    .with_workspace_revision(workspace_revision)
    // TS `inheritedCeiling: inheritedSubagentReadToolCeiling(options.excludeToolNames)`: the
    // turn's own excluded tools (a Bot's home-folder narrowing is Bots, v0.5).
    .with_inherited_ceiling(
        aiden_subagents::capability_profile::inherited_subagent_read_tool_ceiling(Some(
            &runtime.turn_audiences().of(&scope.chat_id).excluded_tool_names.into_iter().collect(),
        ))
        .into_iter()
        .map(str::to_owned)
        .collect(),
    )
    // TS `readParentSideCallPrefix: () => chatSideCallPrefixes.latest(chatId)`.
    .with_parent_prefix_reader(Arc::new(move || {
        let chat_id = prefix_chat_id.clone();
        Box::pin(async move { aiden_agent_runtime::side_call_prefix::chat_side_call_prefixes().latest(&chat_id).await })
    }))
    // The child model's wire API (TS `childRuntime.model.api`) for the cached-fork preconditions.
    .with_fork_model_api({
        let runtime = Arc::clone(&runtime);
        Arc::new(move |provider_id: &str, model_id: &str| {
            let pi = runtime.pi_runtime.get()?;
            let model = pi.child_model_value(provider_id, model_id).ok()?;
            model.get("api").and_then(serde_json::Value::as_str).map(str::to_owned)
        })
    })
    .with_transcript_factory({
        let runtime = Arc::clone(&runtime);
        let chat_id = scope.chat_id.clone();
        Arc::new(move |run_id: &str, task: &SubagentTaskRequest| {
            let sink = Arc::new(DesktopTranscriptSink { runtime: Arc::clone(&runtime), chat_id: chat_id.clone() });
            let mut options = aiden_subagents::transcript_store::SubagentTranscriptRecorderOptions::new(
                run_id,
                task.task.clone(),
                sink,
            );
            options.previous_run_id = task.previous_run_id.clone();
            let recorder = Arc::new(aiden_subagents::transcript_store::SubagentTranscriptRecorder::new(options));
            // TS recorders own their throttled save timer; drive `tick` until the run's
            // recorder finishes or is dropped.
            let weak = Arc::downgrade(&recorder);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let interval = std::time::Duration::from_millis(
                        aiden_subagents::transcript_store::DEFAULT_TRANSCRIPT_FLUSH_INTERVAL_MS,
                    );
                    loop {
                        tokio::time::sleep(interval).await;
                        let Some(rec) = weak.upgrade() else { break };
                        if rec.is_finished() {
                            break;
                        }
                        rec.tick().await;
                    }
                });
            }
            recorder
        })
    })
    .with_helper_context_loader(Arc::new(DesktopHelperLoader {
        runtime: Arc::clone(&runtime),
        chat_id: scope.chat_id.clone(),
    }));
    // TS `selectChildModel: subagentChildModelResolver`: each child runs on the model the turn's
    // Subagents model policy selects (or refuses), not always the parent's.
    let sup = match model_binding {
        Some(binding) => {
            sup.with_model_selector(Arc::new(crate::subagent_model_policy::DesktopSubagentModelSelector {
                resolver: Arc::clone(&binding.resolver),
                signal: CancellationToken::new(),
            }))
        }
        None => sup,
    };
    // TS llm-client `...(subagentEscalationsEligible ? { escalationRegistry } : {})`.
    let sup = if runtime.escalations_eligible(&scope_chat_id) {
        sup.with_escalation_registry(runtime.escalation_registry())
    } else {
        sup
    };
    Arc::new(sup)
}

/// TS `subagent-control-v2.ts`: an owner Stop aborts the run with this reason.
const OWNER_STOP_REASON: &str = "Subagent run stopped by its owner.";

/// TS `SubagentRuntimeRegistry` abort reasons (`abortGeneration`, `abortChat`,
/// `abortWorkspace`, `abortAll`/`shutdown`).
fn registry_abort_message(reason: aiden_subagents::child_runtime::ChildAbortReason) -> &'static str {
    use aiden_subagents::child_runtime::ChildAbortReason;
    match reason {
        ChildAbortReason::GenerationCancelled => "The parent generation was cancelled.",
        ChildAbortReason::ChatDeleted => "The subagent chat is being deleted.",
        ChildAbortReason::WorkspaceRevoked => "The subagent workspace is changing.",
        ChildAbortReason::Shutdown | ChildAbortReason::ExplicitStop => "Subagent task cancelled.",
    }
}

/// Run id -> the supervisor's live run signal, so an owner Stop can abort it with its reason.
fn live_run_signals() -> &'static Mutex<HashMap<String, CancellationToken>> {
    static SIGNALS: OnceLock<Mutex<HashMap<String, CancellationToken>>> = OnceLock::new();
    SIGNALS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Live foreground supervisors keyed by chat id.
type SupervisorRegistry = Mutex<Vec<(String, Arc<SubagentSupervisor>)>>;

type ForegroundPersistenceRegistry = Mutex<Vec<(String, Arc<ForegroundSubagentPersistenceV2>)>>;

fn foreground_persistences() -> &'static ForegroundPersistenceRegistry {
    static PERSISTENCES: OnceLock<ForegroundPersistenceRegistry> = OnceLock::new();
    PERSISTENCES.get_or_init(|| Mutex::new(Vec::new()))
}

/// The desktop workspace permission as the TS `Workspace.permission` string.
pub(super) fn workspace_permission_str(
    permission: aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission,
) -> &'static str {
    use aiden_subagent_tools::file_mutation::workspace_write::WorkspacePermission;
    match permission {
        WorkspacePermission::Read => "none",
        WorkspacePermission::Ask => "ask",
        WorkspacePermission::Full => "full",
    }
}

/// TS `ResolvedModelRuntime` for a provider / model pair: the live provider record and request
/// model the desktop Pi runtime resolves (what the grant's fingerprints bind).
fn foreground_runtime_identity(
    runtime: &DesktopSubagentRuntime,
    provider_id: &str,
    model_id: &str,
    context_window: Option<u64>,
) -> ForegroundRuntimeIdentity {
    match background_host::resolve_model_runtime_on(runtime, provider_id, model_id) {
        Ok(resolved) => ForegroundRuntimeIdentity {
            provider: aiden_subagents::foreground_persistence::ForegroundProviderIdentity {
                id: resolved.provider.id,
                kind: resolved.provider.kind,
                label: resolved.provider.label,
                base_url: resolved.provider.base_url,
                needs_key: resolved.provider.needs_key,
                deployment: resolved.provider.deployment,
                is_builtin: resolved.provider.is_builtin,
            },
            model: aiden_subagents::foreground_persistence::ForegroundModelIdentity {
                provider: resolved.model.provider,
                id: resolved.model.id,
                api: resolved.model.api,
                base_url: resolved.model.base_url,
                context_window: resolved.model.context_window.or(context_window),
                max_tokens: resolved.model.max_tokens,
            },
        },
        Err(_) => ForegroundRuntimeIdentity::from_ids(provider_id, model_id, context_window),
    }
}

/// A child tool's live grant: the launched grant while the generation's persistence still
/// holds it (revoked on stop, completion and aborted preparation).
fn live_grant(
    launched: &Mutex<Option<SubagentAuthorityV2>>,
    foreground: Option<&ForegroundSubagentPersistenceV2>,
) -> Option<SubagentAuthorityV2> {
    let launched = launched.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
    match foreground {
        Some(foreground) => foreground.live_authority_for(&launched),
        None => Some(launched),
    }
}

/// The generation's foreground persistence once its supervisor exists (workflow stages share it).
pub(super) fn existing_generation_foreground_persistence(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    generation_id: &str,
) -> Option<Arc<ForegroundSubagentPersistenceV2>> {
    let key = format!("{:p}\0{chat_id}\0{generation_id}", Arc::as_ptr(runtime));
    let list = foreground_persistences().lock().unwrap_or_else(PoisonError::into_inner);
    list.iter().find(|(k, _)| *k == key).map(|(_, p)| Arc::clone(p))
}

/// TS llm-client `createForegroundSubagentPersistenceV2({...})` for one generation (`allowSubagents
/// && workspace && folderPath`): one per chat generation, shared by the generation's supervisor
/// and its workflow stages, so every foreground grant is minted, revalidated and revoked here.
fn generation_foreground_persistence(
    runtime: &Arc<DesktopSubagentRuntime>,
    scope: &SupervisorScope,
    worktrees: Option<RunWorktrees>,
) -> Option<Arc<ForegroundSubagentPersistenceV2>> {
    let key = format!("{:p}\0{}\0{}", Arc::as_ptr(runtime), scope.chat_id, scope.generation_id);
    let mut list = foreground_persistences().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, existing)) = list.iter().find(|(k, _)| *k == key) {
        return Some(Arc::clone(existing));
    }
    let tools = &runtime.subagent_tools;
    let ws = tools.resolve_workspace_record(&scope.workspace_id, scope.workspace_root.as_deref())?;
    let folder_path = ws.folder_path.clone().filter(|f| !f.is_empty())?;
    let env = tools.env_map();
    let v2 = tools.run_store_v2.is_some();
    let permission = workspace_permission_str(ws.permission);
    let writable = permission != "none";
    let identity = foreground_runtime_identity(runtime, &scope.provider_id, &scope.model_id, None);
    let thinking_level = runtime
        .model_policies
        .get(&scope.chat_id)
        .map_or_else(|| "medium".to_owned(), |binding| binding.policy.parent_effort.clone());
    let persistence = ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: if v2 {
            aiden_subagents::run_store_v2::SubagentRunStoreSelection::V2
        } else {
            aiden_subagents::run_store_v2::SubagentRunStoreSelection::V1
        },
        generation_id: scope.generation_id.clone(),
        chat_id: scope.chat_id.clone(),
        workspace: ForegroundWorkspaceMeta {
            id: ws.id.clone(),
            folder_path,
            permission: permission.to_owned(),
            updated_at: ws.updated_at,
        },
        parent_model: ForegroundModelMeta {
            provider_id: scope.provider_id.clone(),
            model_id: scope.model_id.clone(),
            context_window: identity.model.context_window,
            thinking_level,
        },
        owner_document_id: format!("doc-{}", scope.chat_id),
        permission: permission.to_owned(),
        // The desktop turn runs at its workspace's permission (no separate turn ceiling).
        generation_permission: None,
        write_enabled: v2 && writable && aiden_subagents::feature_flag::subagent_child_write_enabled(env),
        shell_enabled: v2 && writable && aiden_subagents::feature_flag::subagent_child_shell_enabled(env),
        // The desktop runs child shell commands in-process (no helper binary to find).
        shell_binary_available: true,
        web_enabled: aiden_subagents::feature_flag::subagent_child_web_enabled(env),
        mcp_mutations_enabled: aiden_subagents::feature_flag::subagent_child_mcp_mutations_enabled(env),
        mcp_mutation_host_available: v2,
        // Every desktop helper approval reaches the person through the chat's approval cards.
        has_approval_callback: true,
        mcp_inventory: runtime.subagent_mcp_inventory(&scope.chat_id),
        control: None,
        // The app clock: the child tools (`build_production_subagent_child_tools`,
        // `contact_supervisor`) and the approval ledger check expiry on it (TS one `Date.now()`).
        clock: Some(tools.clock()),
        on_upsert: None,
    })
    .with_runtime_identity(identity)
    .with_delegation_enabled(runtime.subagent_delegation_enabled(
        &scope.chat_id,
        &scope.workspace_id,
        scope.workspace_root.as_deref(),
    ))
    .with_approval_ledger(Arc::clone(&tools.approval_ledger))
    .with_escalations_eligible(runtime.escalations_eligible(&scope.chat_id))
    .with_parent_workspace_revision({
        // TS `currentWorkspace(parent.workspaceId)` + `validateWorkspace`: the parent run's
        // effective workspace (its managed worktree when isolated) as it stands now.
        let runtime = Arc::downgrade(runtime);
        let workspace_id = scope.workspace_id.clone();
        let workspace_root = scope.workspace_root.clone();
        Arc::new(move |parent: SubagentAuthorityV2| {
            let runtime = runtime.clone();
            let workspace_id = workspace_id.clone();
            let root = worktrees
                .as_ref()
                .and_then(|w| {
                    w.lock().unwrap_or_else(PoisonError::into_inner).get(&parent.run_id).map(|wt| wt.root.clone())
                })
                .or_else(|| workspace_root.clone());
            Box::pin(async move {
                let Some(runtime) = runtime.upgrade() else {
                    return Ok(None);
                };
                let tools = &runtime.subagent_tools;
                let Some(ws) = tools.resolve_workspace_record(&workspace_id, root.as_deref()) else {
                    return Ok(None);
                };
                tools.validate_workspace(&ws.id, ws.folder_path.as_deref()).await?;
                Ok(Some(aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(&ws)))
            })
        })
    });
    let persistence = Arc::new(persistence);
    list.push((key, Arc::clone(&persistence)));
    if list.len() > MAX_LIVE_SUPERVISORS {
        list.remove(0);
    }
    Some(persistence)
}

fn supervisors() -> &'static SupervisorRegistry {
    static SUPERVISORS: OnceLock<SupervisorRegistry> = OnceLock::new();
    SUPERVISORS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Executes a parsed `subagent` task batch (foreground or background) through the generation's
/// [`SubagentSupervisor`]. Returns the TS-formatted tool result text.
pub(super) async fn execute_supervised(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    workspace_id: &str,
    workspace_root: Option<std::path::PathBuf>,
    generation_id: &str,
    params: &aiden_json::Value,
    parent_signal: Option<CancellationToken>,
) -> Result<String, String> {
    // TS `subagent` tool: management actions go to `SubagentSupervisor.manage` (the background
    // bridge), never through the task-batch parser.
    if matches!(
        params.get("action").and_then(aiden_json::Value::as_str),
        Some("status" | "wait" | "stop" | "steer" | "retry" | "resume" | "detach")
    ) {
        let action = aiden_subagents::contracts::parse_subagent_management_tool_action(&to_sj(params))?;
        let supervisor = generation_supervisor(runtime, chat_id, workspace_id, workspace_root, generation_id);
        return supervisor.manage(action).await;
    }
    let request = parse_subagent_tool_request(
        &to_sj(params),
        &ParseSubagentToolRequestOptions {
            allow_execution: true,
            default_execution: Some(SubagentExecutionModeV2::Background),
            env: Some(runtime.subagent_tools.env_map().clone()),
            // TS `allowCustomAgents: subagentCustomAgentsAvailable` (V2 store + rollback flag; the
            // parser also checks the flag); the supervisor resolves each approved agent at launch.
            allow_custom_agents: runtime.subagent_tools.run_store_v2.is_some()
                && runtime.subagent_tools.custom_agent_resolver().is_some()
                && aiden_subagents::feature_flag::subagent_custom_agents_enabled(runtime.subagent_tools.env_map()),
            ..ParseSubagentToolRequestOptions::default()
        },
    )?;
    let supervisor = generation_supervisor(runtime, chat_id, workspace_id, workspace_root, generation_id);
    let result = supervisor.execute_with_options(request, parent_signal, false, None).await;
    supervisor
        .flush(Some(aiden_subagents::supervisor::SupervisorFlushOptions {
            skip_transcripts: true,
            ..Default::default()
        }))
        .await;
    result
}

/// The generation's [`SubagentSupervisor`] (one per chat generation, shared by task batches and
/// the workflow supervisor's launch budget).
pub(super) fn generation_supervisor(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    workspace_id: &str,
    workspace_root: Option<std::path::PathBuf>,
    generation_id: &str,
) -> Arc<SubagentSupervisor> {
    // Scoped to this app's runtime: ids repeat across app instances in one process.
    let key = format!("{:p}\0{chat_id}\0{generation_id}", Arc::as_ptr(runtime));
    let mut list = supervisors().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, s)) = list.iter().find(|(k, _)| *k == key) {
        Arc::clone(s)
    } else {
        let s = new_supervisor(
            Arc::clone(runtime),
            SupervisorScope {
                chat_id: chat_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                workspace_root,
                generation_id: generation_id.to_owned(),
                provider_id: String::new(),
                model_id: String::new(),
            },
            SubagentExecutionModeV2::Foreground,
            runtime.turn_context(chat_id),
        );
        list.push((key, Arc::clone(&s)));
        if list.len() > MAX_LIVE_SUPERVISORS {
            list.remove(0);
        }
        s
    }
}

/// Quit: lets go of this app's supervisors and their run records, which hold its services.
pub(super) fn release_supervisors(runtime: &DesktopSubagentRuntime) {
    let app = format!("{:p}\0", std::ptr::from_ref(runtime));
    supervisors().lock().unwrap_or_else(PoisonError::into_inner).retain(|(k, _)| !k.starts_with(&app));
    foreground_persistences().lock().unwrap_or_else(PoisonError::into_inner).retain(|(k, _)| !k.starts_with(&app));
}

/// An approved custom agent resolved at launch (TS `resolveCustomAgent` +
/// `applyCustomAgentNarrowing` inputs).
pub(super) struct DesktopResolvedCustomAgent {
    pub name: String,
    pub digest: String,
    pub prompt_body: String,
    pub definition: aiden_subagents::custom_agents::ParsedCustomSubagentDefinition,
}

impl DesktopResolvedCustomAgent {
    /// TS `applyCustomAgentNarrowing` over a requested capability set and turn limit.
    pub fn narrow(
        &self,
        requested_role: aiden_subagents::wire::SubagentRole,
        requested: aiden_subagents::contracts::SubagentRequestedCapabilities,
        requested_max_turns: Option<u32>,
        requested_model: Option<String>,
        requested_effort: Option<String>,
    ) -> Result<aiden_subagents::custom_agents::CustomAgentNarrowedExecution, String> {
        aiden_subagents::custom_agents::apply_custom_agent_narrowing(
            aiden_subagents::custom_agents::CustomAgentNarrowingInput {
                definition: &self.definition,
                requested_role,
                requested_capabilities: requested,
                inherited_read_ceiling: aiden_subagents::capability_profile::SUBAGENT_READ_TOOL_NAMES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                requested_max_turns,
                default_max_turns: aiden_subagents::contracts::MAX_SUBAGENT_REQUESTED_TURNS,
                requested_model,
                requested_effort,
            },
        )
    }

    /// The 8th intersecting authority term on an already-minted authority: a custom agent only
    /// narrows (never widens) read, write and shell, and never grants web, MCP or delegation.
    pub fn narrow_capabilities(&self, caps: &mut aiden_subagents::authority_v2::SubagentCapabilitySetV2) {
        let requested = aiden_subagents::contracts::SubagentRequestedCapabilities {
            workspace_read: caps.workspace_read,
            workspace_write: caps.workspace_write,
            shell: Some(caps.shell),
            delegate: Some(false),
            web: caps.web,
            mcp: Vec::new(),
            mcp_mutations: None,
        };
        match self.narrow(self.definition.base_role, requested, None, None, None) {
            Ok(n) => {
                caps.workspace_read &= n.capabilities.workspace_read;
                caps.workspace_write &= n.capabilities.workspace_write;
                caps.shell &= n.capabilities.shell == Some(true);
            }
            Err(_) => {
                caps.workspace_write = false;
                caps.shell = false;
            }
        }
        caps.web = false;
        caps.delegation = false;
        caps.mcp.clear();
    }
}

/// TS `resolveCustomAgent(agentName, workspaceRoot)`: the launch-time approved definition, or
/// the TS refusal text.
pub(super) fn resolve_custom_agent(
    runtime: &DesktopSubagentRuntime,
    agent_name: &str,
    workspace_root: Option<&std::path::Path>,
) -> Result<DesktopResolvedCustomAgent, String> {
    let service = runtime
        .subagent_tools
        .custom_agent_resolver()
        .ok_or_else(|| "Custom subagents are unavailable for this run.".to_owned())?;
    let resolved = service.resolve_for_launch(agent_name, workspace_root)?;
    Ok(DesktopResolvedCustomAgent {
        name: resolved.definition.name.clone(),
        digest: resolved.definition.digest.clone(),
        prompt_body: resolved.definition.prompt_body.clone(),
        definition: resolved.definition,
    })
}

pub(super) fn chat_supervisors(runtime: &DesktopSubagentRuntime, chat_id: &str) -> Vec<Arc<SubagentSupervisor>> {
    let prefix = format!("{:p}\0{chat_id}\0", std::ptr::from_ref(runtime));
    supervisors()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .map(|(_, s)| Arc::clone(s))
        .collect()
}

/// TS `subagentSupervisor.getDetachableForegroundRun(runId)` over this runtime's live
/// generation supervisors of `chat_id`.
pub(super) fn detachable_foreground_run(
    runtime: &DesktopSubagentRuntime,
    chat_id: &str,
    run_id: &str,
) -> Option<aiden_subagents::supervisor::SupervisorDetachableRun> {
    chat_supervisors(runtime, chat_id).iter().rev().find_map(|s| s.detachable_foreground_run(run_id))
}

/// Steers a live foreground child of this chat (TS `deliverLiveInstruction("steer", ...)` through
/// the supervisor's live steer slot). `false` when no supervisor owns a live child with that id.
pub(super) fn steer_foreground_run(
    runtime: &DesktopSubagentRuntime,
    chat_id: &str,
    run_id: &str,
    instruction: &str,
) -> bool {
    chat_supervisors(runtime, chat_id).iter().rev().any(|s| s.steer_live_child(run_id, instruction))
}

/// Stops a supervised live run by id in any of this chat's supervisors.
pub(super) async fn stop_supervised_run(run_id: &str) -> bool {
    use aiden_subagent_tools::abort::CancellationReasonExt;
    if let Some(signal) = live_run_signals().lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned() {
        signal.cancel_with_reason(OWNER_STOP_REASON);
    }
    let list: Vec<Arc<SubagentSupervisor>> =
        supervisors().lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(_, s)| Arc::clone(s)).collect();
    for s in list {
        if s.stop_run(run_id).await {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use aiden_subagents::transcript_store::{
        SubagentObservedEvent, SubagentTranscriptFinishStatus, SubagentTranscriptRecorder,
        SubagentTranscriptRecorderOptions, SubagentTranscriptSink,
    };
    use aiden_subagents::wire::{SubagentTranscriptUpdateV1, SubagentTranscriptV1};
    use futures_util::future::BoxFuture;

    use super::to_aj;

    /// Saves only what the helper chat reader accepts (`parseSubagentTranscript`), as the desktop
    /// sink does.
    #[derive(Default)]
    struct StrictSink {
        saves: Mutex<Vec<bool>>,
    }

    impl SubagentTranscriptSink for StrictSink {
        fn persist<'a>(
            &'a self,
            transcript: SubagentTranscriptV1,
            _is_final: bool,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let wire = serde_json::to_value(&transcript).map_err(|e| e.to_string())?;
                let ok = aiden_transcript_core::subagent_transcript::parse_subagent_transcript(&to_aj(&wire)).is_some();
                self.saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(ok);
                if ok { Ok(()) } else { Err("The helper transcript could not be saved.".to_owned()) }
            })
        }

        fn publish(&self, _update: SubagentTranscriptUpdateV1) {}
    }

    /// A helper that thinks, calls a tool that is still running, and later finishes it records a
    /// transcript the helper chat can read at every save.
    #[tokio::test]
    async fn recorded_thinking_and_tool_steps_are_readable_by_the_helper_chat() {
        let sink = Arc::new(StrictSink::default());
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
        let mut opts = SubagentTranscriptRecorderOptions::new(
            "run-strict",
            "Read the notes.",
            Arc::clone(&sink) as Arc<dyn SubagentTranscriptSink>,
        );
        let c = Arc::clone(&clock);
        opts.now = Some(Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst)));
        let recorder = SubagentTranscriptRecorder::new(opts);
        let events = [
            SubagentObservedEvent::MessageStart,
            SubagentObservedEvent::ThinkingStart,
            SubagentObservedEvent::ThinkingEnd,
            SubagentObservedEvent::TextDelta("Asking first.".to_owned()),
            SubagentObservedEvent::ToolCallStart { id: "provider-1".to_owned(), name: "contact_supervisor".to_owned() },
            SubagentObservedEvent::MessageEnd { text: "Asking first.".to_owned() },
            SubagentObservedEvent::ToolExecutionStart {
                tool_call_id: "provider-1".to_owned(),
                tool_name: "contact_supervisor".to_owned(),
                args: serde_json::Value::Null,
            },
            SubagentObservedEvent::ToolExecutionStart {
                tool_call_id: "provider-2".to_owned(),
                tool_name: "read_file".to_owned(),
                args: serde_json::json!({ "path": "notes/a.md" }),
            },
            SubagentObservedEvent::ToolExecutionEnd {
                tool_call_id: "provider-2".to_owned(),
                is_error: false,
                line_changes: None,
            },
            SubagentObservedEvent::ToolExecutionEnd {
                tool_call_id: "provider-1".to_owned(),
                is_error: false,
                line_changes: None,
            },
        ];
        for event in &events {
            recorder.observe(event);
            clock.fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
            recorder.tick().await;
        }
        recorder.finish(SubagentTranscriptFinishStatus::Completed).await;
        let saves = sink.saves.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        assert!(saves.len() >= 2, "the recorder saved while the tools ran and at the end: {saves:?}");
        assert!(saves.iter().all(|ok| *ok), "every save is readable: {saves:?}");
    }
}
