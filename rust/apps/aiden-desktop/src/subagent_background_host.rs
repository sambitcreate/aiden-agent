//! Desktop background subagent runtime host: the Rust side of TS `background-subagent-main.ts`
//! (`backgroundSubagentMain`, `backgroundRetryResumeMain`, `installBackgroundSubagentMainControls`)
//! and the `launch` / `manage` half of `subagent-background-bridge.ts`.
//!
//! - One [`BackgroundSubagentCoordinatorV2`] per desktop runtime, over the production V2 run
//!   store's private background lifecycle records (`background_get/put/list`), or an in-memory
//!   store when the V1 rollback selection is active.
//! - Its [`BackgroundChildDriver`] runs each accepted run's child through the same desktop child
//!   session as foreground runs ([`DesktopSupervisorHooks::run_child`]) with the run's own
//!   background authority, or adopts a detached foreground child (`detachedRunner`).
//! - `createBackgroundRetryResumeAdapter` re-runs terminal background runs (tool `retry` /
//!   `resume`), `SubagentBackgroundBridge::detach_run` moves a live foreground helper, and the
//!   coordinator answers `status` / `wait` / `stop` / `steer` (TS `manage`).
//! - `installBackgroundSubagentMainControls`: the coordinator is the control plane's background
//!   delegate and `createSubagentRetryPreparationAdapterV2` its retry preparation.
//!
//! Child of `subagent_supervisor_bridge` so it can build [`DesktopSupervisorHooks`].

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use aiden_core::IdSource;
use aiden_subagent_tools::abort::CancellationReasonExt;
use aiden_subagent_tools::background::bridge::{
    BackgroundBridgeManagement, BackgroundBridgeRuntime, BackgroundTaskLaunchRequest, BackgroundTaskLauncher,
    LaunchedBackgroundTask,
};
use aiden_subagent_tools::background::detach::{
    DetachableForegroundSubagentRun, SubagentBackgroundBridge, SubagentBackgroundDetachInput,
};
use aiden_subagent_tools::background::foreground_retry::{
    SubagentRetryChatRecord, SubagentRetryPreparationDependenciesV2, SubagentRetryPreparationRequestV2,
    SubagentRetryStoreV2, create_subagent_retry_preparation_adapter_v2,
};
use aiden_subagent_tools::background::launch::{
    BackgroundCustomAgent, BackgroundLaunchFn, BackgroundSubagentExecutionV2, BackgroundSubagentLaunchInputV2,
    BackgroundSubagentPreparedLaunchV2, LiveSubagentWorkspace, ResolvedSubagentModel, ResolvedSubagentModelRuntime,
    ResolvedSubagentProvider, safe_background_task_preview,
};
use aiden_subagent_tools::background::retry_resume::{
    BackgroundRetryChatRecord, BackgroundRetryResumeAdapter, BackgroundRetryResumeDependencies, BackgroundRunScope,
    create_background_retry_resume_adapter,
};
use aiden_subagent_tools::file_mutation::workspace_write::WorkspaceRecord;
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
    BackgroundManagementAction, BackgroundManagementRequest, BackgroundSubagentCoordinatorV2,
    BackgroundSubagentLifecycleV2, BackgroundSubagentStorePort, MemoryBackgroundSubagentStore,
};
use aiden_subagents::contracts::{
    SubagentManagementToolAction, SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus, SubagentToolRequest,
};
use aiden_subagents::control_v2::{
    BackgroundControlBridge, PreparedRetryRun, RetryPreparationRequest, SubagentControlChatScope, SubagentControlMainV2,
};
use aiden_subagents::event_projector::{SubagentEventProjector, SubagentEventProjectorOptions};
use aiden_subagents::forked_context::create_fresh_subagent_context;
use aiden_subagents::run_store_v2::{BackgroundSubagentRunV2, SubagentRunStoreV2, background_run_native_manifest_v2};
use aiden_subagents::safe_text::sanitize_subagent_snapshot_text;
use aiden_subagents::supervisor::{
    BoxFuture, ChildSteerSlot, SubagentRunIdentity, SupervisorChildInput, SupervisorChildTelemetry,
    SupervisorDetachableRun,
};
use aiden_subagents::transcript_store::SubagentTranscriptFinishStatus;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRunSnapshot, SubagentRunSnapshotV2, SubagentRunStateV2,
    parse_subagent_run_snapshot_v2,
};
use aiden_transcript_core::subagent_transcript::SubagentTranscriptEntry;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::super::turn_permission::{lower, saved_permission};
use super::super::{AppEvent, DesktopSubagentRuntime, SubagentsEvent, UiEvent, now_ms};
use super::{DesktopSupervisorHooks, DesktopTranscriptSink, RunAuthorities};

/// TS `DEFAULT_BACKGROUND_DEADLINE_MS`.
const DEFAULT_BACKGROUND_DEADLINE_MS: u64 = 10 * 60_000;

// ============================================================================
// Store port over the production V2 run store.
// ============================================================================

struct RunStoreBackgroundPort(Arc<SubagentRunStoreV2>);

impl BackgroundSubagentStorePort for RunStoreBackgroundPort {
    fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { self.0.background_get(run_id).await.map_err(|e| e.to_string()) })
    }

    fn put<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        expected_revision: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move { self.0.background_put(run, expected_revision).await.map_err(|e| e.to_string()) })
    }

    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
        Box::pin(async move { self.0.background_list().await.map_err(|e| e.to_string()) })
    }
}

// ============================================================================
// Live children.
// ============================================================================

#[derive(Clone)]
struct LiveBackgroundChild {
    signal: CancellationToken,
    steer: Option<Arc<dyn Fn(String) + Send + Sync>>,
    cancel: Option<Arc<dyn Fn(Option<String>) + Send + Sync>>,
}

type LaunchMap = Arc<Mutex<HashMap<String, BackgroundSubagentLaunchInputV2>>>;
type LiveMap = Arc<Mutex<HashMap<String, LiveBackgroundChild>>>;

fn stop_live_child(live: &LiveMap, run_id: &str, reason: &str) {
    let child = live.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned();
    if let Some(child) = child {
        child.signal.cancel_with_reason(reason.to_owned());
        if let Some(cancel) = child.cancel {
            cancel(Some(reason.to_owned()));
        }
    }
}

/// TS `onSnapshot` / `onTerminal` publication: a background record's snapshot reaches the chat
/// (panel, sidebar Working mark) and the durable writer, with the store's native manifest.
fn publish_run(runtime: &DesktopSubagentRuntime, run: &BackgroundSubagentRunV2) {
    runtime.register_manifest(background_run_native_manifest_v2(run));
    let chat_id = run.snapshot.chat_id.clone();
    runtime.emit_snapshot(&chat_id, SubagentRunSnapshot::V2(Box::new(run.snapshot.clone())));
    runtime.ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::BackgroundCountChanged { chat_id })));
}

/// TS runtime-core `outcomeFromTaskResult` (structured output reports through
/// `formatBackgroundStructuredReport`); a thrown child fails with its error.
fn completion_from_result(result: Result<SubagentTaskResult, String>) -> BackgroundChildCompletion {
    match result {
        Ok(r) => aiden_subagents::background_runtime::background_outcome_from_task_result(&r),
        Err(err) => BackgroundChildCompletion::new(SubagentRunStateV2::Failed, Some(err)),
    }
}

// ============================================================================
// Child driver (TS `runChild: runProductionSubagentChild` + `detachedRunner`).
// ============================================================================

struct DesktopBackgroundDriver {
    runtime: Weak<DesktopSubagentRuntime>,
    launches: LaunchMap,
    live: LiveMap,
    /// TS `backgroundRuntime.onTerminal` / `onNeedsAttention` subscribers (the `wait` action).
    settled: Arc<tokio::sync::Notify>,
    /// TS `backgroundSubagentMain.onTerminal((run) => backgroundSubagentNoticesMain.onTerminal(run))`.
    notices: Arc<aiden_subagents::background_runtime::BackgroundSubagentNotices>,
    /// The coordinator this driver serves (set once it exists): a background helper's question
    /// marks its run as waiting on the person through it (TS `coordinator?.markNeedsAttention`).
    coordinator: Arc<std::sync::OnceLock<Weak<BackgroundSubagentCoordinatorV2>>>,
}

/// TS background runtime `contactSupervisor: (hooks) => createContactSupervisorTool({ execution:
/// "background", ... })`: the helper may ask its parent chat; the run shows Needs attention while
/// a decision waits, and the parent chat gets a notice.
fn background_contact_supervisor(
    registry: Arc<aiden_subagents::escalation_v2::SubagentEscalationRegistryV2>,
    coordinator: Weak<BackgroundSubagentCoordinatorV2>,
    notices: Arc<aiden_subagents::background_runtime::BackgroundSubagentNotices>,
    snapshot: &aiden_subagents::wire::SubagentRunSnapshotV2,
    authority: &SubagentAuthorityV2,
) -> aiden_subagents::child_runtime::SubagentContactSupervisorFactory {
    use aiden_subagents::escalation_v2::{ContactSupervisorTool, ContactSupervisorToolOptions};
    let run_id = snapshot.run_id.clone();
    let chat_id = authority.chat_id.clone();
    let workspace_id = authority.workspace_id.clone();
    let role = snapshot.role;
    let label = snapshot.label.clone();
    let outside = authority.capabilities.web || !authority.capabilities.mcp.is_empty();
    // Coordinator writes keep their order (TS awaits each one in the tool).
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<(bool, String)>>();
    {
        let run_id = run_id.clone();
        tokio::spawn(async move {
            while let Some(update) = rx.recv().await {
                let Some(coordinator) = coordinator.upgrade() else { continue };
                let outcome = match update {
                    Some((false, activity)) => coordinator.update_progress_activity(&run_id, &activity).await.map(drop),
                    Some((true, activity)) => coordinator.mark_needs_attention(&run_id, &activity).await.map(drop),
                    None => coordinator.resume_from_needs_attention(&run_id).await.map(drop),
                };
                drop(outcome);
            }
        });
    }
    Arc::new(move |hooks: aiden_subagents::child_runtime::SubagentContactSupervisorHooks| {
        let (activity_tx, attention_tx, resumed_tx) = (tx.clone(), tx.clone(), tx.clone());
        let (notices, notice_chat, notice_run) = (Arc::clone(&notices), chat_id.clone(), run_id.clone());
        let (pause, resume) = (Arc::clone(&hooks.pause_deadline), Arc::clone(&hooks.resume_deadline));
        Some(Arc::new(ContactSupervisorTool::new(ContactSupervisorToolOptions {
            registry: Arc::clone(&registry),
            run_id: run_id.clone(),
            chat_id: chat_id.clone(),
            workspace_id: workspace_id.clone(),
            role,
            label: label.clone(),
            execution: SubagentExecutionModeV2::Background,
            untrusted_outside_context: outside,
            is_reporting_turn: Some(Arc::clone(&hooks.is_reporting_turn)),
            on_progress_activity: Some(Arc::new(move |activity: &str| {
                drop(activity_tx.send(Some((false, activity.to_owned()))));
            })),
            mark_needs_attention: Arc::new(move |activity: &str| {
                drop(attention_tx.send(Some((true, activity.to_owned()))));
            }),
            resume_from_needs_attention: Arc::new(move || drop(resumed_tx.send(None))),
            pause_deadline: Some(Arc::new(move || pause())),
            resume_deadline: Some(Arc::new(move || resume())),
            without_inference_lease: Some(Arc::clone(&hooks.without_inference_lease)),
            on_post_parent_notice: Some(Arc::new(move |notice| {
                let (notices, chat_id, run_id) = (Arc::clone(&notices), notice_chat.clone(), notice_run.clone());
                tokio::spawn(async move {
                    notices.post_escalation_notice(&chat_id, &run_id, notice).await;
                });
            })),
            timeout_ms: None,
        })))
    })
}

/// TS `backgroundSubagentNoticesMain`'s `post: noticeDelivery.post(post)`: a coalesced
/// completion notice goes through the desktop's one notice delivery (`github_pr`, TS
/// `NoticeDelivery`): held while the chat's answer runs, an idle chat woken (at most six times an
/// hour) when the notice may wake it, otherwise recorded in the transcript.
struct DesktopSubagentNoticePoster {
    ui: crate::app::UiSender,
}

/// How long a notice waits for the window to take it (TS `noticeDelivery.post` resolves when
/// the window has delivered, queued, recorded or dropped it).
const SUBAGENT_NOTICE_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

impl aiden_subagents::background_runtime::NoticePoster for DesktopSubagentNoticePoster {
    fn post<'a>(
        &'a self,
        payload: aiden_subagents::background_runtime::SubagentNoticePayload,
    ) -> BoxFuture<'a, aiden_subagents::background_runtime::NoticePostOutcome> {
        use aiden_github::follow_through::{AgentNoticeOutcome, AgentNoticeSource, AgentNoticeTone, agent_notice};
        use aiden_subagents::background_runtime::NoticePostOutcome;
        let ui = self.ui.clone();
        Box::pin(async move {
            let tone = match payload.tone.as_str() {
                "success" => AgentNoticeTone::Success,
                "failure" => AgentNoticeTone::Failure,
                _ => AgentNoticeTone::Info,
            };
            let Ok(notice) =
                agent_notice(AgentNoticeSource::Subagent, tone, &payload.title, &payload.summary, payload.outside)
            else {
                return NoticePostOutcome::Dropped;
            };
            let (reply, answer) = std::sync::mpsc::channel();
            let sent = ui.try_send(crate::app::UiEvent::App(crate::app::AppEvent::GitHub(
                crate::github_pr::GitHubEvent::Notice {
                    chat_id: payload.chat_id.clone(),
                    notice,
                    text: payload.text,
                    wake: payload.wake,
                    reply,
                },
            )));
            if !sent {
                return NoticePostOutcome::Dropped;
            }
            let outcome = tokio::task::spawn_blocking(move || answer.recv_timeout(SUBAGENT_NOTICE_REPLY_TIMEOUT))
                .await
                .ok()
                .and_then(Result::ok);
            match outcome {
                Some(AgentNoticeOutcome::Delivered) => NoticePostOutcome::Woke,
                Some(AgentNoticeOutcome::Queued | AgentNoticeOutcome::Recorded) => NoticePostOutcome::Recorded,
                Some(AgentNoticeOutcome::Dropped { .. }) | None => NoticePostOutcome::Dropped,
            }
        })
    }
}

impl DesktopBackgroundDriver {
    #[allow(clippy::too_many_arguments, reason = "one argument per TS runChild input the driver owns")]
    async fn run_child(
        runtime: Arc<DesktopSubagentRuntime>,
        run: BackgroundSubagentRunV2,
        full_task: String,
        launch: BackgroundSubagentLaunchInputV2,
        signal: CancellationToken,
        steer_slot: ChildSteerSlot,
        coordinator: Weak<BackgroundSubagentCoordinatorV2>,
        notices: Arc<aiden_subagents::background_runtime::BackgroundSubagentNotices>,
    ) -> Result<SubagentTaskResult, String> {
        let snapshot = &run.snapshot;
        let authority: SubagentAuthorityV2 = launch.prepared.authority.clone();
        let mut request: SubagentTaskRequest = launch.execution.request.clone().unwrap_or(SubagentTaskRequest {
            previous_run_id: None,
            role: snapshot.role,
            label: snapshot.label.clone(),
            task: full_task.clone(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: None,
            acceptance: None,
            agent: None,
        });
        request.task = full_task;
        let workspace_root =
            Some(launch.execution.workspace_root.clone()).filter(|r| !r.is_empty()).map(std::path::PathBuf::from);
        let permission =
            if launch.execution.permission.is_empty() { "ask".to_owned() } else { launch.execution.permission.clone() };
        let authorities: RunAuthorities = Arc::new(Mutex::new(HashMap::new()));
        authorities.lock().unwrap_or_else(PoisonError::into_inner).insert(snapshot.run_id.clone(), authority.clone());
        // The lifecycle owns this run's snapshots (CAS revisions); the projector only feeds
        // context usage and telemetry, never publishes.
        let projector = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
            generation_id: snapshot.generation_id.clone(),
            chat_id: snapshot.chat_id.clone(),
            workspace_id: snapshot.workspace_id.clone(),
            persist: None,
            publish: None,
            publish_context_usage: Some(runtime.context_usage_publisher(&snapshot.chat_id)),
            now: None,
        })));
        let hooks = DesktopSupervisorHooks {
            runtime: Arc::clone(&runtime),
            chat_id: snapshot.chat_id.clone(),
            workspace_id: snapshot.workspace_id.clone(),
            workspace_root: workspace_root.clone(),
            generation_id: snapshot.generation_id.clone(),
            execution: SubagentExecutionModeV2::Background,
            projector,
            authorities,
            worktrees: Arc::default(),
            agent_names: Arc::default(),
            shell_grants: Arc::default(),
            write_grants: Arc::default(),
            pinned_response_model_verification: launch.execution.response_model_verification.clone(),
            foreground: None,
            parent_permission: saved_permission(&permission),
            compaction: crate::turns::context_lifecycle::turn_compaction_preferences(
                runtime.subagent_tools.config_stores(),
            ),
        };
        // TS `preGrantedRunGrant` / `preGrantedShellRunGrant`: the launch's upfront run grants
        // (first launch: `prepareHybridBackgroundRunGrants`; re-runs: the Full re-run grants).
        if let Some(grant) =
            launch.execution.workspace_write_approval.as_ref().and_then(|plan| plan.write_run_grant.clone())
        {
            hooks.write_grants.lock().unwrap_or_else(PoisonError::into_inner).insert(snapshot.run_id.clone(), grant);
        }
        if let Some(grant) = [&launch.execution.shell_approval, &launch.execution.acceptance_host_shell]
            .into_iter()
            .find_map(|plan| plan.as_ref().and_then(|p| p.shell_run_grant.clone()))
        {
            hooks.shell_grants.lock().unwrap_or_else(PoisonError::into_inner).insert(snapshot.run_id.clone(), grant);
        }
        let context = create_fresh_subagent_context(&snapshot.chat_id, &snapshot.generation_id)?;
        let recorder = {
            let sink =
                Arc::new(DesktopTranscriptSink { runtime: Arc::clone(&runtime), chat_id: snapshot.chat_id.clone() });
            let options = aiden_subagents::transcript_store::SubagentTranscriptRecorderOptions::new(
                &snapshot.run_id,
                request.task.clone(),
                sink,
            );
            Arc::new(aiden_subagents::transcript_store::SubagentTranscriptRecorder::new(options))
        };
        // TS background runtime `execution.createWatchdogController(...)` for depth-1 runs: the
        // child's mid-run checks.
        let watchdog_controller = hooks
            .prepared_watchdog_controller(&request, &authority)
            .map(aiden_subagent_tools::watchdog::runner::supervisor_watchdog_controller);
        let watchdog = watchdog_controller.as_ref().and_then(|c| c.child_hook.clone());
        let watchdog_boundary = watchdog_controller.and_then(|c| c.boundary_runner);
        let identity = SubagentRunIdentity {
            run_id: snapshot.run_id.clone(),
            group_id: snapshot.group_id.clone(),
            child_id: snapshot.child_id.clone(),
        };
        let acceptance_request = request.clone();
        let acceptance_authority = authority.clone();
        let acceptance_signal = signal.clone();
        // TS `acceptanceAttestationRequired: shouldRunAcceptance && (mode attested || checked)`.
        let acceptance_attestation_required = {
            let mut deps = aiden_subagents::supervisor::SupervisorHooks::acceptance_dependencies(
                &hooks, &identity, &request, &authority,
            );
            if deps.watchdog_boundary.is_none() {
                deps.watchdog_boundary = watchdog_boundary.clone();
            }
            aiden_subagents::supervisor::acceptance_attestation_required(
                &deps,
                SubagentExecutionModeV2::Background,
                &request,
                &authority,
            )
        };
        let escalation_authority = authority.clone();
        let input = SupervisorChildInput {
            identity: SubagentRunIdentity {
                run_id: snapshot.run_id.clone(),
                group_id: snapshot.group_id.clone(),
                child_id: snapshot.child_id.clone(),
            },
            request,
            context,
            max_turns: authority.budgets.max_turns,
            deadline_ms: authority.budgets.deadline_ms,
            provider_id: snapshot.provider_id.clone().unwrap_or_default(),
            model_id: snapshot.model_id.clone(),
            thinking_level: launch.execution.thinking_level.clone(),
            authority: Some(authority),
            stop_flag: Arc::new(AtomicBool::new(false)),
            signal: signal.clone(),
            cancel_reason: Arc::new(Mutex::new(None)),
            compaction_engine: None,
            workspace_root: launch.execution.workspace_root.clone(),
            permission,
            telemetry: Arc::new(SupervisorChildTelemetry::standalone(&snapshot.run_id, signal)),
            consume_network_operation: None,
            execute_nested: None,
            transcript: Some(Arc::clone(&recorder)),
            on_cleanup_failure: Arc::new(|| {}),
            model_selection: None,
            steer_slot,
            custom_agent: launch.execution.custom_agent.as_ref().map(|a| {
                aiden_subagents::supervisor::SupervisorDetachCustomAgent {
                    name: a.name.clone(),
                    prompt_body: a.prompt_body.clone(),
                    digest: a.digest.clone(),
                }
            }),
            watchdog,
            read_tool_ceiling: Some(launch.execution.inherited_ceiling.clone()),
            allowed_write_tools: launch.execution.custom_agent_allowed_write_tools.clone(),
            // TS background launches resolve no agent profile; a detached run's role prompt
            // already carries its refinement / memory block.
            agent_profile: None,
            acceptance_attestation_required,
            contact_supervisor: Some(background_contact_supervisor(
                runtime.escalation_registry(),
                coordinator,
                notices,
                snapshot,
                &escalation_authority,
            )),
            cached_fork: None,
        };
        let result = aiden_subagents::supervisor::SupervisorHooks::run_child(&hooks, input).await;
        // TS `finally { dependencies.escalationRegistry?.cancelRun(handle.runId) }`.
        runtime.escalation_registry().cancel_run(&snapshot.run_id, "Subagent run stopped.");
        // TS background runtime: the acceptance gate runs after the child and before the run's
        // worktree is finalized (the worktree driver finalizes once this returns).
        let result = match result {
            Ok(raw) => Ok(Self::run_background_acceptance(
                &runtime,
                &hooks,
                &identity,
                &acceptance_request,
                &acceptance_authority,
                raw,
                launch.execution.workspace_root.clone(),
                acceptance_signal,
                watchdog_boundary,
            )
            .await),
            Err(err) => Err(err),
        };
        recorder
            .finish(match &result {
                Ok(r) if r.status == SubagentTaskStatus::Completed => SubagentTranscriptFinishStatus::Completed,
                Ok(r) if r.status == SubagentTaskStatus::Interrupted => SubagentTranscriptFinishStatus::Cancelled,
                _ => SubagentTranscriptFinishStatus::Failed,
            })
            .await;
        result
    }

    /// TS background runtime `evaluateSubagentAcceptanceGate`: the desktop's acceptance
    /// collaborators (host verifier holding the launch's shell grant, fresh read-only reviewer,
    /// ordered record persistence) through the shared background gate.
    #[allow(clippy::too_many_arguments, reason = "one argument per TS gate input the driver owns")]
    async fn run_background_acceptance(
        runtime: &Arc<DesktopSubagentRuntime>,
        hooks: &DesktopSupervisorHooks,
        identity: &SubagentRunIdentity,
        request: &SubagentTaskRequest,
        authority: &SubagentAuthorityV2,
        raw: SubagentTaskResult,
        workspace_root: String,
        signal: CancellationToken,
        watchdog_boundary: Option<Arc<dyn aiden_subagents::acceptance::SubagentAcceptanceWatchdogRunner>>,
    ) -> SubagentTaskResult {
        let mut deps =
            aiden_subagents::supervisor::SupervisorHooks::acceptance_dependencies(hooks, identity, request, authority);
        if deps.watchdog_boundary.is_none() {
            deps.watchdog_boundary = watchdog_boundary;
        }
        aiden_subagent_tools::background::acceptance::run_background_acceptance_gate(
            host_for(runtime).coordinator(),
            deps,
            identity,
            request,
            authority,
            raw,
            workspace_root,
            signal,
        )
        .await
    }
}

impl BackgroundChildDriver for DesktopBackgroundDriver {
    fn create_child(&self, run: &BackgroundSubagentRunV2) -> Result<(), String> {
        if !self.launches.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&run.snapshot.run_id) {
            return Err("Background subagent launch context is unavailable.".to_owned());
        }
        if self.runtime.upgrade().is_none() {
            return Err("The desktop subagent runtime is shutting down.".to_owned());
        }
        // The child exists from here on: a Stop that lands before `start_child` still reaches it.
        self.live.lock().unwrap_or_else(PoisonError::into_inner).insert(
            run.snapshot.run_id.clone(),
            LiveBackgroundChild { signal: CancellationToken::new(), steer: None, cancel: None },
        );
        Ok(())
    }

    fn start_child<'a>(
        &'a self,
        run: BackgroundSubagentRunV2,
        full_task: String,
        _safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
        Box::pin(async move {
            let run_id = run.snapshot.run_id.clone();
            let Some(runtime) = self.runtime.upgrade() else {
                return Err("The desktop subagent runtime is shutting down.".to_owned());
            };
            let Some(launch) = self.launches.lock().unwrap_or_else(PoisonError::into_inner).get(&run_id).cloned()
            else {
                return Err("Background subagent launch context is unavailable.".to_owned());
            };
            let steer_slot = ChildSteerSlot::default();
            let signal = {
                let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
                let entry = live.entry(run_id.clone()).or_insert_with(|| LiveBackgroundChild {
                    signal: CancellationToken::new(),
                    steer: None,
                    cancel: None,
                });
                if let Some(detached) = launch.execution.detached_runner.as_ref() {
                    entry.steer.clone_from(&detached.steer);
                    entry.cancel = Some(Arc::clone(&detached.cancel));
                } else {
                    // TS `onChildCreated`: background steering reaches the live child session.
                    let slot = steer_slot.clone();
                    entry.steer = Some(Arc::new(move |instruction: String| {
                        slot.steer(&instruction);
                    }));
                }
                entry.signal.clone()
            };
            if signal.is_cancelled() {
                // Stopped between acceptance and start: never run the child.
                self.live.lock().unwrap_or_else(PoisonError::into_inner).remove(&run_id);
                if let Some(detached) = launch.execution.detached_runner.as_ref() {
                    (detached.cancel)(Some("Subagent run stopped by its owner.".to_owned()));
                }
                return Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Stopped, None));
            }
            let result = match launch.execution.detached_runner.clone() {
                // TS `detachedRunner`: adopt the still-running foreground child; its result settles
                // the background record.
                Some(detached) => Ok((detached.wait_for_result)(signal).await),
                None => {
                    let coordinator = self.coordinator.get().cloned().unwrap_or_default();
                    let notices = Arc::clone(&self.notices);
                    Self::run_child(runtime, run, full_task, launch, signal, steer_slot, coordinator, notices).await
                }
            };
            // The wrapping `WorktreeFinalizingDriver` finalizes the allocated worktree.
            self.live.lock().unwrap_or_else(PoisonError::into_inner).remove(&run_id);
            Ok(completion_from_result(result))
        })
    }

    fn deliver_steer(&self, run_id: &str, instruction: &str) {
        let steer = self.live.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).and_then(|c| c.steer.clone());
        if let Some(steer) = steer {
            steer(instruction.to_owned());
        }
    }

    fn stop_child(&self, run_id: &str, reason: &str) {
        // TS `stopChild`: `escalationRegistry?.cancelRun(handle.runId, reason.message)` first.
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.escalation_registry().cancel_run(run_id, reason);
        }
        stop_live_child(&self.live, run_id, reason);
    }

    fn on_terminal(&self, run: &BackgroundSubagentRunV2) {
        self.launches.lock().unwrap_or_else(PoisonError::into_inner).remove(&run.snapshot.run_id);
        if let Some(runtime) = self.runtime.upgrade() {
            publish_run(&runtime, run);
        }
        self.settled.notify_waiters();
        // TS `noticesMain.onTerminal(run)`: the group's first terminal run starts its coalescing
        // timer; the flush then delivers every owed run of the group in one notice.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let (notices, run) = (Arc::clone(&self.notices), run.clone());
            drop(handle.spawn(async move {
                if notices.on_terminal(&run).await {
                    let group_id = run.group_id.clone().unwrap_or_else(|| run.snapshot.group_id.clone());
                    tokio::time::sleep(std::time::Duration::from_millis(
                        aiden_subagents::background_runtime::SUBAGENT_NOTICE_COALESCE_MS,
                    ))
                    .await;
                    if let Err(error) = notices.flush_group(&run.snapshot.chat_id, &group_id).await {
                        eprintln!("subagents: Could not deliver a background helper completion notice: {error}");
                    }
                }
            }));
        }
    }

    fn on_needs_attention(&self, run: &BackgroundSubagentRunV2) {
        if let Some(runtime) = self.runtime.upgrade() {
            publish_run(&runtime, run);
        }
        self.settled.notify_waiters();
    }

    fn on_snapshot(&self, snapshot: &SubagentRunSnapshotV2) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.emit_snapshot(&snapshot.chat_id.clone(), SubagentRunSnapshot::V2(Box::new(snapshot.clone())));
            // TS background `onSnapshot`: `subagentNotificationsMain.notify(snapshot)`.
            runtime.notifications.notify(snapshot);
        }
    }
}

// ============================================================================
// The host.
// ============================================================================

/// Desktop `backgroundSubagentMain`: coordinator, launch contexts, live children, re-run adapter.
pub(crate) struct DesktopBackgroundHost {
    runtime: Weak<DesktopSubagentRuntime>,
    live: LiveMap,
    /// Startup reconciliation runs once, before the first launch is accepted.
    reconciled: tokio::sync::OnceCell<()>,
    coordinator: Arc<BackgroundSubagentCoordinatorV2>,
    lifecycle: Arc<BackgroundSubagentLifecycleV2>,
    launches: LaunchMap,
    retry_resume: BackgroundRetryResumeAdapter,
    store_is_v2: bool,
    /// Notified whenever a run turns terminal or needs attention.
    settled: Arc<tokio::sync::Notify>,
    /// TS `getOutputSchemaForRun`: launched runs' output schemas, in memory only, scoped to the
    /// launching chat and workspace.
    output_schemas: aiden_subagents::background_runtime::BackgroundOutputSchemaMemory,
    /// TS `getAcceptanceSpecForRun`: launched runs' acceptance specs with their policy digest.
    acceptance_specs: aiden_subagents::background_runtime::BackgroundAcceptanceMemory,
    /// The installed foreground retry preparation (control `retry` of a foreground run).
    foreground_retry: OnceLock<(aiden_subagents::control_v2::RetryPreparationHandler, Arc<SubagentControlMainV2>)>,
    /// The coordinator's driver: finalizes each settled run's allocated worktree.
    worktree_driver: Arc<aiden_subagent_tools::background::worktree::WorktreeFinalizingDriver>,
    /// TS runtime-core `activeAuthorities`: live from child creation until the child settles or
    /// is stopped; the background acceptance host shell reads authority through it.
    live_authorities: Arc<aiden_subagent_tools::background::acceptance::BackgroundLiveAuthorities>,
    /// TS `backgroundSubagentNoticesMain`: coalesced completion notices.
    notices: Arc<aiden_subagents::background_runtime::BackgroundSubagentNotices>,
}

/// TS `launchResolvedTasks(params)`.
struct ResolvedTaskLaunch {
    group_id: String,
    request_capabilities: Option<aiden_subagents::contracts::SubagentRequestedCapabilities>,
    tasks: Vec<SubagentTaskRequest>,
    /// `(runId, childId)` per task.
    identities: Vec<(String, String)>,
    retry_of_run_id: Option<String>,
    resumed_from_run_id: Option<String>,
    expected_custom_agent_digest: Option<String>,
}

/// The saved conversation of `run_id` as resume seed text (TS `readPriorTranscript`).
fn read_saved_transcript(runtime: &Weak<DesktopSubagentRuntime>, run_id: &str) -> Option<String> {
    let rt = runtime.upgrade()?;
    let saved = rt.transcripts.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned()?;
    Some(
        saved
            .entries
            .iter()
            .filter_map(|e| match e {
                SubagentTranscriptEntry::Task { text, .. } if !text.is_empty() => Some(format!("Task: {text}")),
                SubagentTranscriptEntry::Message { text, .. } if !text.is_empty() => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

/// Background hosts keyed by their runtime's address.
type HostRegistry = Mutex<Vec<(usize, Arc<DesktopBackgroundHost>)>>;

fn hosts() -> &'static HostRegistry {
    static HOSTS: OnceLock<HostRegistry> = OnceLock::new();
    HOSTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// The background host of `runtime` (created on first use; one per desktop runtime).
pub(crate) fn host_for(runtime: &Arc<DesktopSubagentRuntime>) -> Arc<DesktopBackgroundHost> {
    let key = Arc::as_ptr(runtime) as usize;
    let mut list = hosts().lock().unwrap_or_else(PoisonError::into_inner);
    list.retain(|(_, h)| h.runtime.strong_count() > 0);
    if let Some((_, host)) = list.iter().find(|(k, _)| *k == key) {
        return Arc::clone(host);
    }
    let host = DesktopBackgroundHost::new(runtime);
    list.push((key, Arc::clone(&host)));
    host
}

/// The background host already created for `runtime`, if any (Stop on a run it may own).
pub(crate) fn existing_host(runtime: &DesktopSubagentRuntime) -> Option<Arc<DesktopBackgroundHost>> {
    let key = std::ptr::from_ref(runtime) as usize;
    hosts().lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(k, _)| *k == key).map(|(_, h)| Arc::clone(h))
}

/// TS `validateWorkspace: assertManagedWorktreeAdmission` of a re-run or a detach.
fn workspace_admission(
    runtime: &Weak<DesktopSubagentRuntime>,
) -> Arc<dyn Fn(LiveSubagentWorkspace) -> BoxFuture<'static, Result<(), String>> + Send + Sync> {
    let runtime = runtime.clone();
    Arc::new(move |workspace: LiveSubagentWorkspace| {
        let runtime = runtime.clone();
        Box::pin(async move {
            let runtime = runtime.upgrade().ok_or_else(|| aiden_worktrees::UNAVAILABLE.to_owned())?;
            runtime.subagent_tools.validate_workspace(&workspace.id, workspace.folder_path.as_deref()).await
        })
    })
}

/// TS `inheritedSubagentReadToolCeiling(options.excludeToolNames)`: the read tools a chat's turn has
/// itself, so its helpers get no more.
pub(super) fn turn_read_tools(runtime: &DesktopSubagentRuntime, chat_id: &str) -> Vec<String> {
    let excluded = runtime.turn_audiences().of(chat_id).excluded_tool_names.into_iter().collect();
    aiden_subagents::capability_profile::inherited_subagent_read_tool_ceiling(Some(&excluded))
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// What `chat_id` may do in its workspace now, for a re-run that no turn of the chat starts.
fn chat_permission_limit(runtime: &DesktopSubagentRuntime, chat_id: &str, meta: &aiden_json::Object) -> String {
    let workspace_id = chat_meta_str(meta, "workspaceId").filter(|id| !id.is_empty());
    let workspace_id = workspace_id.as_deref().unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID);
    super::workspace_permission_str(runtime.chat_permission(chat_id, workspace_id)).to_owned()
}

fn live_workspace_from_record(record: &WorkspaceRecord) -> LiveSubagentWorkspace {
    LiveSubagentWorkspace {
        id: record.id.clone(),
        name: record.name.clone(),
        folder_path: record.folder_path.clone(),
        permission: super::workspace_permission_str(record.permission).to_owned(),
        managed_worktree: record.managed_worktree.clone(),
        created_at: record.updated_at,
        updated_at: record.updated_at,
    }
}

/// The fallback identity when the model runtime cannot resolve the pair (no Pi runtime yet):
/// provider and model ids only, so authority fingerprints still bind them.
fn identity_model_runtime(provider_id: &str, model_id: &str) -> ResolvedSubagentModelRuntime {
    ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: provider_id.to_owned(),
            kind: provider_id.to_owned(),
            label: provider_id.to_owned(),
            base_url: String::new(),
            needs_key: false,
            deployment: None,
            is_builtin: true,
        },
        model: ResolvedSubagentModel {
            provider: provider_id.to_owned(),
            id: model_id.to_owned(),
            api: String::new(),
            base_url: None,
            context_window: None,
            max_tokens: None,
        },
    }
}

/// TS `resolveModelRuntime(providerId, modelId)`: the provider record and request model the
/// desktop Pi runtime resolves (kind, label, base URL, key need, deployment, built-in; API,
/// context window, max tokens). The stream itself is resolved again at child launch.
pub(super) fn resolve_model_runtime_on(
    runtime: &DesktopSubagentRuntime,
    provider_id: &str,
    model_id: &str,
) -> Result<ResolvedSubagentModelRuntime, String> {
    let Some(pi) = runtime.pi_runtime.get() else {
        return Ok(identity_model_runtime(provider_id, model_id));
    };
    let (provider, model) = pi.model_runtime_identity(provider_id, model_id)?;
    let positive = |v: f64| (v.is_finite() && v > 0.0).then_some(v as u64);
    Ok(ResolvedSubagentModelRuntime {
        provider: ResolvedSubagentProvider {
            id: provider.id,
            kind: provider.kind,
            label: provider.label,
            base_url: provider.base_url,
            needs_key: provider.needs_key,
            deployment: provider.deployment,
            is_builtin: provider.is_builtin.unwrap_or(false),
        },
        model: ResolvedSubagentModel {
            provider: model.provider,
            id: model.id,
            api: model.api,
            base_url: Some(model.base_url).filter(|u| !u.is_empty()),
            context_window: positive(model.context_window),
            max_tokens: positive(model.max_tokens),
        },
    })
}

/// [`resolve_model_runtime_on`] through a weak runtime handle.
fn resolve_model_runtime(
    runtime: &Weak<DesktopSubagentRuntime>,
    provider_id: &str,
    model_id: &str,
) -> Result<ResolvedSubagentModelRuntime, String> {
    match runtime.upgrade() {
        Some(rt) => resolve_model_runtime_on(&rt, provider_id, model_id),
        None => Ok(identity_model_runtime(provider_id, model_id)),
    }
}

/// The supervisor's live run as the background bridge's `DetachableForegroundSubagentRun`.
fn detachable_from_supervisor(
    runtime: &DesktopSubagentRuntime,
    run: SupervisorDetachableRun,
) -> DetachableForegroundSubagentRun {
    DetachableForegroundSubagentRun {
        // The child is already running on its resolved model; an unresolvable pair keeps ids.
        runtime: resolve_model_runtime_on(runtime, &run.provider_id, &run.model_id)
            .unwrap_or_else(|_| identity_model_runtime(&run.provider_id, &run.model_id)),
        run_id: run.run_id,
        group_id: run.group_id,
        authority: run.authority,
        task: run.task,
        thinking_level: run.thinking_level,
        workspace_root: run.workspace_root,
        has_allocated_worktree: run.details.has_allocated_worktree,
        worktree_summary: run.details.worktree_summary,
        custom_agent: run.details.custom_agent.map(|a| BackgroundCustomAgent {
            name: a.name,
            prompt_body: a.prompt_body,
            digest: a.digest,
        }),
        // The detached child keeps running with the role prompt it started with.
        agent_refinement: None,
        agent_memory_prompt: None,
        // TS `watchdogController`: the live foreground controller the background run shares.
        watchdog_controller: run
            .details
            .watchdog_controller
            .and_then(|c| c.downcast::<aiden_subagent_tools::watchdog::runner::SubagentWatchdogController>().ok()),
        has_upfront_background_grants: false,
        wait_for_result: run.wait_for_result,
        steer: Some(run.steer),
        cancel: run.cancel,
        mark_detached: run.mark_detached,
    }
}

/// TS `worktreeManager: subagentWorktreeManagerMain` for callers built before the runtime
/// finished opening: each call resolves the installed manager, recording the chat's workspace.
struct DesktopRunWorktreeManager {
    runtime: Weak<DesktopSubagentRuntime>,
}

impl DesktopRunWorktreeManager {
    fn resolve(&self) -> Option<Arc<dyn aiden_subagent_tools::workflow::lanes_executor::WorkflowLaneWorktreeManager>> {
        let runtime = self.runtime.upgrade()?;
        let manager = runtime.subagent_tools.worktree_manager()?;
        let weak = Arc::downgrade(&runtime);
        Some(manager.for_chat_workspaces(Arc::new(move |chat_id: &str| {
            let runtime = weak.upgrade()?;
            let meta = runtime.chats.get_meta(chat_id).ok().flatten()?;
            chat_meta_str(&meta, "workspaceId")
        })))
    }
}

#[async_trait::async_trait]
impl aiden_subagent_tools::workflow::lanes_executor::WorkflowLaneWorktreeManager for DesktopRunWorktreeManager {
    async fn is_git_repository(&self, folder: &std::path::PathBuf) -> bool {
        match self.resolve() {
            Some(manager) => manager.is_git_repository(folder).await,
            None => false,
        }
    }

    async fn allocate_for_run(
        &self,
        run_id: &str,
        chat_id: &str,
        workspace_root: &std::path::PathBuf,
    ) -> Result<aiden_subagent_tools::workflow::lanes_executor::AllocatedLaneWorktree, String> {
        let manager = self.resolve().ok_or_else(|| "Subagent worktree management is unavailable.".to_owned())?;
        manager.allocate_for_run(run_id, chat_id, workspace_root).await
    }

    async fn validate_allocated_worktree(&self, worktree_root: &std::path::PathBuf) -> Result<(), String> {
        let manager = self.resolve().ok_or_else(|| aiden_worktrees::admission::UNAVAILABLE.to_owned())?;
        manager.validate_allocated_worktree(worktree_root).await
    }

    async fn rollback_pre_launch(&self, run_id: &str) -> bool {
        match self.resolve() {
            Some(manager) => manager.rollback_pre_launch(run_id).await,
            None => false,
        }
    }

    async fn finalize_worktree(&self, run_id: &str) -> Result<aiden_subagents::wire::SubagentWorktreeSummary, String> {
        let manager = self.resolve().ok_or_else(|| "Subagent worktree management is unavailable.".to_owned())?;
        manager.finalize_worktree(run_id).await
    }
}

fn chat_meta_str(meta: &aiden_json::Object, key: &str) -> Option<String> {
    meta.get(key).and_then(aiden_json::Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The `{ chatId, workspaceId, generationId }` a bridge launches background runs for.
#[derive(Clone)]
struct LaunchScope {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
    workspace_id: String,
    workspace_root: Option<std::path::PathBuf>,
    generation_id: String,
}

/// TS `backgroundRuntime` as the crate bridge reads it: this host's lifecycle records,
/// `stopForChat` (which republishes the stopped run) and steering through the coordinator.
struct DesktopBridgeRuntime {
    host: Weak<DesktopBackgroundHost>,
}

impl DesktopBridgeRuntime {
    fn host(&self) -> Result<Arc<DesktopBackgroundHost>, String> {
        self.host.upgrade().ok_or_else(|| "The background subagent runtime is unavailable.".to_owned())
    }
}

impl BackgroundBridgeRuntime for DesktopBridgeRuntime {
    fn list_runs_for_chat<'a>(&'a self, chat_id: &'a str) -> BoxFuture<'a, Vec<BackgroundSubagentRunV2>> {
        Box::pin(async move {
            let Ok(host) = self.host() else { return Vec::new() };
            let mut runs: Vec<BackgroundSubagentRunV2> = host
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
        Box::pin(async move { self.host()?.lifecycle.get(run_id).await })
    }

    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>> {
        Box::pin(async move { self.host()?.stop_for_chat(&scope.chat_id, &scope.workspace_id, run_id).await })
    }

    fn steer_for_chat<'a>(
        &'a self,
        scope: &'a BackgroundRunScope,
        run_id: &'a str,
        instruction: &'a str,
    ) -> BoxFuture<'a, Result<SubagentRunSnapshotV2, String>> {
        Box::pin(async move {
            let host = self.host()?;
            let run = host
                .lifecycle
                .get(run_id)
                .await?
                .filter(|r| r.snapshot.chat_id == scope.chat_id && r.snapshot.workspace_id == scope.workspace_id)
                .ok_or_else(|| format!("No matching subagent run `{run_id}` was found in this chat."))?;
            let req = BackgroundManagementRequest {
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
            Ok(host.coordinator.manage(&req).await?.snapshot)
        })
    }

    fn settled(&self) -> Arc<tokio::sync::Notify> {
        self.host.upgrade().map_or_else(|| Arc::new(tokio::sync::Notify::new()), |h| Arc::clone(&h.settled))
    }

    fn output_schema_for_run(&self, run_id: &str, scope: &BackgroundRunScope) -> Option<serde_json::Value> {
        self.host.upgrade()?.output_schemas.get(run_id, &scope.chat_id, &scope.workspace_id)
    }

    fn acceptance_spec_for_run(
        &self,
        run_id: &str,
        scope: &BackgroundRunScope,
    ) -> Option<(String, Option<serde_json::Value>)> {
        self.host.upgrade()?.acceptance_specs.get(run_id, &scope.chat_id, &scope.workspace_id)
    }
}

/// TS `launchResolvedTasks`' per-task preparation on the desktop: the chat's model, custom
/// agents, MCP inventory, worktree isolation and the D3 upfront grants (see
/// [`DesktopBackgroundHost::launch_resolved_tasks`]).
struct DesktopTaskLauncher {
    host: Weak<DesktopBackgroundHost>,
    scope: LaunchScope,
}

impl BackgroundTaskLauncher for DesktopTaskLauncher {
    fn launch_resolved_tasks<'a>(
        &'a self,
        request: BackgroundTaskLaunchRequest,
    ) -> BoxFuture<'a, Result<Vec<LaunchedBackgroundTask>, String>> {
        Box::pin(async move {
            let host =
                self.host.upgrade().ok_or_else(|| "The background subagent runtime is unavailable.".to_owned())?;
            host.launch_resolved_tasks(
                &self.scope,
                ResolvedTaskLaunch {
                    group_id: request.group_id,
                    request_capabilities: request.request_capabilities,
                    tasks: request.tasks,
                    identities: request.identities,
                    retry_of_run_id: request.retry_of_run_id,
                    resumed_from_run_id: request.resumed_from_run_id,
                    expected_custom_agent_digest: request.expected_custom_agent_digest,
                },
            )
            .await
        })
    }
}

impl DesktopBackgroundHost {
    fn new(runtime: &Arc<DesktopSubagentRuntime>) -> Arc<Self> {
        let weak = Arc::downgrade(runtime);
        let ids = Arc::clone(&runtime.ids);
        let store_v2 = runtime.subagent_tools.run_store_v2.clone();
        let store_is_v2 = store_v2.is_some();
        let store: Arc<dyn BackgroundSubagentStorePort> = match store_v2 {
            Some(v2) => Arc::new(RunStoreBackgroundPort(v2)),
            None => Arc::new(MemoryBackgroundSubagentStore::new()),
        };
        let launches: LaunchMap = Arc::new(Mutex::new(HashMap::new()));
        let live: LiveMap = Arc::new(Mutex::new(HashMap::new()));
        let live_for_stop = Arc::clone(&live);
        let live_for_steer = Arc::clone(&live);
        let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
            store,
            BackgroundLifecycleHooks {
                stop: Some(Arc::new(move |run_id: &str, reason: &str| {
                    stop_live_child(&live_for_stop, run_id, reason);
                    Ok(())
                })),
                steer: Some(Arc::new(move |run_id: &str, instruction: &str| {
                    let steer = live_for_steer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(run_id)
                        .and_then(|c| c.steer.clone());
                    if let Some(steer) = steer {
                        steer(instruction.to_owned());
                    }
                    Ok(())
                })),
            },
            Some(runtime.subagent_tools.clock()),
        ));
        let settled = Arc::new(tokio::sync::Notify::new());
        let notices = Arc::new(aiden_subagents::background_runtime::BackgroundSubagentNotices::new(
            Arc::clone(&lifecycle),
            Arc::new(DesktopSubagentNoticePoster { ui: runtime.ui.clone() }),
        ));
        let driver_coordinator: Arc<std::sync::OnceLock<Weak<BackgroundSubagentCoordinatorV2>>> = Arc::default();
        let driver = Arc::new(DesktopBackgroundDriver {
            runtime: weak.clone(),
            launches: Arc::clone(&launches),
            live: Arc::clone(&live),
            settled: Arc::clone(&settled),
            notices: Arc::clone(&notices),
            coordinator: Arc::clone(&driver_coordinator),
        });
        let manager_runtime = weak.clone();
        let live_authorities = Arc::new(aiden_subagent_tools::background::acceptance::BackgroundLiveAuthorities::new());
        let driver = Arc::new(aiden_subagent_tools::background::acceptance::LiveAuthorityDriver::new(
            driver,
            Arc::clone(&live_authorities),
        ));
        let worktree_driver = Arc::new(aiden_subagent_tools::background::worktree::WorktreeFinalizingDriver::new(
            driver,
            Arc::new(move || manager_runtime.upgrade().and_then(|rt| rt.subagent_tools.worktree_manager())),
        ));
        let live = Arc::clone(&live);
        // TS `backgroundSubagentMain`: `escalationRegistry: subagentEscalationRegistryMain` (a
        // parent steer answers a background helper's pending decision).
        let coordinator = Arc::new(BackgroundSubagentCoordinatorV2::with_escalation_registry(
            Arc::clone(&lifecycle),
            Arc::clone(&worktree_driver) as Arc<dyn BackgroundChildDriver>,
            runtime.escalation_registry(),
        ));
        drop(driver_coordinator.set(Arc::downgrade(&coordinator)));

        Arc::new_cyclic(|me: &Weak<DesktopBackgroundHost>| {
            let retry_resume = create_background_retry_resume_adapter(Self::retry_resume_deps(
                Arc::clone(&ids),
                weak.clone(),
                me.clone(),
                store_is_v2,
            ));
            Self {
                runtime: weak,
                live: Arc::clone(&live),
                reconciled: tokio::sync::OnceCell::new(),
                notices,
                coordinator,
                lifecycle,
                launches,
                retry_resume,
                store_is_v2,
                settled,
                output_schemas: aiden_subagents::background_runtime::BackgroundOutputSchemaMemory::new(),
                acceptance_specs: aiden_subagents::background_runtime::BackgroundAcceptanceMemory::new(),
                foreground_retry: OnceLock::new(),
                worktree_driver,
                live_authorities,
            }
        })
    }

    fn launch_fn(me: Weak<DesktopBackgroundHost>) -> BackgroundLaunchFn {
        Arc::new(move |input: BackgroundSubagentLaunchInputV2| {
            let me = me.clone();
            Box::pin(async move {
                let host = me.upgrade().ok_or_else(|| "The background subagent runtime is unavailable.".to_owned())?;
                host.launch(input).await
            })
        })
    }

    fn retry_resume_deps(
        ids: Arc<dyn IdSource>,
        runtime: Weak<DesktopSubagentRuntime>,
        me: Weak<DesktopBackgroundHost>,
        store_is_v2: bool,
    ) -> BackgroundRetryResumeDependencies {
        let rt_chat = runtime.clone();
        let rt_ws = runtime.clone();
        let rt_env = runtime.clone();
        let env_flag = move |f: fn(&HashMap<String, String>) -> bool| -> Arc<dyn Fn() -> bool + Send + Sync> {
            let rt = rt_env.clone();
            Arc::new(move || rt.upgrade().is_some_and(|r| f(r.subagent_tools.env_map())))
        };
        let rt_transcript = runtime.clone();
        let (me_schema, me_acceptance) = (me.clone(), me.clone());
        BackgroundRetryResumeDependencies {
            get_chat: Arc::new(move |chat_id: String| {
                let rt = rt_chat.clone();
                Box::pin(async move {
                    let rt = rt.upgrade()?;
                    let meta = rt.chats.get_meta(&chat_id).ok().flatten()?;
                    let permission_limit = chat_permission_limit(&rt, &chat_id, &meta);
                    Some(BackgroundRetryChatRecord {
                        permission_limit: Some(permission_limit),
                        id: chat_id,
                        workspace_id: chat_meta_str(&meta, "workspaceId"),
                        bot_id: chat_meta_str(&meta, "botId"),
                        ephemeral: meta.get("ephemeral").and_then(aiden_json::Value::as_bool).unwrap_or(false),
                        has_owner: meta.get("owner").is_some_and(|o| !matches!(o, aiden_json::Value::Null)),
                        provider_id: chat_meta_str(&meta, "providerId"),
                        model: chat_meta_str(&meta, "model"),
                        thinking_level: chat_meta_str(&meta, "thinkingLevel"),
                    })
                })
            }),
            get_workspace: Arc::new(move |workspace_id: String| {
                let rt = rt_ws.clone();
                Box::pin(async move {
                    let rt = rt.upgrade()?;
                    rt.subagent_tools
                        .resolve_workspace_record(&workspace_id, None)
                        .map(|r| live_workspace_from_record(&r))
                })
            }),
            validate_workspace: workspace_admission(&runtime),
            resolve_runtime: {
                let rt = runtime.clone();
                Arc::new(move |(provider_id, model_id, _chat_id): (String, String, String)| {
                    let rt = rt.clone();
                    Box::pin(async move { resolve_model_runtime(&rt, &provider_id, &model_id) })
                })
            },
            read_prior_transcript: Some(Arc::new(move |(chat_id, run_id): (String, String)| {
                let rt = rt_transcript.clone();
                Box::pin(async move {
                    let Some(rt) = rt.upgrade() else { return Ok(None) };
                    let saved = rt.transcripts.lock().unwrap_or_else(PoisonError::into_inner).get(&run_id).cloned();
                    // Saved transcripts are keyed by run id; a run belongs to one chat.
                    let _ = chat_id;
                    Ok(saved.map(|t| {
                        t.entries
                            .iter()
                            .filter_map(|e| match e {
                                SubagentTranscriptEntry::Task { text, .. } if !text.is_empty() => {
                                    Some(format!("Task: {text}"))
                                }
                                SubagentTranscriptEntry::Message { text, .. } if !text.is_empty() => Some(text.clone()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    }))
                })
            })),
            worktree_manager: Some(Arc::new(DesktopRunWorktreeManager { runtime: runtime.clone() })),
            launch: Self::launch_fn(me),
            file_mutator_binary: None,
            // Only its presence counts: the desktop runs helper commands in-process.
            shell_binary: Some(aiden_subagent_tools::shell::runner_io::SHELL_RUNNER_PROGRAM.into()),
            store_is_v2,
            write_enabled: Some(env_flag(aiden_subagents::feature_flag::subagent_child_write_enabled)),
            shell_enabled: Some(env_flag(aiden_subagents::feature_flag::subagent_child_shell_enabled)),
            worktree_enabled: Some(env_flag(aiden_subagents::feature_flag::subagent_worktree_enabled)),
            structured_output_enabled: env_flag(aiden_subagents::feature_flag::subagent_structured_output_enabled),
            acceptance_gates_enabled: env_flag(aiden_subagents::feature_flag::subagent_acceptance_gates_enabled),
            resolve_output_schema: Some({
                let me = me_schema;
                Arc::new(move |run_id: &str, scope: &BackgroundRunScope| {
                    me.upgrade()?.output_schemas.get(run_id, &scope.chat_id, &scope.workspace_id)
                })
            }),
            resolve_acceptance_spec: Some(Arc::new(move |run_id: &str, scope: &BackgroundRunScope| {
                let me = me_acceptance.upgrade()?;
                let (digest, spec) = me.acceptance_specs.get(run_id, &scope.chat_id, &scope.workspace_id)?;
                Some((spec, digest))
            })),
            // Each helper reads the live switch as it starts (`DesktopSubagentTools::lsp_prepass`).
            resolve_lsp_prepass_enabled: None,
            resolve_response_model_verification: Some({
                let rt = runtime.clone();
                Arc::new(move |()| {
                    let rt = rt.clone();
                    Box::pin(async move {
                        // TS `resolveLiveResponseModelVerification()`.
                        rt.upgrade().and_then(|rt| {
                            crate::subagent_model_policy::live_response_model_verification(&rt.subagent_tools, "", "")
                        })
                    })
                })
            }),
            now: {
                let rt = runtime.clone();
                Arc::new(move || rt.upgrade().map_or_else(now_ms, |r| r.subagent_tools.now_ms()))
            },
            random_uuid: Arc::new(move || ids.uuid()),
        }
    }

    /// TS runtime start: crash-left background runs become `interrupted` once, before any launch
    /// is accepted (the V2 store finishes its own startup initialization first).
    async fn ensure_reconciled(&self) {
        self.reconciled
            .get_or_init(|| async {
                // TS `reconcileStartup`: then `worktreeManager.reconcileStartup().catch(() => undefined)`.
                if let Some(manager) = self.runtime.upgrade().and_then(|r| r.subagent_tools.worktree_manager()) {
                    drop(manager.reconcile_startup().await);
                }
                for _ in 0..50 {
                    if self.coordinator.reconcile_startup().await.is_ok() {
                        // TS startup recovery: undelivered terminal runs are recorded without a
                        // wake.
                        if let Err(error) = self.notices.recover_undelivered().await {
                            eprintln!("subagents: Could not deliver a background helper completion notice: {error}");
                        }
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            })
            .await;
    }

    /// TS `backgroundSubagentMain.launch(input)`.
    pub(crate) async fn launch(&self, mut input: BackgroundSubagentLaunchInputV2) -> Result<(), String> {
        self.ensure_reconciled().await;
        let run_id = input.prepared.snapshot.run_id.clone();
        // TS `rememberOutputSchema` on every launch (a detached foreground run included), so an
        // in-process retry/resume can relaunch with the original schema; the prepared digest must
        // match it and is filled from it when absent.
        let output_schema = input.execution.request.as_ref().and_then(|request| request.output_schema.clone());
        if let Some(schema) = &output_schema {
            let digest = aiden_subagents::structured_output::subagent_output_schema_digest(schema);
            if input.prepared.output_schema_digest.as_ref().is_some_and(|prepared| *prepared != digest) {
                return Err("Prepared background subagent outputSchemaDigest does not match outputSchema.".to_owned());
            }
            input.prepared.output_schema_digest = Some(digest);
        }
        let accept = AcceptBackgroundRunInput {
            authority: input.prepared.authority.clone(),
            snapshot: input.prepared.snapshot.clone(),
            task: input.prepared.task.clone(),
            group_id: Some(input.prepared.group_id.clone()),
            resumed_from_run_id: input.prepared.resumed_from_run_id.clone(),
        };
        // TS `worktreeRunId = detachedRunner?.worktreeOwnerRunId ?? runId`.
        let worktree_owner = input.execution.has_allocated_worktree.then(|| {
            input
                .execution
                .detached_runner
                .as_ref()
                .map_or_else(|| run_id.clone(), |detached| detached.worktree_owner_run_id.clone())
        });
        // TS `prepared` digests land on the V2 manifest, so retry/resume after restart fails closed.
        let metadata = aiden_subagents::background_runtime::BackgroundManifestMetadata {
            output_schema_digest: input.prepared.output_schema_digest.clone(),
            acceptance_policy_digest: input.prepared.acceptance_policy_digest.clone(),
            custom_agent_name: input.prepared.custom_agent_name.clone(),
            custom_agent_digest: input.prepared.custom_agent_digest.clone(),
        };
        if let Some(schema) = output_schema {
            let authority = &input.prepared.authority;
            self.output_schemas.remember(&run_id, &authority.chat_id, &authority.workspace_id, schema);
        }
        // TS `rememberAcceptanceSpec` on every gated launch, a re-run included.
        if let Some(digest) = &input.prepared.acceptance_policy_digest {
            let authority = &input.prepared.authority;
            let spec = input.execution.request.as_ref().and_then(|request| request.acceptance.clone());
            let entry = (digest.clone(), spec);
            self.acceptance_specs.remember(&run_id, &authority.chat_id, &authority.workspace_id, entry);
        }
        self.launches.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.clone(), input);
        match self.worktree_driver.launch_with_manifest(&self.coordinator, accept, metadata, worktree_owner).await {
            Ok(_) => {
                if let (Some(runtime), Ok(Some(run))) = (self.runtime.upgrade(), self.lifecycle.get(&run_id).await) {
                    publish_run(&runtime, &run);
                }
                Ok(())
            }
            Err(err) => {
                self.launches.lock().unwrap_or_else(PoisonError::into_inner).remove(&run_id);
                self.output_schemas.forget(&run_id);
                self.acceptance_specs.forget(&run_id);
                Err(err)
            }
        }
    }

    /// Aborts every live background child. After a crash the next launch marks their records
    /// interrupted.
    pub(crate) fn abort_children_for_shutdown(&self) {
        let children: Vec<String> = self.live.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        for run_id in children {
            stop_live_child(&self.live, &run_id, "shutting down");
        }
    }

    /// The background coordinator (needs-attention approval wrapping in the child bridge).
    pub(crate) fn coordinator(&self) -> Arc<BackgroundSubagentCoordinatorV2> {
        Arc::clone(&self.coordinator)
    }

    /// TS runtime-core `activeAuthorities` (see `LiveAuthorityDriver`).
    pub(crate) fn live_authorities(
        &self,
    ) -> Arc<aiden_subagent_tools::background::acceptance::BackgroundLiveAuthorities> {
        Arc::clone(&self.live_authorities)
    }

    pub(crate) async fn has_run(&self, run_id: &str) -> bool {
        self.coordinator.has_run(run_id).await
    }

    /// `stopForChat(scope, runId)`: an owner Stop on a background run.
    pub(crate) async fn stop_for_chat(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Result<Option<(bool, SubagentRunSnapshotV2)>, String> {
        let scope = SubagentControlChatScope { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned() };
        let result = BackgroundControlBridge::stop_for_chat(self.coordinator.as_ref(), &scope, run_id).await?;
        if let (Some(runtime), Ok(Some(run))) = (self.runtime.upgrade(), self.lifecycle.get(run_id).await) {
            publish_run(&runtime, &run);
        }
        Ok(result)
    }

    /// TS `backgroundSubagentMain.chatDeleted(chatId)`: stops and terminalizes the chat's
    /// background runs, then tombstones and removes its retained helper worktrees.
    pub(crate) async fn chat_deleted(&self, chat_id: &str) {
        let manager = self.runtime.upgrade().and_then(|rt| rt.subagent_tools.worktree_manager());
        aiden_subagent_tools::background::worktree::background_chat_deleted(
            &self.coordinator,
            manager.as_ref(),
            chat_id,
        )
        .await;
        // TS `chatDeleted`: the chat's retained output schemas and owed notices go with it.
        self.output_schemas.forget_chat(chat_id);
        self.acceptance_specs.forget_chat(chat_id);
        self.notices.chat_deleted(chat_id).await;
    }

    /// TS `backgroundSubagentMain.workspaceRevoked(workspaceId)`: stops and ends every background run
    /// of the workspace, a queued or waiting one too, which has no child to abort.
    pub(crate) async fn workspace_revoked(&self, workspace_id: &str) -> Result<(), String> {
        self.output_schemas.forget_workspace(workspace_id);
        self.acceptance_specs.forget_workspace(workspace_id);
        self.coordinator.workspace_revoked(workspace_id).await.map(drop)
    }

    /// Stops a background run by id wherever it lives (the panel's Stop / Stop all).
    pub(crate) async fn stop_run(&self, run_id: &str) -> bool {
        let Ok(Some(run)) = self.lifecycle.get(run_id).await else { return false };
        self.stop_for_chat(&run.snapshot.chat_id, &run.snapshot.workspace_id, run_id).await.ok().flatten().is_some()
    }

    /// TS `launchBackgroundBatch` (subagent-background-bridge.ts) through the crate bridge: each
    /// task becomes a fresh, depth-1, non-delegating background run accepted by the coordinator.
    pub(super) async fn launch_background_batch(
        self: &Arc<Self>,
        hooks: &DesktopSupervisorHooks,
        request: SubagentToolRequest,
    ) -> Result<String, String> {
        let bridge = self
            .managed_bridge(hooks)
            .ok_or_else(|| "Background subagents need a workspace folder for this chat.".to_owned())?;
        bridge.launch_background_batch(request).await
    }

    /// TS `createSubagentBackgroundBridge(...)` for the chat of `hooks`, with the management half
    /// (`launchBackgroundBatch` / `manage`) wired to this host.
    fn managed_bridge(self: &Arc<Self>, hooks: &DesktopSupervisorHooks) -> Option<SubagentBackgroundBridge> {
        let scope = LaunchScope {
            runtime: Arc::clone(&hooks.runtime),
            chat_id: hooks.chat_id.clone(),
            workspace_id: hooks.workspace_id.clone(),
            workspace_root: hooks.workspace_root.clone(),
            generation_id: hooks.generation_id.clone(),
        };
        let bridge = self.detach_bridge(hooks, Arc::downgrade(self))?;
        Some(bridge.with_management(self.bridge_management(scope)))
    }

    /// The host's half of TS `SubagentBackgroundBridgeInput` that `launchBackgroundBatch` and
    /// `manage` read: this runtime, the chat's notices, the desktop task launcher, the resume seed
    /// and the rollout flags.
    fn bridge_management(self: &Arc<Self>, scope: LaunchScope) -> BackgroundBridgeManagement {
        let env = scope.runtime.subagent_tools.env_map().clone();
        let env_structured = env.clone();
        let env_acceptance = env.clone();
        let custom_agents = aiden_subagents::feature_flag::subagent_custom_agents_enabled(&env)
            && scope.runtime.subagent_tools.custom_agent_resolver().is_some();
        let transcripts = Arc::downgrade(&scope.runtime);
        BackgroundBridgeManagement {
            runtime: Arc::new(DesktopBridgeRuntime { host: Arc::downgrade(self) }),
            notices: Some(Arc::clone(&self.notices)),
            launcher: Arc::new(DesktopTaskLauncher { host: Arc::downgrade(self), scope }),
            read_prior_transcript: Some(Arc::new(move |run_id: String| {
                let transcripts = transcripts.clone();
                Box::pin(async move { read_saved_transcript(&transcripts, &run_id) })
            })),
            structured_output_enabled: Arc::new(move || {
                aiden_subagents::feature_flag::subagent_structured_output_enabled(&env_structured)
            }),
            acceptance_gates_enabled: Arc::new(move || {
                aiden_subagents::feature_flag::subagent_acceptance_gates_enabled(&env_acceptance)
            }),
            custom_agents_available: Arc::new(move || custom_agents),
        }
    }

    /// TS `launchResolvedTasks`: the one launch path for new batches and tool `retry` / `resume`.
    /// Each task gets a fresh, depth-1, non-delegating background authority narrowed to its
    /// requested capabilities, a queued snapshot (with `retryOfRunId` lineage), and is accepted
    /// by the coordinator. Returns `(runId, label, task)` per launched run.
    async fn launch_resolved_tasks(
        self: &Arc<Self>,
        hooks: &LaunchScope,
        params: ResolvedTaskLaunch,
    ) -> Result<Vec<LaunchedBackgroundTask>, String> {
        let runtime = &hooks.runtime;
        let env = runtime.subagent_tools.env_map().clone();
        if !aiden_subagents::feature_flag::subagent_background_enabled(&env) {
            return Err("Background subagents are disabled.".to_owned());
        }
        let (_, turn_provider, turn_model) = runtime.turn_context(&hooks.chat_id);
        let child_runtime = resolve_model_runtime_on(runtime, &turn_provider, &turn_model)?;
        let tool_request = SubagentToolRequest {
            context: SubagentContextModeV2::Fresh,
            fork_mode: None,
            execution: Some(SubagentExecutionModeV2::Background),
            capabilities: params.request_capabilities.clone(),
            tasks: Vec::new(),
        };
        // TS `batchConcurrentWriters`: implementers and tasks requesting write or shell.
        let batch_concurrent_writers = params
            .tasks
            .iter()
            .filter(|task| {
                let caps = aiden_subagents::contracts::effective_subagent_task_capabilities(&tool_request, task);
                task.role == aiden_subagents::wire::SubagentRole::Implementer
                    || caps.workspace_write
                    || caps.shell == Some(true)
            })
            .count();
        let worktree_manager = runtime.subagent_tools.worktree_manager();
        let mut allocated_runs: Vec<String> = Vec::new();
        let mut launched = Vec::new();
        let result = self
            .launch_resolved_tasks_inner(
                hooks,
                &params,
                &tool_request,
                &child_runtime,
                batch_concurrent_writers,
                worktree_manager.as_ref(),
                &mut allocated_runs,
                &mut launched,
            )
            .await;
        if let Err(error) = result {
            // Roll back every pre-allocated worktree that never launched.
            if let Some(manager) = worktree_manager.as_ref() {
                for run_id in &allocated_runs {
                    if !launched.iter().any(|l: &LaunchedBackgroundTask| &l.run_id == run_id) {
                        drop(manager.rollback_pre_launch(run_id).await);
                    }
                }
            }
            return Err(error);
        }
        Ok(launched)
    }

    #[allow(clippy::too_many_arguments)]
    async fn launch_resolved_tasks_inner(
        self: &Arc<Self>,
        hooks: &LaunchScope,
        params: &ResolvedTaskLaunch,
        tool_request: &SubagentToolRequest,
        child_runtime: &ResolvedSubagentModelRuntime,
        batch_concurrent_writers: usize,
        worktree_manager: Option<&aiden_subagent_tools::worktree_manager::SubagentWorktreeManager>,
        allocated_runs: &mut Vec<String>,
        launched: &mut Vec<LaunchedBackgroundTask>,
    ) -> Result<(), String> {
        let runtime = &hooks.runtime;
        let env = runtime.subagent_tools.env_map().clone();
        let tool_request = tool_request.clone();
        for (task, (run_id, child_id)) in params.tasks.iter().zip(params.identities.iter().cloned()) {
            if task.agent.is_some() {
                // TS: `!subagentCustomAgentsEnabled() || !input.resolveCustomAgent`.
                if !aiden_subagents::feature_flag::subagent_custom_agents_enabled(&env)
                    || hooks.runtime.subagent_tools.custom_agent_resolver().is_none()
                {
                    return Err("Custom subagents are unavailable for this run.".to_owned());
                }
            }
            let Some(live_ws) =
                runtime.subagent_tools.resolve_workspace_record(&hooks.workspace_id, hooks.workspace_root.as_deref())
            else {
                return Err("Background subagents need a workspace folder for this chat.".to_owned());
            };
            // TS `resolveEffectivePermission`: the lower of the workspace's and the turn's own.
            let effective_permission = lower(
                live_ws.permission,
                runtime.turn_permission(&hooks.chat_id, &hooks.generation_id, &hooks.workspace_id),
            );
            // TS resolves the custom agent once, against the live workspace folder.
            let custom = match task.agent.as_deref() {
                Some(name) => {
                    let live_root = live_ws.folder_path.as_deref().map(std::path::Path::new);
                    let resolved = super::resolve_custom_agent(&hooks.runtime, name, live_root)?;
                    aiden_subagent_tools::background::launch::check_custom_agent_rerun_digest(
                        name,
                        params.expected_custom_agent_digest.as_deref(),
                        &resolved.digest,
                    )?;
                    Some(resolved)
                }
                None => None,
            };
            // TS `applyCustomAgentNarrowing` then the normalized task: role, capabilities,
            // the definition's `maxTurns` ceiling, model / effort and the canonical agent name.
            // TS `callerOmittedCapabilities`, read before normalization fills capabilities in.
            let caller_omitted_capabilities = task.capabilities.is_none();
            let mut task = task.clone();
            let mut custom_read_ceiling: Option<Vec<String>> = None;
            let mut custom_allowed_write_tools: Option<Vec<String>> = None;
            if let Some(c) = &custom {
                let requested = aiden_subagents::contracts::effective_subagent_task_capabilities(&tool_request, &task);
                let normalized = aiden_subagent_tools::background::launch::normalize_custom_agent_background_task(
                    &task,
                    &c.definition,
                    requested,
                    turn_read_tools(runtime, &hooks.chat_id),
                )?;
                task = normalized.task;
                custom_read_ceiling = Some(normalized.read_tool_ceiling);
                custom_allowed_write_tools = normalized.allowed_write_tools;
            }
            let task = &task;
            // TS `decideSubagentWorktreeIsolation({ execution: "background", ... })` then
            // `worktreeManager.allocateForRun` for an isolated run.
            // TS `effectiveRequestedCaps`: implicit implementers degrade write / shell they cannot
            // get; an explicit request for an unavailable capability fails the launch.
            let requested = aiden_subagent_tools::background::launch::resolve_background_task_requested_capabilities(
                &aiden_subagent_tools::background::launch::BackgroundTaskCapabilityInput {
                    role: task.role,
                    requested: aiden_subagents::contracts::effective_subagent_task_capabilities(&tool_request, task),
                    caller_omitted_capabilities,
                    custom_definition: custom.as_ref().map(|c| &c.definition),
                    read_only_generation: false,
                    write_enabled: aiden_subagents::feature_flag::subagent_child_write_enabled(&env),
                    shell_enabled: aiden_subagents::feature_flag::subagent_child_shell_enabled(&env),
                    // The desktop runs child shell commands in-process (no helper binary to find).
                    shell_binary: true,
                    web_enabled: aiden_subagents::feature_flag::subagent_child_web_enabled(&env),
                    mcp_mutations_enabled: aiden_subagents::feature_flag::subagent_child_mcp_mutations_enabled(&env),
                    effective_permission,
                },
            )?;
            let folder = live_ws.folder_path.clone().map(std::path::PathBuf::from);
            let is_git_repo = match (worktree_manager, folder.as_ref()) {
                (Some(manager), Some(folder)) => manager.is_git_repository(folder).await,
                _ => false,
            };
            let isolation = aiden_subagent_tools::worktree_manager::decide_subagent_worktree_isolation(
                aiden_subagent_tools::worktree_manager::SubagentWorktreeIsolationInput {
                    execution: SubagentExecutionModeV2::Background,
                    role: task.role,
                    workspace_write: requested.workspace_write,
                    shell: requested.shell == Some(true),
                    batch_concurrent_writers,
                    requested_mode: task.worktree.map(|w| w.mode),
                    is_git_repo,
                    worktree_enabled: runtime.subagent_tools.worktree_enabled(),
                },
            )?;
            let allocated = if isolation.mode
                == aiden_subagent_tools::worktree_manager::SubagentWorktreeIsolationMode::Isolated
            {
                let (Some(manager), Some(folder)) = (worktree_manager, folder.as_ref()) else {
                    return Err("Subagent worktree management is unavailable.".to_owned());
                };
                let allocation = manager.allocate_for_run(&run_id, &hooks.chat_id, &hooks.workspace_id, folder).await?;
                allocated_runs.push(run_id.clone());
                Some(allocation)
            } else {
                None
            };
            // The isolated run's effective workspace is its worktree.
            let ws = match allocated.as_ref() {
                Some(a) => runtime
                    .subagent_tools
                    .resolve_workspace_record(&hooks.workspace_id, Some(&a.worktree_root))
                    .ok_or_else(|| "Subagent worktree is unavailable.".to_owned())?,
                None => live_ws,
            };
            // TS `launchResolvedTasks`: the exact requested set (MCP resolved against the turn's
            // inventory: read tools, plus mutating ones under the mutations rollout) granted
            // through `resolveSubagentCapabilitiesV2` under the parent ceiling, then one fresh
            // depth-1 tree root bound to the child runtime's real fingerprints.
            let mutations =
                aiden_subagents::feature_flag::subagent_child_mcp_mutations_enabled(runtime.subagent_tools.env_map());
            let available_mcp: Vec<aiden_subagents::authority_v2::SubagentMcpScopeV2> = runtime
                .subagent_mcp_inventory(&hooks.chat_id)
                .into_iter()
                .filter_map(|mut scope| {
                    scope.tools.retain(|tool| {
                        mutations || matches!(tool, aiden_subagents::authority_v2::SubagentMcpToolScopeV2::Read { .. })
                    });
                    (!scope.tools.is_empty()).then_some(scope)
                })
                .collect();
            let exact_requested = aiden_subagents::request_capabilities_v2::resolve_requested_subagent_capabilities_v2(
                &requested,
                &available_mcp,
            )?;
            let permission_str = super::workspace_permission_str(effective_permission);
            let has_root = ws.folder_path.as_deref().is_some_and(|f| !f.is_empty());
            let permits_lanes = matches!(permission_str, "ask" | "full");
            let allow_write =
                aiden_subagents::feature_flag::subagent_child_write_enabled(&env) && permits_lanes && has_root;
            let allow_shell =
                aiden_subagents::feature_flag::subagent_child_shell_enabled(&env) && permits_lanes && has_root;
            let web_enabled = aiden_subagents::feature_flag::subagent_child_web_enabled(&env);
            let parent_ceiling = aiden_subagents::authority_v2::SubagentCapabilitySetV2 {
                workspace_read: permission_str != "none" && has_root,
                workspace_write: allow_write,
                shell: allow_shell,
                web: web_enabled,
                delegation: false,
                mcp: available_mcp.clone(),
            };
            let granted = aiden_subagents::authority_v2::resolve_subagent_capabilities_v2(
                &aiden_subagents::authority_v2::ResolveSubagentCapabilitiesV2Input {
                    requested: &exact_requested,
                    root: &parent_ceiling,
                    parent: &parent_ceiling,
                    role: &parent_ceiling,
                    user_grant: &parent_ceiling,
                    rollout: aiden_subagents::authority_v2::SubagentRolloutPolicyV2 {
                        background: true,
                        fork: false,
                        workspace_write: allow_write,
                        shell: allow_shell,
                        web: web_enabled,
                        mcp: !available_mcp.is_empty(),
                        delegation: false,
                    },
                    workspace_permission: permission_str,
                    workspace_egress_approval: aiden_subagents::authority_v2::WorkspaceEgressApproval::PerCall,
                },
            )?;
            let issued_at = runtime.subagent_tools.now_ms();
            // TS `input.thinkingLevel`: the parent turn's level.
            let child_thinking = runtime
                .chats
                .get_meta(&hooks.chat_id)
                .ok()
                .flatten()
                .and_then(|meta| chat_meta_str(&meta, "thinkingLevel"))
                .filter(|level| aiden_subagents::model_selection::is_generation_thinking_level(level))
                .unwrap_or_else(|| "medium".to_owned());
            let random_uuid = || aiden_core::IdSource::uuid(&aiden_core::RandomIds);
            let mut authority = aiden_subagents::authority_v2::create_subagent_authority_v2(
                aiden_subagents::authority_v2::CreateSubagentAuthorityV2Input {
                    grant_id: aiden_subagent_tools::background::launch::allocate_safe_subagent_id(
                        "grant",
                        &random_uuid,
                    )?,
                    tree_root_id: run_id.clone(),
                    run_id: run_id.clone(),
                    parent_run_id: None,
                    depth: 1,
                    authority_revision: 1,
                    generation_id: hooks.generation_id.clone(),
                    chat_id: hooks.chat_id.clone(),
                    workspace_id: ws.id.clone(),
                    workspace_revision:
                        aiden_subagent_tools::file_mutation::workspace_write::subagent_workspace_revision_v2(&ws),
                    owner_document_id: format!("doc-{}", hooks.chat_id),
                    provider_fingerprint: child_runtime.provider_fingerprint(),
                    model_fingerprint: child_runtime.background_model_fingerprint(),
                    context_revision: create_fresh_subagent_context(&hooks.chat_id, &hooks.generation_id)?
                        .revision_hash,
                    execution: SubagentExecutionModeV2::Background,
                    context: SubagentContextModeV2::Fresh,
                    thinking_level: child_thinking.clone(),
                    capabilities: granted,
                    budgets: aiden_subagents::authority_v2::SubagentBudgetV2 {
                        max_depth: 2,
                        max_launches: aiden_subagents::contracts::MAX_SUBAGENT_LAUNCHES_PER_GENERATION as u32,
                        max_active: 4,
                        max_queued: 32,
                        max_tokens: aiden_subagents::foreground_persistence::cumulative_subagent_token_budget(
                            child_runtime.model.context_window,
                        ),
                        // TS `MAX_SUBAGENT_CHILD_TOOL_CALLS` / `MAX_SUBAGENT_CHILD_OUTPUT_CHARS`.
                        max_tool_calls: 64,
                        // TS `maxTurns: task.maxTurns ?? MAX_SUBAGENT_CHILD_TURNS`.
                        max_turns: aiden_subagent_tools::background::launch::background_authority_max_turns(task),
                        max_output_chars: 120_000,
                        max_network_operations: 16,
                        deadline_ms: DEFAULT_BACKGROUND_DEADLINE_MS,
                    },
                    expires_at: issued_at
                        + DEFAULT_BACKGROUND_DEADLINE_MS as i64
                        + aiden_subagents::escalation_v2::MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS,
                },
            )?;
            if let Some(custom) = &custom {
                custom.narrow_capabilities(&mut authority.capabilities);
            }
            // TS `prepareHybridBackgroundRunGrants`: Full pre-grants each granted lane with no
            // prompt; Ask shows one upfront card per lane (write, then shell) before the run
            // detaches; a chat-only workspace grants nothing. The background acceptance verifier
            // reuses the shell grant (`preGrantedShellRunGrant`).
            let run_grants = aiden_subagent_tools::hybrid_grants::prepare_hybrid_background_run_grants(
                aiden_subagent_tools::hybrid_grants::PrepareHybridBackgroundRunGrantsInput {
                    authority: authority.clone(),
                    effective_permission,
                    workspace: ws.clone(),
                    child_label: task.label.clone(),
                    request_approval: Some(runtime.subagent_tools.write_approval_callback(hooks.generation_id.clone())),
                    run_signal: None,
                    now: Some(runtime.subagent_tools.now_fn()),
                },
            )
            .await?;
            let approval_plan = aiden_subagent_tools::background::launch::BackgroundApprovalPlan {
                ledger: Arc::default(),
                effective_workspace: live_workspace_from_record(&ws),
                parent_permission: permission_str.to_owned(),
                workspace_root: ws.folder_path.clone().unwrap_or_default(),
                child_id: child_id.clone(),
                child_label: task.label.clone(),
                implementer_run_grant: task.role == aiden_subagents::wire::SubagentRole::Implementer,
                write_run_grant: run_grants.write_run_grant.clone(),
                shell_run_grant: run_grants.shell_run_grant.clone(),
                file_mutator_binary: None,
                shell_binary: None,
                fail_closed_approvals: false,
            };
            let grants_write = authority.capabilities.workspace_write;
            let grants_shell = authority.capabilities.shell;
            let now = runtime.subagent_tools.now_ms();
            let label = {
                let l = sanitize_subagent_snapshot_text(&task.label).trim().to_owned();
                if l.is_empty() { task.role.as_str().to_owned() } else { l }
            };
            let mut snapshot_json = json!({
                "version": 2,
                "runId": run_id,
                "groupId": params.group_id,
                "generationId": hooks.generation_id,
                "chatId": hooks.chat_id,
                "workspaceId": hooks.workspace_id,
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
                "startedAt": now,
                "updatedAt": now,
                "modelId": child_runtime.model.id,
                "providerId": child_runtime.provider.id,
                "turns": 0,
                "tools": 0,
                "tokens": 0,
                "warnings": [],
            });
            if let Some(obj) = snapshot_json.as_object_mut() {
                if let Some(retry_of) = &params.retry_of_run_id {
                    obj.insert("retryOfRunId".to_owned(), json!(retry_of));
                }
                if let Some(custom) = &custom {
                    obj.insert("agentName".to_owned(), json!(custom.name));
                }
                if let Some(a) = &allocated {
                    obj.insert("worktreeSummary".to_owned(), serde_json::to_value(&a.summary).unwrap_or_default());
                }
            }
            let snapshot = parse_subagent_run_snapshot_v2(&snapshot_json)
                .ok_or_else(|| "Could not construct a valid background subagent snapshot.".to_owned())?;
            let output_schema_digest =
                task.output_schema.as_ref().map(aiden_subagents::structured_output::subagent_output_schema_digest);
            let acceptance = task
                .acceptance
                .as_ref()
                .map(|a| aiden_subagents::acceptance::parse_subagent_acceptance_input(Some(a), None, None))
                .transpose()?
                .flatten();
            let acceptance_policy_digest = acceptance.as_ref().map(|spec| {
                aiden_subagents::acceptance::compute_subagent_acceptance_policy_digest(
                    spec.mode,
                    spec.review_required == Some(true),
                    spec.verify.as_ref(),
                )
            });
            let workspace_root = ws.folder_path.clone().unwrap_or_default();
            let thinking_level = authority.thinking_level.clone();
            self.launch(BackgroundSubagentLaunchInputV2 {
                prepared: BackgroundSubagentPreparedLaunchV2 {
                    authority,
                    snapshot,
                    task: task.task.clone(),
                    group_id: params.group_id.clone(),
                    resumed_from_run_id: params.resumed_from_run_id.clone(),
                    output_schema_digest,
                    acceptance_policy_digest,
                    worktree_owner_run_id: None,
                    custom_agent_name: custom.as_ref().map(|c| c.name.clone()),
                    custom_agent_digest: custom.as_ref().map(|c| c.digest.clone()),
                },
                execution: BackgroundSubagentExecutionV2 {
                    custom_agent: custom.as_ref().map(|c| BackgroundCustomAgent {
                        name: c.name.clone(),
                        prompt_body: c.prompt_body.clone(),
                        digest: c.digest.clone(),
                    }),
                    runtime: child_runtime.clone(),
                    thinking_level,
                    workspace_root,
                    permission: permission_str.to_owned(),
                    // TS `inheritedCeiling: narrowed.readToolCeiling` for a custom agent.
                    inherited_ceiling: custom_read_ceiling
                        .clone()
                        .unwrap_or_else(|| turn_read_tools(runtime, &hooks.chat_id)),
                    // TS `customAgentAllowedWriteTools: narrowed.allowedWriteTools`.
                    custom_agent_allowed_write_tools: custom_allowed_write_tools.clone(),
                    request: Some(task.clone()),
                    has_allocated_worktree: allocated.is_some(),
                    workspace_write_approval: grants_write.then(|| approval_plan.clone()),
                    shell_approval: grants_shell.then(|| approval_plan.clone()),
                    // The desktop runs host verify commands in-process: always ready.
                    acceptance_host_shell: Some(approval_plan),
                    ..BackgroundSubagentExecutionV2::default()
                },
            })
            .await?;
            launched.push(LaunchedBackgroundTask {
                run_id,
                label,
                role: task.role,
                snapshot: None,
                worktree_summary: allocated.as_ref().map(|a| a.summary.clone()),
                warning: isolation.warning.clone(),
            });
        }
        Ok(())
    }

    fn detach_bridge(
        &self,
        hooks: &DesktopSupervisorHooks,
        me: Weak<DesktopBackgroundHost>,
    ) -> Option<SubagentBackgroundBridge> {
        self.detach_bridge_for(
            &hooks.runtime,
            &hooks.chat_id,
            &hooks.workspace_id,
            hooks.workspace_root.as_deref(),
            &hooks.generation_id,
            me,
        )
    }

    /// TS `createSubagentBackgroundBridge(...)` for one chat (tool `detach` and the panel's
    /// Detach to background).
    fn detach_bridge_for(
        &self,
        runtime: &Arc<DesktopSubagentRuntime>,
        chat_id: &str,
        workspace_id: &str,
        workspace_root: Option<&std::path::Path>,
        generation_id: &str,
        me: Weak<DesktopBackgroundHost>,
    ) -> Option<SubagentBackgroundBridge> {
        struct DetachScope<'a> {
            runtime: &'a Arc<DesktopSubagentRuntime>,
            chat_id: String,
            generation_id: String,
        }
        let hooks = DetachScope { runtime, chat_id: chat_id.to_owned(), generation_id: generation_id.to_owned() };
        let ws = runtime.subagent_tools.resolve_workspace_record(workspace_id, workspace_root)?;
        let env = hooks.runtime.subagent_tools.env_map().clone();
        let env_bg = env.clone();
        Some(SubagentBackgroundBridge::new(SubagentBackgroundDetachInput {
            generation_id: hooks.generation_id.clone(),
            chat_id: hooks.chat_id.clone(),
            workspace: live_workspace_from_record(&ws),
            owner_document_id: format!("chat-{}", hooks.chat_id),
            get_owner_document_id: None,
            generation_permission: Some(
                super::workspace_permission_str(runtime.turn_permission(chat_id, generation_id, workspace_id))
                    .to_owned(),
            ),
            inherited_ceiling: turn_read_tools(runtime, chat_id),
            lsp_prepass_enabled: None,
            create_watchdog_controller: None,
            // TS `detachForegroundRun: (runId) => subagentSupervisor?.getDetachableForegroundRun(runId)`.
            detach_foreground_run: {
                let runtime = Arc::downgrade(hooks.runtime);
                let chat_id = hooks.chat_id.clone();
                Arc::new(move |run_id: &str| {
                    let runtime = runtime.upgrade()?;
                    super::detachable_foreground_run(&runtime, &chat_id, run_id)
                        .map(|run| detachable_from_supervisor(&runtime, run))
                })
            },
            // TS `hasPendingEscalation: subagentEscalationsEligible ? (scope, runId) =>
            // subagentEscalationRegistryMain.getPendingForRun(...) !== undefined : undefined`.
            has_pending_escalation: hooks.runtime.escalations_eligible(&hooks.chat_id).then(|| {
                let registry = hooks.runtime.escalation_registry();
                Arc::new(move |scope: &BackgroundRunScope, run_id: &str| {
                    registry.get_pending_for_run(&scope.chat_id, &scope.workspace_id, run_id).is_some()
                }) as Arc<dyn Fn(&BackgroundRunScope, &str) -> bool + Send + Sync>
            }),
            current_workspace: Some({
                let (runtime, root) = (Arc::downgrade(hooks.runtime), workspace_root.map(std::path::Path::to_path_buf));
                Arc::new(move |workspace_id: String| {
                    let found = runtime.upgrade().and_then(|rt| {
                        rt.subagent_tools.workspace_object(&workspace_id)?;
                        rt.subagent_tools.resolve_workspace_record(&workspace_id, root.as_deref())
                    });
                    Box::pin(async move { found.as_ref().map(live_workspace_from_record) })
                })
            }),
            validate_workspace: Some(workspace_admission(&Arc::downgrade(hooks.runtime))),
            chat_exists: None,
            worktree_manager: Some(Arc::new(DesktopRunWorktreeManager { runtime: Arc::downgrade(hooks.runtime) })),
            worktree_record: Some({
                let manager = hooks.runtime.subagent_tools.worktree_manager();
                Arc::new(move |run_id: String| {
                    let manager = manager.clone();
                    Box::pin(async move {
                        let record = manager?.get_record(&run_id).await.ok().flatten()?;
                        Some(record.managed_worktree.info())
                    })
                })
            }),
            // TS `detachRuntimeChild: (scope, runId) => subagentRuntimeRegistry.detachToBackground(scope, runId)`:
            // the live child leaves the parent run's lane, so the parent's end no longer aborts it.
            detach_runtime_child: {
                let registry = hooks.runtime.runtime_registry();
                Some(Arc::new(move |scope: &BackgroundRunScope, run_id: &str| {
                    registry.detach_run_to_background(&scope.chat_id, &scope.workspace_id, run_id)
                }))
            },
            reattach_runtime_child: {
                let registry = hooks.runtime.runtime_registry();
                Some(Arc::new(move |scope: &BackgroundRunScope, run_id: &str| {
                    registry.reattach_run_to_foreground(&scope.chat_id, &scope.workspace_id, run_id);
                }))
            },
            launch: Self::launch_fn(me),
            is_background_enabled: Arc::new(move || {
                aiden_subagents::feature_flag::subagent_background_enabled(&env_bg)
            }),
            is_worktree_enabled: {
                let env_wt = hooks.runtime.subagent_tools.env_map().clone();
                Arc::new(move || aiden_subagents::feature_flag::subagent_worktree_enabled(&env_wt))
            },
            shell_binary: Some(aiden_subagent_tools::shell::runner_io::SHELL_RUNNER_PROGRAM.into()),
            store_is_v2: self.store_is_v2,
            now: hooks.runtime.subagent_tools.now_fn(),
            random_uuid: {
                let ids = Arc::clone(&hooks.runtime.ids);
                Arc::new(move || ids.uuid())
            },
        }))
    }

    /// TS bridge `manage(action)` through the crate bridge: the `subagent` tool's management
    /// actions in one chat.
    pub(super) async fn manage(
        self: &Arc<Self>,
        hooks: &DesktopSupervisorHooks,
        action: SubagentManagementToolAction,
    ) -> Result<String, String> {
        let bridge = self
            .managed_bridge(hooks)
            .ok_or_else(|| "The workspace for this chat is no longer available.".to_owned())?;
        bridge.manage(action).await
    }

    async fn scoped_prior(&self, scope: &BackgroundRunScope, run_id: &str) -> Result<BackgroundSubagentRunV2, String> {
        self.lifecycle
            .get(run_id)
            .await?
            .filter(|r| r.snapshot.chat_id == scope.chat_id && r.snapshot.workspace_id == scope.workspace_id)
            .ok_or_else(|| format!("No matching background subagent run `{run_id}` was found in this chat."))
    }

    /// TS `installBackgroundSubagentMainControls`: the coordinator becomes the control plane's
    /// background delegate and the foreground retry preparation adapter is installed once.
    pub(crate) async fn install_controls(self: &Arc<Self>, control: &Arc<SubagentControlMainV2>) {
        self.ensure_reconciled().await;
        control
            .install_background_control(Arc::new(DesktopBackgroundControl {
                host: Arc::downgrade(self),
                coordinator: Arc::clone(&self.coordinator),
            }) as Arc<dyn BackgroundControlBridge>)
            .await;
        let Some(runtime) = self.runtime.upgrade() else { return };
        let source_store = runtime.subagent_tools.run_store_v2.clone();
        let deps = foreground_retry_deps(&runtime, control);
        // TS `forkOverflowProfileRoot: app.getPath("userData")`: a pruned fork retry persists its
        // overflow sidecar under the retried run id.
        let fork_mode_v2 =
            aiden_subagents::feature_flag::subagent_fork_mode_v2_enabled(runtime.subagent_tools.env_map());
        let adapter = Arc::new(
            create_subagent_retry_preparation_adapter_v2(deps)
                .with_pruned_fork_retry(runtime.subagent_tools.user_data_dir().to_path_buf(), fork_mode_v2),
        );
        let handler: aiden_subagents::control_v2::RetryPreparationHandler =
            Arc::new(move |req: RetryPreparationRequest| {
                let adapter = Arc::clone(&adapter);
                let source_store = source_store.clone();
                Box::pin(async move {
                    let source = match source_store {
                        Some(store) => store.get(&req.retry_of_run_id).await.map_err(|e| e.to_string())?,
                        None => None,
                    }
                    .filter(|s| s.chat_id == req.scope.chat_id && s.workspace_id == req.scope.workspace_id)
                    .ok_or_else(|| "Only terminal foreground subagent runs can be retried.".to_owned())?;
                    let prepared = adapter
                        .prepare(SubagentRetryPreparationRequestV2 {
                            source,
                            retry_of_run_id: req.retry_of_run_id.clone(),
                            owner_document_id: req.scope.owner_document_id.clone(),
                            run_id: req.run_id.clone(),
                            child_id: req.child_id.clone(),
                            group_id: req.group_id.clone(),
                        })
                        .await?;
                    let start = prepared.start;
                    Ok(PreparedRetryRun {
                        registration: prepared.registration,
                        start: Box::new(move || start(CancellationToken::new())),
                    })
                })
            });
        drop(self.foreground_retry.set((Arc::clone(&handler), Arc::clone(control))));
        drop(control.install_retry_preparation(handler).await);
    }

    /// `subagents:manage` `{ action: "retry" }` from the panel or helper chat (React
    /// `subagentsApi.retry(chatId, runId)`): a terminal background run re-runs through
    /// `backgroundRetryResumeMain`, a terminal foreground run through the installed
    /// `createSubagentRetryPreparationAdapterV2`. Returns `(sourceSnapshot, snapshot)`.
    pub(crate) async fn control_retry(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Result<(SubagentRunSnapshotV2, SubagentRunSnapshotV2), String> {
        let scope = BackgroundRunScope { chat_id: chat_id.to_owned(), workspace_id: workspace_id.to_owned() };
        if self.has_run(run_id).await {
            let prior = self.scoped_prior(&scope, run_id).await?;
            if !prior.snapshot.state.is_terminal() {
                return Err("Only terminal background subagent runs can be retried.".to_owned());
            }
            let outcome = self.retry_resume.retry(&scope, &prior).await?;
            return Ok((prior.snapshot, outcome.snapshot));
        }
        let (handler, control) = self
            .foreground_retry
            .get()
            .cloned()
            .ok_or_else(|| "Subagent retry preparation is unavailable.".to_owned())?;
        let runtime =
            self.runtime.upgrade().ok_or_else(|| "The desktop subagent runtime is unavailable.".to_owned())?;
        let source = match runtime.subagent_tools.run_store_v2.clone() {
            Some(store) => store.get(run_id).await.map_err(|e| e.to_string())?,
            None => None,
        }
        .filter(|s| s.chat_id == chat_id && s.workspace_id == workspace_id)
        .ok_or_else(|| "Only a terminal subagent run can be retried.".to_owned())?;
        if !source.state.is_terminal() {
            return Err("Only a terminal subagent run can be retried.".to_owned());
        }
        let id = runtime.ids.uuid();
        let prepared = handler(RetryPreparationRequest {
            run_id: format!("run-{id}"),
            child_id: format!("child-{id}"),
            group_id: format!("group-{id}"),
            retry_of_run_id: run_id.to_owned(),
            scope: aiden_subagents::control_v2::SubagentControlDocumentScope {
                chat_id: chat_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                owner_document_id: format!("chat-{chat_id}"),
            },
        })
        .await?;
        let snapshot = prepared.registration.snapshot.clone();
        control.register(prepared.registration).await?;
        (prepared.start)();
        Ok((source, snapshot))
    }

    /// `subagents:manage` `{ action: "detach" }` (React `subagentsApi.detach(chatId, runId)`):
    /// the live foreground helper moves into the background runtime without restarting.
    /// Returns `(sourceSnapshot, snapshot)`.
    pub(crate) async fn control_detach(
        self: &Arc<Self>,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Result<(SubagentRunSnapshotV2, SubagentRunSnapshotV2), String> {
        let runtime =
            self.runtime.upgrade().ok_or_else(|| "The desktop subagent runtime is unavailable.".to_owned())?;
        let (generation_id, _, _) = runtime.turn_context(chat_id);
        let bridge = self
            .detach_bridge_for(&runtime, chat_id, workspace_id, None, &generation_id, Arc::downgrade(self))
            .ok_or_else(|| "No active foreground detach bridge is available for this chat.".to_owned())?;
        let detached = bridge.detach_run(run_id).await?;
        Ok((detached.source_snapshot, detached.snapshot))
    }

    /// TS `backgroundSubagentMain.manageForChat({ action: "discard_worktree" })` for a run this
    /// host owns: only the run's own worktree, or an explicit detach owner's (`worktreeOwnerRunId`)
    /// on the same branch; the discarded summary lands on the run and reaches the chat. `None`
    /// when the run is not a background run.
    pub(crate) async fn discard_worktree(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Option<Result<(), String>> {
        if !self.has_run(run_id).await {
            return None;
        }
        let runtime = self.runtime.upgrade()?;
        let Some(manager) = runtime.subagent_tools.worktree_manager() else {
            return Some(Err("Subagent worktree management is unavailable.".to_owned()));
        };
        let scope = aiden_subagent_tools::background::worktree_control::BackgroundWorktreeScope {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
        };
        let discarded = aiden_subagent_tools::background::worktree_control::discard_background_worktree(
            &self.lifecycle,
            &manager,
            &scope,
            run_id,
            true,
        )
        .await;
        Some(discarded.map(|(snapshot, _)| {
            runtime.emit_snapshot(chat_id, SubagentRunSnapshot::V2(Box::new(snapshot)));
        }))
    }

    /// TS `backgroundSubagentMain.readWorktreeDiff(scope, runId)` for a run this host owns.
    pub(crate) async fn read_worktree_diff(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
    ) -> Option<Result<aiden_subagent_tools::worktree_manager::SubagentWorktreeDiff, String>> {
        if !self.has_run(run_id).await {
            return None;
        }
        let runtime = self.runtime.upgrade()?;
        let Some(manager) = runtime.subagent_tools.worktree_manager() else {
            return Some(Err("Subagent worktree management is unavailable.".to_owned()));
        };
        let scope = aiden_subagent_tools::background::worktree_control::BackgroundWorktreeScope {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
        };
        Some(
            aiden_subagent_tools::background::worktree_control::read_background_worktree_diff(
                &self.lifecycle,
                &manager,
                &scope,
                run_id,
            )
            .await,
        )
    }

    /// `subagents:manage` `{ action: "steer" }` for a background run (React
    /// `subagentsApi.steer(chatId, runId, instruction)` from the helper chat's Steer bar).
    pub(crate) async fn control_steer(
        &self,
        chat_id: &str,
        workspace_id: &str,
        run_id: &str,
        instruction: &str,
    ) -> Result<SubagentRunSnapshotV2, String> {
        let run = self
            .lifecycle
            .get(run_id)
            .await?
            .filter(|r| r.snapshot.chat_id == chat_id && r.snapshot.workspace_id == workspace_id)
            .ok_or_else(|| "This subagent can't take guidance right now.".to_owned())?;
        let req = BackgroundManagementRequest {
            action: BackgroundManagementAction::Steer,
            run_id: run_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            owner_document_id: None,
            authority_revision: run.snapshot.authority_revision,
            expected_revision: run.snapshot.revision,
            timeout_ms: None,
            instruction: Some(instruction.to_owned()),
        };
        Ok(self.coordinator.manage(&req).await?.snapshot)
    }
}

/// TS `backgroundSubagentMain` as `subagentControlMainV2`'s background delegate: Stop, Steer,
/// Wait and Status go to the coordinator; Retry of a terminal background run re-runs through
/// `backgroundRetryResumeMain` (the coordinator alone refuses it).
struct DesktopBackgroundControl {
    host: Weak<DesktopBackgroundHost>,
    coordinator: Arc<BackgroundSubagentCoordinatorV2>,
}

impl BackgroundControlBridge for DesktopBackgroundControl {
    fn has_run<'a>(&'a self, run_id: &'a str) -> aiden_subagents::control_v2::BoxFuture<'a, bool> {
        BackgroundControlBridge::has_run(self.coordinator.as_ref(), run_id)
    }

    fn tracked_run<'a>(
        &'a self,
        run_id: &'a str,
    ) -> aiden_subagents::control_v2::BoxFuture<'a, Option<aiden_subagents::control_v2::TrackedSubagentRunInfo>> {
        BackgroundControlBridge::tracked_run(self.coordinator.as_ref(), run_id)
    }

    fn execute_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        request: &'a aiden_subagents::management_v2::SubagentManagementRequestV2,
    ) -> aiden_subagents::control_v2::BoxFuture<'a, Result<aiden_subagents::control_v2::SubagentControlResultV2, String>>
    {
        Box::pin(async move {
            if let aiden_subagents::management_v2::SubagentManagementRequestV2::Retry { run_id, .. } = request {
                let host =
                    self.host.upgrade().ok_or_else(|| "The background subagent runtime is unavailable.".to_owned())?;
                let (_, snapshot) = host.control_retry(&scope.chat_id, &scope.workspace_id, run_id).await?;
                return Ok(aiden_subagents::control_v2::SubagentControlResultV2::Retry {
                    snapshot: Box::new(snapshot),
                });
            }
            BackgroundControlBridge::execute_for_chat(self.coordinator.as_ref(), scope, request).await
        })
    }

    fn stop_for_chat<'a>(
        &'a self,
        scope: &'a SubagentControlChatScope,
        run_id: &'a str,
    ) -> aiden_subagents::control_v2::BoxFuture<'a, Result<Option<(bool, SubagentRunSnapshotV2)>, String>> {
        BackgroundControlBridge::stop_for_chat(self.coordinator.as_ref(), scope, run_id)
    }
}

/// TS `createSubagentRetryPreparationAdapterV2({...})` dependencies on desktop.
fn foreground_retry_deps(
    runtime: &Arc<DesktopSubagentRuntime>,
    control: &Arc<SubagentControlMainV2>,
) -> SubagentRetryPreparationDependenciesV2 {
    let store_v2 = runtime.subagent_tools.run_store_v2.clone();
    let reserve_store = store_v2.clone();
    let release_store = store_v2.clone();
    let upsert_store = store_v2.clone();
    let accept_store = store_v2.clone();
    let control_for_update = Arc::clone(control);
    let weak = Arc::downgrade(runtime);
    let rt_chat = weak.clone();
    let rt_ws = weak.clone();
    let rt_child = weak.clone();
    let rt_snap = weak.clone();
    let write_env = runtime.subagent_tools.env_map().clone();
    SubagentRetryPreparationDependenciesV2 {
        store: SubagentRetryStoreV2 {
            selection_v2: store_v2.is_some(),
            reserve_run: Arc::new(move |run_id: String| {
                let s = reserve_store.clone();
                Box::pin(async move {
                    match s {
                        Some(s) => s.reserve_run(&run_id).await.map_err(|e| e.to_string()),
                        None => Err("Subagent retry requires the V2 run store.".to_owned()),
                    }
                })
            }),
            release_run_reservation: Arc::new(move |run_id: &str| {
                if let (Some(s), Ok(handle)) = (release_store.clone(), tokio::runtime::Handle::try_current()) {
                    let run_id = run_id.to_owned();
                    handle.spawn(async move { s.release_run_reservation(&run_id).await });
                }
            }),
            upsert: Arc::new(move |(snapshot, manifest)| {
                let s = upsert_store.clone();
                Box::pin(async move {
                    match s {
                        Some(s) => s.upsert(snapshot, manifest).await.map(|_| ()).map_err(|e| e.to_string()),
                        None => Err("Subagent retry requires the V2 run store.".to_owned()),
                    }
                })
            }),
            has_acceptance_record: Some(Arc::new(move |run_id: String| {
                let s = accept_store.clone();
                Box::pin(async move {
                    match s {
                        Some(s) => s.get_acceptance_record(&run_id).await.ok().flatten().is_some(),
                        None => false,
                    }
                })
            })),
        },
        control_update: Arc::new(move |(run_id, snapshot): (String, SubagentRunSnapshotV2)| {
            let control = Arc::clone(&control_for_update);
            Box::pin(async move { control.update(&run_id, snapshot).await })
        }),
        get_chat: Arc::new(move |chat_id: String| {
            let rt = rt_chat.clone();
            Box::pin(async move {
                let rt = rt.upgrade()?;
                let meta = rt.chats.get_meta(&chat_id).ok().flatten()?;
                Some(SubagentRetryChatRecord {
                    permission_limit: Some(chat_permission_limit(&rt, &chat_id, &meta)),
                    id: chat_id.clone(),
                    workspace_id: chat_meta_str(&meta, "workspaceId"),
                    bot_id: chat_meta_str(&meta, "botId"),
                    provider_id: chat_meta_str(&meta, "providerId"),
                    model: chat_meta_str(&meta, "model"),
                    thinking_level: chat_meta_str(&meta, "thinkingLevel"),
                    updated_at: meta.get("updatedAt").and_then(aiden_json::Value::as_f64).map_or(0, |v| v as i64),
                    // Persisted messages feed a fork retry's fresh bounded capture.
                    messages: rt
                        .chats
                        .get(&chat_id)
                        .ok()
                        .flatten()
                        .and_then(|c| c.get("messages").cloned())
                        .map(|m| super::to_sj(&m))
                        .and_then(|m| m.as_array().cloned())
                        .unwrap_or_default(),
                })
            })
        }),
        get_workspace: Arc::new(move |workspace_id: String| {
            let rt = rt_ws.clone();
            Box::pin(async move {
                let rt = rt.upgrade()?;
                rt.subagent_tools.resolve_workspace_record(&workspace_id, None).map(|r| live_workspace_from_record(&r))
            })
        }),
        validate_workspace: workspace_admission(&weak),
        resolve_runtime: {
            let rt = weak.clone();
            Arc::new(move |(provider_id, model_id, _chat_id): (String, String, String)| {
                let rt = rt.clone();
                Box::pin(async move { resolve_model_runtime(&rt, &provider_id, &model_id) })
            })
        },
        run_child: Arc::new(move |input| {
            let rt = rt_child.clone();
            Box::pin(async move {
                let runtime = rt.upgrade().ok_or_else(|| "The desktop subagent runtime is unavailable.".to_owned())?;
                run_retry_child(runtime, input).await
            })
        }),
        // Read live as the helper starts, like every other helper's.
        resolve_lsp_prepass_enabled: None,
        resolve_response_model_verification: Some({
            let rt = weak.clone();
            Arc::new(move |()| {
                let rt = rt.clone();
                Box::pin(async move {
                    // TS `resolveLiveResponseModelVerification()`.
                    rt.upgrade().and_then(|rt| {
                        crate::subagent_model_policy::live_response_model_verification(&rt.subagent_tools, "", "")
                    })
                })
            })
        }),
        write_enabled: Some(Arc::new(move || aiden_subagents::feature_flag::subagent_child_write_enabled(&write_env))),
        file_mutator_binary: None,
        has_request_approval: false,
        // TS `capturePersistedSubagentContext`: a fork retry re-reads the chat's persisted
        // messages (bounded) into a fresh capture.
        capture_fork_context: Some(Arc::new(move |chat: &SubagentRetryChatRecord| {
            aiden_subagents::forked_context::capture_persisted_subagent_context(
                &chat.id,
                chat.updated_at,
                &chat.messages,
                None,
            )
        })),
        on_snapshot: Some(Arc::new(move |snapshot: SubagentRunSnapshotV2| {
            if let Some(rt) = rt_snap.upgrade() {
                rt.notifications.notify(&snapshot);
                rt.emit_snapshot(&snapshot.chat_id.clone(), SubagentRunSnapshot::V2(Box::new(snapshot)));
            }
        })),
        now: runtime.subagent_tools.now_fn(),
        random_uuid: {
            let ids = Arc::clone(&runtime.ids);
            Arc::new(move || ids.uuid())
        },
    }
}

/// The retry adapter's `runChild`: the retried foreground run's child through the desktop
/// child session, with its fresh authority.
async fn run_retry_child(
    runtime: Arc<DesktopSubagentRuntime>,
    input: aiden_subagent_tools::background::foreground_retry::SubagentRetryChildInput,
) -> Result<SubagentTaskResult, String> {
    let authorities: RunAuthorities = Arc::new(Mutex::new(HashMap::new()));
    authorities.lock().unwrap_or_else(PoisonError::into_inner).insert(input.run_id.clone(), input.v2_authority.clone());
    let projector = Arc::new(tokio::sync::Mutex::new(SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: input.generation_id.clone(),
        chat_id: input.chat_id.clone(),
        workspace_id: input.workspace_id.clone(),
        persist: None,
        publish: None,
        publish_context_usage: Some(runtime.context_usage_publisher(&input.chat_id)),
        now: None,
    })));
    let workspace_root = Some(input.workspace_root.clone()).filter(|r| !r.is_empty()).map(std::path::PathBuf::from);
    let hooks = DesktopSupervisorHooks {
        runtime: Arc::clone(&runtime),
        chat_id: input.chat_id.clone(),
        workspace_id: input.workspace_id.clone(),
        workspace_root,
        generation_id: input.generation_id.clone(),
        execution: SubagentExecutionModeV2::Foreground,
        projector,
        authorities,
        worktrees: Arc::default(),
        agent_names: Arc::default(),
        shell_grants: Arc::default(),
        write_grants: Arc::default(),
        pinned_response_model_verification: input.response_model_verification.clone(),
        foreground: None,
        parent_permission: saved_permission(&input.permission),
        compaction: crate::turns::context_lifecycle::turn_compaction_preferences(
            runtime.subagent_tools.config_stores(),
        ),
    };
    let signal = input.signal.clone();
    let cancel_signal = signal.clone();
    let steer_slot = ChildSteerSlot::default();
    let steer_for_control = steer_slot.clone();
    (input.on_child_created)(aiden_subagent_tools::background::foreground_retry::SubagentRetryLiveChild {
        steer: Some(Arc::new(move |instruction: String| {
            steer_for_control.steer(&instruction);
        })),
        cancel: Arc::new(move |reason: String| cancel_signal.cancel_with_reason(reason)),
    });
    (input.on_starting)();
    (input.on_running)();
    let child = SupervisorChildInput {
        identity: SubagentRunIdentity {
            run_id: input.run_id.clone(),
            group_id: input.group_id.clone(),
            child_id: input.child_id.clone(),
        },
        request: input.request.clone(),
        context: input.context.clone(),
        max_turns: input.v2_authority.budgets.max_turns,
        deadline_ms: input.v2_authority.budgets.deadline_ms,
        provider_id: input.runtime.provider.id.clone(),
        model_id: input.runtime.model.id.clone(),
        thinking_level: input.thinking_level.clone(),
        authority: Some(input.v2_authority.clone()),
        stop_flag: Arc::new(AtomicBool::new(false)),
        signal: signal.clone(),
        cancel_reason: Arc::new(Mutex::new(None)),
        compaction_engine: None,
        workspace_root: input.workspace_root.clone(),
        permission: input.permission.clone(),
        telemetry: Arc::new(SupervisorChildTelemetry::standalone(&input.run_id, signal)),
        consume_network_operation: None,
        execute_nested: None,
        transcript: None,
        on_cleanup_failure: Arc::new(|| {}),
        model_selection: None,
        steer_slot,
        custom_agent: None,
        watchdog: None,
        read_tool_ceiling: None,
        allowed_write_tools: None,
        agent_profile: None,
        // TS foreground retry: the retried child carries no attestation requirement.
        acceptance_attestation_required: false,
        contact_supervisor: None,
        cached_fork: None,
    };
    aiden_subagents::supervisor::SupervisorHooks::run_child(&hooks, child).await
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{EnvSnapshot, RandomIds, SystemClock};
    use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
    use aiden_subagents::contracts::SubagentTaskRequest;
    use aiden_subagents::foreground_persistence::cumulative_subagent_token_budget;
    use aiden_subagents::wire::{SubagentRole, SubagentRunStateV2};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::{LaunchScope, ResolvedTaskLaunch, host_for};
    use crate::app::{UiSender, WakeSlot};
    use crate::generation::ProviderBook;
    use crate::subagent_tools::DesktopSubagentTools;
    use crate::subagents_core::DesktopSubagentCore;
    use crate::subagents_ui::DesktopSubagentRuntime;
    use crate::turns::acp::DesktopAcpApprovals;
    use crate::turns::generation::PiRuntime;

    async fn spawn_token_exhaustion_server() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_bg = Arc::clone(&calls);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break };
                let n = calls_bg.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    drop(stream.read(&mut buf).await);
                    let body = if n == 1 {
                        concat!(
                            "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"small-ctx\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"list_dir\",\"arguments\":\"{\\\"path\\\":\\\".\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"small-ctx\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":300,\"completion_tokens\":150,\"total_tokens\":450}}\n\n",
                            "data: [DONE]\n\n"
                        )
                    } else {
                        concat!(
                            "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":2,\"model\":\"small-ctx\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Listed the workspace.\"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":2,\"model\":\"small-ctx\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
                            "data: [DONE]\n\n"
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    drop(stream.write_all(resp.as_bytes()).await);
                    drop(stream.shutdown().await);
                });
            }
        });
        (format!("http://{addr}/v1"), calls)
    }

    #[tokio::test]
    /// TS `subagent-background-bridge.ts`: a background launch's authority carries
    /// `cumulativeTokenBudget(childRuntime.model.contextWindow)`; `background-subagent-runtime-core.ts`
    /// gives the child loop no token allowance of its own (`policy: { deadlineMs, maxTurns,
    /// maxToolCalls, maxOutputChars }`), so a first turn past the budget does not stop it.
    async fn background_helper_authority_carries_cumulative_token_budget_without_a_child_token_allowance() {
        let (base_url, provider_calls) = spawn_token_exhaustion_server().await;
        let dir = tempfile::tempdir().unwrap();
        let user_data = dir.path().join("userData");
        let config_dir = dir.path().join("config");
        let ws_dir = dir.path().join("workspace");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();
        std::fs::write(ws_dir.join("note.txt"), "hello").unwrap();

        let (ui, _ui_rx) = UiSender::channel(WakeSlot::default());
        let roots =
            ConfigRoots { portable: config_dir.clone(), user_data: user_data.clone(), home: dir.path().to_path_buf() };
        let stores = Arc::new(PortableConfigStores::new(roots, StoreHooks::default()));
        let chats = Arc::new(ChatStore::new(&user_data, ChatStoreOptions::default()));
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn aiden_core::IdSource> = Arc::new(RandomIds);
        let env = EnvSnapshot::empty();

        let core = DesktopSubagentCore::open(&user_data, &env, Arc::clone(&clock));
        let dispatcher = core.run_store.as_ref().expect("v2 dispatcher");
        dispatcher.initialize().await.unwrap();
        let v2_store = dispatcher.v2_store().expect("v2 store").clone();

        let subagent_tools = Arc::new(DesktopSubagentTools::open(
            &user_data,
            &env,
            Arc::clone(&stores),
            Arc::clone(&clock),
            ui.clone(),
            Arc::clone(&ids),
            Arc::new(DesktopAcpApprovals::default()),
            Some(Arc::clone(&v2_store)),
        ));
        let runtime = Arc::new(DesktopSubagentRuntime::new(ui, Arc::clone(&chats), ids, subagent_tools));

        // Context window 100 -> cumulativeTokenBudget = 400 tokens.
        assert_eq!(cumulative_subagent_token_budget(Some(100)), 400);
        let provider = Provider {
            id: "custom:small".to_owned(),
            kind: "openai".to_owned(),
            label: "Small Context Box".to_owned(),
            base_url,
            models: vec!["small-ctx".to_owned()],
            model_metadata: Some(BTreeMap::from([(
                "small-ctx".to_owned(),
                ProviderModelMetadata {
                    overrides: Some(aiden_json::json!({ "contextLength": 100 })),
                    ..ProviderModelMetadata::new("provider")
                },
            )])),
            needs_key: false,
            ..Provider::default()
        };
        let book = ProviderBook::default();
        book.set(vec![provider]);
        let pi_runtime = PiRuntime::new(Arc::clone(&clock), book, Arc::new(|_| None), None);
        runtime.set_pi_runtime(pi_runtime);

        chats
            .create(NewChat {
                id: Some("chat-bg-budget".to_owned()),
                workspace_id: Some("ws-bg".to_owned()),
                provider_id: Some("custom:small".to_owned()),
                model: Some("small-ctx".to_owned()),
                ..NewChat::default()
            })
            .unwrap();

        let host = host_for(&runtime);
        let scope = LaunchScope {
            runtime: Arc::clone(&runtime),
            chat_id: "chat-bg-budget".to_owned(),
            workspace_id: "ws-bg".to_owned(),
            workspace_root: Some(ws_dir),
            generation_id: "gen-bg-1".to_owned(),
        };
        let launched = host
            .launch_resolved_tasks(
                &scope,
                ResolvedTaskLaunch {
                    group_id: "grp-bg-1".to_owned(),
                    request_capabilities: None,
                    tasks: vec![SubagentTaskRequest {
                        previous_run_id: None,
                        role: SubagentRole::Scout,
                        label: "Inspect workspace".to_owned(),
                        task: "List files in the workspace.".to_owned(),
                        max_turns: Some(4),
                        capabilities: None,
                        model: None,
                        effort: None,
                        worktree: None,
                        output_schema: None,
                        acceptance: None,
                        agent: None,
                    }],
                    identities: vec![("run-bg-budget-1".to_owned(), "child-bg-budget-1".to_owned())],
                    retry_of_run_id: None,
                    resumed_from_run_id: None,
                    expected_custom_agent_digest: None,
                },
            )
            .await
            .expect("background launch succeeds");
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].run_id, "run-bg-budget-1");

        // Wait for the background run to reach a terminal state.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        let terminal = loop {
            if let Some(run) = host.lifecycle.get("run-bg-budget-1").await.expect("lifecycle get")
                && matches!(
                    run.snapshot.state,
                    SubagentRunStateV2::Completed
                        | SubagentRunStateV2::Failed
                        | SubagentRunStateV2::TimedOut
                        | SubagentRunStateV2::Stopped
                )
            {
                break run;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for background run to finish");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };

        // The authority carries cumulativeTokenBudget(100) = 400.
        assert_eq!(terminal.manifest.authority.budgets.max_tokens, 400);
        // Turn 1 used 450 tokens, past the authority's 400; the child loop has no token allowance,
        // so it runs its second turn and reports.
        assert_eq!(provider_calls.load(Ordering::SeqCst), 2, "the child runs its second turn: {terminal:?}");
        assert_eq!(terminal.snapshot.state, SubagentRunStateV2::Completed, "expected Completed: {terminal:?}");
        let detail = format!("{terminal:?}");
        assert!(!detail.contains("reached its token allowance"), "no token allowance stop: {detail}");
    }
}
