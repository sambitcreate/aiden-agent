//! port-of: packages/cli/tests/background-subagents.test.mjs

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::{AgentError, AgentToolResult, AssistantEventStream, StreamFn, StreamRequest};
use aiden_json::json as aj;
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, Content, Message, StopReason, ToolCall, Usage, UsageCost};
use aiden_server::serve_hosts::{
    CliAgentMemoryScope, CliBackgroundLaunchInput, CliBackgroundSubagents, CliBackgroundSubagentsOptions,
    CliRemoteQuestionChat, CliSubagentBudgets, CliSubagentModelVerifyOptions, CliSubagentRunInput,
    answer_cli_remote_agent_question, assert_cli_background_tool_authority, run_cli_subagent,
};
use aiden_subagent_tools::watchdog::core::SubagentWatchdogCadence;
use aiden_subagent_tools::watchdog::lsp_prepass_io::{
    RunWorkspaceLspPrepassInput, run_workspace_lsp_prepass, snapshot_workspace_lsp_baseline_file,
};
use aiden_subagent_tools::watchdog::runner::{
    RunSubagentWatchdogCallInput, SubagentWatchdogCallOutcome, WatchdogModelRequest, WatchdogModelResponse,
    run_subagent_watchdog_call,
};
use aiden_subagent_tools::watchdog::trust::{WATCHDOG_GUIDANCE_TRUST_FILENAME, compute_watchdog_guidance_digest};
use aiden_subagent_tools::workflow::lanes_core::{
    ParseSubagentPipelineOptions, WorkflowStageResult, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::lanes_executor::{
    PreparedWorkflowStageExecution, WorkflowLanesExecutorInput, WorkflowStageExecOutput,
};
use aiden_subagent_tools::workflow::resources::WORKFLOW_RESOURCES_TRUST_FILENAME;
use aiden_subagent_tools::workflow::resume_service::{
    InMemoryWorkflowResumeStore, PrepareWorkflowResumeInput, WorkflowResumeLiveAuthorityVerdict, WorkflowResumeMode,
};
use aiden_subagent_tools::workflow::reuse_core::{
    WorkflowDescriptorKind, WorkflowLaunchDescriptorV2, WorkflowRunRecordV2, WorkflowRunStateV2,
    WorkflowStepAcceptanceOutcomeV2, WorkflowStepCapabilitiesV2, WorkflowStepJournalEntryV2, WorkflowStepOutcomeV2,
    compute_workflow_definition_digest, compute_workflow_step_fingerprint,
};
use aiden_subagent_tools::workflow::script_ast::{ERR_CPU_TIMEOUT, ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT};
use aiden_subagent_tools::workflow::script_orchestrator::{
    ExecuteWorkflowScriptInput, ParseWorkflowScriptRequestOptions, parse_workflow_script_request,
};
use aiden_subagents::acceptance::{
    EvaluateSubagentAcceptanceInput, ParseSubagentAcceptanceOptions, ResolveAcceptancePolicyInput,
    SubagentAcceptanceMode, SubagentAcceptanceRejectionCode, evaluate_subagent_acceptance_gate_v2,
    parse_subagent_acceptance_input, resolve_subagent_acceptance_policy,
};
use aiden_subagents::agent_discovery::DiscoverWorkspace;
use aiden_subagents::agent_memory::SubagentMemoryUserEdit;
use aiden_subagents::agent_trust_store::CustomAgentSource;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    BackgroundManagementAction, NoticePostOutcome, NoticePoster, SubagentNoticePayload,
};
use aiden_subagents::child_runtime::AssembledChildTool;
use aiden_subagents::contracts::{SubagentTaskResult, SubagentTaskStatus};
use aiden_subagents::custom_agents::parse_custom_subagent_definition;
use aiden_subagents::escalation_v2::{
    OpenBlockingEscalationInput, SubagentEscalationBlockingKind, SubagentEscalationResolution,
};
use aiden_subagents::forked_context::{
    CachedForkEligibility, CachedForkIneligibilityReason, EvaluateCachedForkInput, MAX_PRUNED_FORK_BYTES,
    PrunedForkOverflowPayload, SUBAGENT_FORKS_DIRECTORY, capture_pruned_subagent_context_from_raw,
    evaluate_cached_fork_preconditions, read_pruned_fork_overflow_sidecar, write_pruned_fork_overflow_sidecar,
};
use aiden_subagents::nesting_core::{SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2};
use aiden_subagents::refinements::SubagentAgentProfileSource;
use aiden_subagents::role_catalog::SubagentCustomAgentPrompt;
use aiden_subagents::run_store_v2::{SubagentRunStoreSelection, SubagentStructuredOutputStatus};
use aiden_subagents::structured_output::{
    SubagentStructuredOutputCollector, validate_and_freeze_subagent_output_schema,
};
use aiden_subagents::wire::{
    SubagentAcceptanceStatus, SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind, SubagentRole,
    SubagentRunSnapshotV2, SubagentRunStateV2, SubagentWorkflowIsolation, SubagentWorkflowLaneStatus,
    SubagentWorkflowMetaV1, SubagentWorktreeDisposition, adapt_subagent_run_snapshot_v2_to_v1,
};
use aiden_testkit::assert_published;
use aiden_tools::coding::{
    add_protected_agent_config_roots, is_protected_agent_config_path, set_protected_agent_config_roots,
};
use tokio::sync::Notify;

use crate::support::{MemorySubagentStorageFactory, wait_until};

/// Deterministic [`StreamFn`] for testing real multi-turn `run_cli_subagent` and default
/// background/reviewer execution over the exact production streaming loop.
struct ScriptedStreamFn {
    turns: Arc<Mutex<std::collections::VecDeque<AssistantMessage>>>,
    seen_requests: Arc<Mutex<Vec<StreamRequest>>>,
}

impl ScriptedStreamFn {
    fn new(turns: Vec<AssistantMessage>) -> (Arc<Self>, Arc<Mutex<Vec<StreamRequest>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::new(Self { turns: Arc::new(Mutex::new(turns.into())), seen_requests: Arc::clone(&seen) });
        (s, seen)
    }
}

impl StreamFn for ScriptedStreamFn {
    fn stream<'a, 'b>(
        &'a self,
        request: StreamRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<AssistantEventStream, AgentError>> + Send + 'b>>
    where
        'a: 'b,
        Self: 'b,
    {
        self.seen_requests.lock().unwrap().push(request);
        let msg = self.turns.lock().unwrap().pop_front();
        Box::pin(async move {
            let Some(msg) = msg else {
                return Err(AgentError::new("No scripted model turn remaining"));
            };
            let mut events: Vec<AssistantMessageEvent> = Vec::new();
            for (idx, block) in msg.content.iter().enumerate() {
                if let Content::Text(tb) = block
                    && !tb.text.is_empty()
                {
                    events.push(AssistantMessageEvent::TextDelta { content_index: idx, delta: tb.text.clone() });
                }
            }
            if matches!(msg.stop_reason, StopReason::Error | StopReason::Aborted) {
                events.push(AssistantMessageEvent::Error { reason: msg.stop_reason, error: msg });
            } else {
                events.push(AssistantMessageEvent::Done { reason: msg.stop_reason, message: msg });
            }
            Ok(Box::pin(futures_util::stream::iter(events)) as AssistantEventStream)
        })
    }
}

fn scripted_assistant(
    model: &str,
    text: &str,
    tool_calls: Vec<ToolCall>,
    stop_reason: StopReason,
    usage: Usage,
) -> AssistantMessage {
    let mut content = Vec::new();
    if !text.is_empty() {
        content.push(Content::text(text));
    }
    for tc in tool_calls {
        content.push(Content::ToolCall(tc));
    }
    AssistantMessage {
        content,
        api: "openai-completions".to_owned(),
        provider: "openai".to_owned(),
        model: model.to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage,
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 1_000.0,
        duration_ms: None,
    }
}

fn base_subagent_input(
    dir: &Path,
    role: SubagentRole,
    label: &str,
    task: &str,
    model_id: &str,
    stream_fn: Arc<dyn StreamFn>,
) -> CliSubagentRunInput {
    CliSubagentRunInput {
        agent_dir: dir.to_path_buf(),
        config_dir: None,
        home_dir: Some(dir.to_path_buf()),
        workspace_root: dir.to_path_buf(),
        role,
        label: label.to_owned(),
        task: task.to_owned(),
        runtime_provider_id: Some("openai".to_owned()),
        model_provider: "openai".to_owned(),
        model_id: model_id.to_owned(),
        context_mode: SubagentContextModeV2::Fresh,
        initial_messages: Vec::new(),
        workspace_read: true,
        workspace_write: false,
        shell: false,
        permission: "full".to_owned(),
        acceptance_attestation_required: false,
        custom_agent: None,
        output_schema: None,
        v2_authority: None,
        current_v2_authority: None,
        memory_store: None,
        memory_scope_key: None,
        memory_agent_name: None,
        response_model_verification: None,
        budgets: CliSubagentBudgets::default(),
        tools: Vec::new(),
        before_tool: None,
        cancel: tokio_util::sync::CancellationToken::new(),
        steer_rx: None,
        safe_boundary: None,
        transcript: None,
        stream_fn: Some(stream_fn),
        model_override: None,
        env: HashMap::new(),
    }
}

/// Serializes tests that reset the process-global protected agent config roots list.
static PROTECTED_ROOTS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn make_result(
    role: SubagentRole,
    label: impl Into<String>,
    status: SubagentTaskStatus,
    summary: impl Into<String>,
) -> SubagentTaskResult {
    SubagentTaskResult {
        role,
        label: label.into(),
        status,
        summary: summary.into(),
        summary_truncated: None,
        warning: None,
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

fn default_budget() -> SubagentBudgetV2 {
    SubagentBudgetV2 {
        deadline_ms: 30_000,
        max_turns: 8,
        max_tool_calls: 16,
        max_output_chars: 16_000,
        max_tokens: 64_000,
        max_launches: 1,
        max_depth: 1,
        max_active: 1,
        max_queued: 1,
        max_network_operations: 1,
    }
}

fn default_caps() -> SubagentCapabilitySetV2 {
    SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: false,
        shell: false,
        web: false,
        mcp: Vec::new(),
        delegation: false,
    }
}

fn make_authority(
    run_id: &str,
    chat_id: &str,
    workspace_id: &str,
    grant_id: Option<&str>,
    caps: Option<SubagentCapabilitySetV2>,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: grant_id.map(str::to_owned).unwrap_or_else(|| format!("grant-{run_id}")),
        tree_root_id: run_id.to_owned(),
        parent_run_id: None,
        run_id: run_id.to_owned(),
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-1".to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: caps.unwrap_or_else(default_caps),
        expires_at: 60_000,
        budgets: default_budget(),
    })
    .unwrap()
}

fn make_snapshot(
    authority: &SubagentAuthorityV2,
    role: SubagentRole,
    label: &str,
    task_preview: &str,
) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: authority.run_id.clone(),
        group_id: format!("group-{}", authority.run_id),
        generation_id: authority.generation_id.clone(),
        child_id: format!("child-{}", authority.run_id),
        chat_id: authority.chat_id.clone(),
        workspace_id: authority.workspace_id.clone(),
        revision: 1,
        role,
        label: label.to_owned(),
        task_preview: task_preview.chars().take(200).collect(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 1_000,
        updated_at: 1_000,
        finished_at: None,
        model_id: "gpt-4o-mini".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: authority.depth,
        execution: authority.execution,
        context: authority.context,
        authority_revision: authority.authority_revision,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

struct RecordingNoticePoster {
    posted: Arc<Mutex<Vec<SubagentNoticePayload>>>,
}

impl NoticePoster for RecordingNoticePoster {
    fn post<'a>(
        &'a self,
        notice: SubagentNoticePayload,
    ) -> aiden_subagents::background_runtime::BoxFuture<'a, NoticePostOutcome> {
        let posted = Arc::clone(&self.posted);
        Box::pin(async move {
            let mut guard = posted.lock().unwrap();
            guard.push(notice);
            NoticePostOutcome::Recorded
        })
    }
}

fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Aiden CLI Test")
        .env("GIT_AUTHOR_EMAIL", "cli@aiden.local")
        .env("GIT_COMMITTER_NAME", "Aiden CLI Test")
        .env("GIT_COMMITTER_EMAIL", "cli@aiden.local")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// ts: aiden serve background subagents launch with 8k task, persist 240 preview, deliver notice once, and enforce chat scope
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_launch_with_8k_task_persist_240_preview_deliver_notice_once_and_enforce_chat_scope()
 {
    let dir = tempfile::tempdir().unwrap();
    let storage = MemorySubagentStorageFactory::new();
    let long_task = format!("Investigate architecture {} tail-marker", "x".repeat(600));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let observed_task = Arc::new(Mutex::new(String::new()));
    let terminal_runs = Arc::new(Mutex::new(Vec::new()));

    let s_started = Arc::clone(&started);
    let s_release = Arc::clone(&release);
    let s_observed = Arc::clone(&observed_task);
    let s_term = Arc::clone(&terminal_runs);

    let service = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 2_000)),
            on_terminal: Some(Arc::new(move |run| {
                s_term.lock().unwrap().push(run.clone());
            })),
            run_child: Some(Arc::new(move |input| {
                let started = Arc::clone(&s_started);
                let release = Arc::clone(&s_release);
                let observed = Arc::clone(&s_observed);
                Box::pin(async move {
                    *observed.lock().unwrap() = input.task;
                    started.notify_one();
                    release.notified().await;
                    Ok(make_result(
                        SubagentRole::Scout,
                        "Scout helper",
                        SubagentTaskStatus::Completed,
                        "Detailed architectural report",
                    ))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();

    service.initialize().await.unwrap();
    assert!(service.is_available());

    let authority = make_authority("run-bg-cli-1", "chat-1", "ws-1", None, None);
    let accepted = service
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&authority, SubagentRole::Scout, "Scout helper", &long_task),
            authority,
            task: long_task.clone(),
            group_id: Some("group-cli-1".to_owned()),
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();
    assert!(accepted.accepted);
    assert_eq!(accepted.run_id, "run-bg-cli-1");

    started.notified().await;
    assert_eq!(*observed_task.lock().unwrap(), long_task);

    // Cross-chat and cross-workspace requests fail closed.
    let err1 = service
        .manage_for_chat("other-chat", "ws-1", "run-bg-cli-1", BackgroundManagementAction::Stop, None)
        .await
        .unwrap_err();
    assert!(err1.contains("authority does not match"), "{err1}");

    let err2 = service
        .manage_for_chat("chat-1", "other-ws", "run-bg-cli-1", BackgroundManagementAction::Stop, None)
        .await
        .unwrap_err();
    assert!(err2.contains("authority does not match"), "{err2}");

    // Chat-scoped steer succeeds without ownerDocumentId.
    let steered = service
        .manage_for_chat(
            "chat-1",
            "ws-1",
            "run-bg-cli-1",
            BackgroundManagementAction::Steer,
            Some("Focus on entrypoints".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(steered.steering.len(), 1);

    release.notify_one();
    wait_until("terminal run", || async { terminal_runs.lock().unwrap().len() }, |n| *n >= 1).await;

    let stored = service.get_run("run-bg-cli-1").await.unwrap().unwrap();
    assert_eq!(stored.snapshot.state, SubagentRunStateV2::Completed);
    assert!(stored.snapshot.task_preview.chars().count() <= 240);
    assert_eq!(stored.terminal_report.as_deref(), Some("Detailed architectural report"));
    assert_eq!(stored.group_id.as_deref(), Some("group-cli-1"));

    let (changed1, run1) = service.mark_notice_delivered("run-bg-cli-1", "chat-1", "ws-1").await.unwrap();
    assert!(changed1);
    assert_eq!(run1.notice_delivered, Some(true));
    let (changed2, run2) = service.mark_notice_delivered("run-bg-cli-1", "chat-1", "ws-1").await.unwrap();
    assert!(!changed2);
    assert_eq!(run2.notice_delivered, Some(true));

    service.shutdown(500).await.unwrap();
}

/// ts: aiden serve background subagents reconcile interrupted runs on startup, cancel on workspaceRevoked and deleteChat, and fail closed on V1 rollback
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_reconcile_interrupted_runs_on_startup_cancel_on_workspace_revoked_and_delete_chat_and_fail_closed_on_v1_rollback()
 {
    let dir = tempfile::tempdir().unwrap();
    let storage = MemorySubagentStorageFactory::new();
    let started = Arc::new(Notify::new());
    let never = Arc::new(Notify::new());

    let s1 = Arc::clone(&started);
    let n1 = Arc::clone(&never);
    let first = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 5_000)),
            run_child: Some(Arc::new(move |_| {
                let s = Arc::clone(&s1);
                let n = Arc::clone(&n1);
                Box::pin(async move {
                    s.notify_one();
                    n.notified().await;
                    Ok(make_result(SubagentRole::Scout, "Crash test", SubagentTaskStatus::Completed, "never"))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    first.initialize().await.unwrap();
    let crash_auth = make_authority("run-crash-1", "chat-1", "ws-1", None, None);
    first
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&crash_auth, SubagentRole::Scout, "Crash test", "Run before crash"),
            authority: crash_auth,
            task: "Run before crash".to_owned(),
            group_id: None,
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();
    started.notified().await;

    // Simulate restart against the same persisted storage without graceful stop.
    let second = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 9_000)),
            ..Default::default()
        },
    )
    .unwrap();
    second.initialize().await.unwrap();
    let recovered = second.get_run("run-crash-1").await.unwrap().unwrap();
    assert_eq!(recovered.snapshot.state, SubagentRunStateV2::Interrupted);

    never.notify_one();
    first.shutdown(500).await.unwrap();

    // Delete chat removes persisted runs for that chat.
    second.delete_chat("chat-1").await.unwrap();
    assert!(second.get_run("run-crash-1").await.unwrap().is_none());

    // Workspace revocation stops active runs in that workspace.
    let ws_started = Arc::new(Notify::new());
    let ws_aborted = Arc::new(AtomicBool::new(false));
    let ws_s = Arc::clone(&ws_started);
    let ws_a = Arc::clone(&ws_aborted);
    let third = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 12_000)),
            run_child: Some(Arc::new(move |input| {
                let s = Arc::clone(&ws_s);
                let a = Arc::clone(&ws_a);
                Box::pin(async move {
                    s.notify_one();
                    input.cancel.cancelled().await;
                    a.store(true, Ordering::SeqCst);
                    Ok(make_result(SubagentRole::Scout, "Revoke test", SubagentTaskStatus::Interrupted, "revoked"))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    third.initialize().await.unwrap();
    let ws_auth = make_authority("run-ws-1", "chat-2", "ws-revoke", None, None);
    third
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&ws_auth, SubagentRole::Scout, "Revoke test", "Wait for revoke"),
            authority: ws_auth,
            task: "Wait for revoke".to_owned(),
            group_id: None,
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();
    ws_started.notified().await;
    assert_eq!(third.workspace_revoked("ws-revoke").await.unwrap(), 1);
    wait_until("ws_aborted", || async { ws_aborted.load(Ordering::SeqCst) }, |v| *v).await;
    third.shutdown(500).await.unwrap();
    second.shutdown(500).await.unwrap();

    // V1 rollback disables background subagents cleanly.
    let mut v1_env = HashMap::new();
    v1_env.insert("AIDEN_SUBAGENTS_V2_ENABLED".to_owned(), "0".to_owned());
    let v1 = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            environment: v1_env,
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            ..Default::default()
        },
    )
    .unwrap();
    v1.initialize().await.unwrap();
    assert_eq!(v1.selection(), SubagentRunStoreSelection::V1);
    assert!(!v1.is_available());
    let v1_auth = make_authority("run-v1-blocked", "chat-1", "ws-1", None, None);
    let err = v1
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&v1_auth, SubagentRole::Scout, "Blocked", "Should not run"),
            authority: v1_auth,
            task: "Should not run".to_owned(),
            group_id: None,
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("unavailable")
            || err.to_ascii_lowercase().contains("disabled")
            || err.to_ascii_lowercase().contains("v2"),
        "{err}"
    );
    v1.shutdown(500).await.unwrap();
}

/// ts: aiden serve background subagents refuse expired/mismatched authority before tools and report hasActiveRunsForChat
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_refuse_expired_mismatched_authority_before_tools_and_report_has_active_runs_for_chat()
 {
    let dir = tempfile::tempdir().unwrap();
    let storage = MemorySubagentStorageFactory::new();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let auth = make_authority("run-expiry-1", "chat-busy-1", "ws-1", None, None);
    assert_cli_background_tool_authority(&auth, Some(&auth), || 30_000, false).unwrap();

    let expired_err = assert_cli_background_tool_authority(&auth, Some(&auth), || 60_000, false).unwrap_err();
    assert!(expired_err.contains("expired or was revoked"), "{expired_err}");

    let other_grant = make_authority("run-expiry-1", "chat-busy-1", "ws-1", Some("grant-other"), None);
    let mismatch_err = assert_cli_background_tool_authority(&auth, Some(&other_grant), || 30_000, false).unwrap_err();
    assert!(mismatch_err.contains("expired or was revoked"), "{mismatch_err}");

    let cancelled_err = assert_cli_background_tool_authority(&auth, Some(&auth), || 30_000, true).unwrap_err();
    assert!(cancelled_err.contains("cancelled"), "{cancelled_err}");

    let s = Arc::clone(&started);
    let r = Arc::clone(&release);
    let service = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 2_000)),
            run_child: Some(Arc::new(move |_| {
                let s = Arc::clone(&s);
                let r = Arc::clone(&r);
                Box::pin(async move {
                    s.notify_one();
                    r.notified().await;
                    Ok(make_result(SubagentRole::Scout, "Busy test", SubagentTaskStatus::Completed, "ok"))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    service.initialize().await.unwrap();
    assert!(!service.has_active_runs_for_chat("chat-busy-1").await);

    service
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&auth, SubagentRole::Scout, "Busy test", "Check busy flag"),
            authority: auth,
            task: "Check busy flag".to_owned(),
            group_id: None,
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();
    started.notified().await;
    assert!(service.has_active_runs_for_chat("chat-busy-1").await);
    assert!(!service.has_active_runs_for_chat("other-chat").await);

    release.notify_one();
    wait_until("chat idle", || async { !service.has_active_runs_for_chat("chat-busy-1").await }, |v| *v).await;
    service.shutdown(500).await.unwrap();
}

/// ts: aiden serve background subagents manage isolated Git worktrees, enforce confirmed discard, and tombstone on chat deletion
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_manage_isolated_git_worktrees_enforce_confirmed_discard_and_tombstone_on_chat_deletion()
 {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let repo_dir = dir.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    run_git(&repo_dir, &["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "cli-base\n").unwrap();
    run_git(&repo_dir, &["add", "README.md"]);
    run_git(&repo_dir, &["commit", "-m", "initial"]);

    let service = CliBackgroundSubagents::new(
        dir.clone(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            now: Some(Arc::new(|| 2_000)),
            ..Default::default()
        },
    )
    .unwrap();
    service.initialize().await.unwrap();

    // Dirty worktree is retained after finalize and requires confirmed discard.
    let dirty = service
        .worktree_manager
        .allocate_for_run("run-cli-wt-dirty", "chat-cli-wt-1", "ws-cli-wt-1", &repo_dir)
        .await
        .unwrap();
    std::fs::write(dirty.worktree_root.join("README.md"), "cli-dirty\n").unwrap();
    let dirty_summary = service.worktree_manager.finalize_worktree("run-cli-wt-dirty").await.unwrap().unwrap();
    assert_eq!(dirty_summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(dirty_summary.changed_file_count, 1);
    assert_eq!(std::fs::read_to_string(repo_dir.join("README.md")).unwrap(), "cli-base\n");

    let unconfirmed =
        service.discard_worktree("run-cli-wt-dirty", "chat-cli-wt-1", "ws-cli-wt-1", false).await.unwrap_err();
    assert!(unconfirmed.to_ascii_lowercase().contains("confirm"), "{unconfirmed}");

    let discarded = service.discard_worktree("run-cli-wt-dirty", "chat-cli-wt-1", "ws-cli-wt-1", true).await.unwrap();
    assert_eq!(discarded.disposition, SubagentWorktreeDisposition::Discarded);
    assert!(!dirty.worktree_root.exists());

    // Chat deletion tombstones & removes retained worktrees for that chat.
    let retained = service
        .worktree_manager
        .allocate_for_run("run-cli-wt-del", "chat-cli-wt-del", "ws-cli-wt-1", &repo_dir)
        .await
        .unwrap();
    std::fs::write(retained.worktree_root.join("README.md"), "to-delete\n").unwrap();
    service.worktree_manager.finalize_worktree("run-cli-wt-del").await.unwrap();
    assert!(retained.worktree_root.exists());

    service.delete_chat("chat-cli-wt-del").await.unwrap();
    assert!(!retained.worktree_root.exists());
    service.shutdown(500).await.unwrap();
}

/// ts: aiden serve background subagents post coalesced notices via postNotice, recover undelivered runs on startup with wake:false, and cancel on deleteChat
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_post_coalesced_notices_via_post_notice_recover_undelivered_runs_on_startup_with_wake_false_and_cancel_on_delete_chat()
 {
    let dir = tempfile::tempdir().unwrap();
    let storage = MemorySubagentStorageFactory::new();
    let posted = Arc::new(Mutex::new(Vec::new()));
    let terminal_done = Arc::new(Notify::new());

    let td = Arc::clone(&terminal_done);
    let first = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 9_000)),
            notice_poster: Some(Arc::new(RecordingNoticePoster { posted: Arc::clone(&posted) })),
            on_terminal: Some(Arc::new(move |_| td.notify_one())),
            run_child: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(make_result(
                        SubagentRole::Scout,
                        "CLI background scan",
                        SubagentTaskStatus::Completed,
                        "Found 2 issues in CLI scan",
                    ))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    first.initialize().await.unwrap();
    let auth = make_authority("run-cli-notice-1", "chat-cli-n1", "ws-1", None, None);
    first
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&auth, SubagentRole::Scout, "CLI background scan", "Inspect CLI modules"),
            authority: auth,
            task: "Inspect CLI modules".to_owned(),
            group_id: Some("group-cli-n1".to_owned()),
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();
    terminal_done.notified().await;
    // Wait briefly so the spawned `notices.on_terminal` registers the group, then flush immediately.
    let notices = first.notices.as_ref().unwrap();
    wait_until("group queued in notices", || async { notices.pending_group_count().await }, |n| *n >= 1).await;
    notices.flush_group("chat-cli-n1", "group-cli-n1").await.unwrap();
    {
        let p = posted.lock().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].run_ids, vec!["run-cli-notice-1".to_owned()]);
        assert!(p[0].text.contains("Found 2 issues in CLI scan"), "{}", p[0].text);
    }
    assert_eq!(first.get_run("run-cli-notice-1").await.unwrap().unwrap().notice_delivered, Some(true));
    first.shutdown(500).await.unwrap();

    // Restart does NOT double-post already-delivered notice.
    let second = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 12_000)),
            notice_poster: Some(Arc::new(RecordingNoticePoster { posted: Arc::clone(&posted) })),
            ..Default::default()
        },
    )
    .unwrap();
    second.initialize().await.unwrap();
    assert_eq!(posted.lock().unwrap().len(), 1);
    second.shutdown(500).await.unwrap();
}

/// ts: aiden serve background subagents expose Electron-free escalation registry, notify listeners, and resolve need_decision via human or steer
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_background_subagents_expose_electron_free_escalation_registry_notify_listeners_and_resolve_need_decision_via_human_or_steer()
 {
    let dir = tempfile::tempdir().unwrap();
    let changed = Arc::new(Mutex::new(Vec::<(String, usize)>::new()));
    let c_clone = Arc::clone(&changed);
    let svc_holder: Arc<Mutex<Option<Arc<CliBackgroundSubagents>>>> = Arc::new(Mutex::new(None));
    let svc_for_child = Arc::clone(&svc_holder);

    let service = Arc::new(
        CliBackgroundSubagents::new(
            dir.path().to_path_buf(),
            CliBackgroundSubagentsOptions {
                storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
                now: Some(Arc::new(|| 5_000)),
                on_escalation_changed: Some(Arc::new(move |chat_id, pending| {
                    c_clone.lock().unwrap().push((chat_id.to_owned(), pending.len()));
                })),
                run_child: Some(Arc::new(move |input| {
                    let svc_cell = Arc::clone(&svc_for_child);
                    Box::pin(async move {
                        assert!(input.has_contact_supervisor, "CLI background child receives contactSupervisor hook");
                        let svc = svc_cell.lock().unwrap().clone().unwrap();
                        let opened = svc
                            .escalation_registry
                            .open_blocking(OpenBlockingEscalationInput {
                                run_id: input.run_id,
                                chat_id: "chat-cli-esc".to_owned(),
                                workspace_id: "ws-cli-esc".to_owned(),
                                role: SubagentRole::Scout,
                                label: "CLI escalation helper".to_owned(),
                                execution: SubagentExecutionModeV2::Background,
                                kind: SubagentEscalationBlockingKind::InterviewRequest,
                                summary: "Confirm CLI target?".to_owned(),
                                options: Some(vec!["Yes".to_owned(), "No".to_owned()]),
                                timeout_ms: None,
                            })
                            .unwrap()
                            .unwrap();
                        let resolution = opened.wait.await.unwrap();
                        match resolution {
                            SubagentEscalationResolution::Answered { reply, .. } => Ok(make_result(
                                SubagentRole::Scout,
                                "CLI escalation helper",
                                SubagentTaskStatus::Completed,
                                format!("Resolved with {reply}"),
                            )),
                            other => Err(format!("Unexpected resolution: {other:?}")),
                        }
                    })
                })),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    *svc_holder.lock().unwrap() = Some(Arc::clone(&service));
    service.initialize().await.unwrap();

    let auth = make_authority("run-cli-esc-1", "chat-cli-esc", "ws-cli-esc", None, None);
    service
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&auth, SubagentRole::Scout, "CLI escalation helper", "Confirm target"),
            authority: auth,
            task: "Confirm target".to_owned(),
            group_id: None,
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();

    let pending = wait_until(
        "pending escalation",
        || async { service.list_pending_escalations("chat-cli-esc") },
        |list| !list.is_empty(),
    )
    .await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].summary, "Confirm CLI target?");

    assert!(service.answer_escalation("chat-cli-esc", "ws-cli-esc", "run-cli-esc-1", &pending[0].escalation_id, "Yes"));
    assert!(service.list_pending_escalations("chat-cli-esc").is_empty());
    wait_until(
        "escalation settled listener notified",
        || async { changed.lock().unwrap().iter().any(|(c, n)| c == "chat-cli-esc" && *n == 0) },
        |ok| *ok,
    )
    .await;
    {
        let log = changed.lock().unwrap();
        assert!(log.iter().any(|(c, n)| c == "chat-cli-esc" && *n == 1));
        assert!(log.iter().any(|(c, n)| c == "chat-cli-esc" && *n == 0));
    }

    // Direct `service.escalation_registry.open_blocking(...)` ALSO notifies `on_escalation_changed`
    // on both open and cancel/settle (Finding #17).
    let open2 = service
        .escalation_registry
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-cli-esc-revoked".to_owned(),
            chat_id: "chat-cli-esc".to_owned(),
            workspace_id: "ws-cli-esc".to_owned(),
            role: SubagentRole::Scout,
            label: "CLI escalation helper".to_owned(),
            execution: SubagentExecutionModeV2::Background,
            kind: SubagentEscalationBlockingKind::InterviewRequest,
            summary: "Check revoked workspace?".to_owned(),
            options: None,
            timeout_ms: None,
        })
        .unwrap()
        .unwrap();
    let chat_rec = CliRemoteQuestionChat {
        id: "chat-cli-esc".to_owned(),
        workspace_id: Some("ws-cli-esc".to_owned()),
        bot_id: None,
        ephemeral: false,
        has_owner: false,
    };
    let revoked_res = answer_cli_remote_agent_question(
        "chat-cli-esc",
        "run-cli-esc-revoked",
        &open2.view.escalation_id,
        "Yes",
        Some(&chat_rec),
        Some("none"),
        |id| id.unwrap_or("").to_owned(),
        |c, w, r, e, rep| service.answer_escalation(c, w, r, e, rep),
    );
    assert!(!revoked_res);
    let missing_ws_res = answer_cli_remote_agent_question(
        "chat-cli-esc",
        "run-cli-esc-revoked",
        &open2.view.escalation_id,
        "Yes",
        Some(&chat_rec),
        None,
        |id| id.unwrap_or("").to_owned(),
        |c, w, r, e, rep| service.answer_escalation(c, w, r, e, rep),
    );
    assert!(!missing_ws_res);
    assert_eq!(service.list_pending_escalations("chat-cli-esc").len(), 1);
    service.escalation_registry.cancel_run("run-cli-esc-revoked", "cancelled");
    drop(open2.wait.await);
    wait_until(
        "cancel_run notifies escalation listeners",
        || async { changed.lock().unwrap().last().cloned() },
        |last| *last == Some(("chat-cli-esc".to_owned(), 0)),
    )
    .await;
    service.shutdown(500).await.unwrap();
}

/// ts: aiden serve bundle executes ReDoS-safe structured output (ajv) and persists digest-only manifest metadata
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_bundle_executes_redos_safe_structured_output_ajv_and_persists_digest_only_manifest_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "summary"],
        "properties": {
            "verdict": { "type": "string", "enum": ["approve", "reject"] },
            "summary": { "type": "string" },
        },
    });
    let validated = validate_and_freeze_subagent_output_schema(&schema).unwrap();
    assert_eq!(validated.digest.len(), 64);
    assert!(validated.digest.bytes().all(|b| b.is_ascii_hexdigit()));

    let bad_regex_err = validate_and_freeze_subagent_output_schema(&serde_json::json!({
        "type": "object",
        "properties": { "s": { "type": "string", "pattern": "^(a+)+$" } }
    }))
    .unwrap_err();
    assert!(bad_regex_err.to_ascii_lowercase().contains("pattern"), "{bad_regex_err}");

    let mut collector = SubagentStructuredOutputCollector::new(&validated.schema).unwrap();
    let bad = collector.submit(&serde_json::json!({ "verdict": "maybe", "summary": "nope" }));
    assert!(bad.is_err());
    let good = collector.submit(
        &serde_json::json!({ "verdict": "approve", "summary": "Clean; Bearer sk-ant-12345678901234567890123456" }),
    );
    assert!(good.is_ok());
    assert_eq!(collector.status(), SubagentStructuredOutputStatus::Validated);
    let collected_value = collector.value().unwrap();
    assert!(!collected_value.to_string().contains("sk-ant-123456"));

    let terminal = Arc::new(Mutex::new(None));
    let t_done = Arc::clone(&terminal);
    let t_notify = Arc::new(Notify::new());
    let t_notify_cb = Arc::clone(&t_notify);
    let expected_schema = validated.schema.clone();
    let digest = validated.digest.clone();
    let val_for_child = collected_value.clone();

    let service = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            now: Some(Arc::new(|| 5_000)),
            on_terminal: Some(Arc::new(move |run| {
                *t_done.lock().unwrap() = Some(run.clone());
                t_notify_cb.notify_one();
            })),
            run_child: Some(Arc::new(move |input| {
                let expected = expected_schema.clone();
                let val = val_for_child.clone();
                let dig = digest.clone();
                Box::pin(async move {
                    assert_eq!(input.output_schema.as_ref(), Some(&expected));
                    let mut res = make_result(
                        SubagentRole::Reviewer,
                        "CLI Structured Reviewer",
                        SubagentTaskStatus::Completed,
                        "Verified in CLI.",
                    );
                    res.structured_output = Some(val);
                    res.structured_output_status = Some("valid".to_owned());
                    res.output_schema_digest = Some(dig);
                    Ok(res)
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    service.initialize().await.unwrap();
    let authority = make_authority("run-cli-so-1", "chat-1", "ws-1", None, None);
    service
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&authority, SubagentRole::Reviewer, "CLI Structured Reviewer", "Verify output"),
            authority,
            task: "Verify output".to_owned(),
            group_id: Some("group-cli-so".to_owned()),
            output_schema: Some(validated.schema.clone()),
            output_schema_digest: Some(validated.digest.clone()),
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: "/tmp/workspace".to_owned(),
        })
        .await
        .unwrap();

    t_notify.notified().await;
    let done = terminal.lock().unwrap().clone().unwrap();
    assert_eq!(done.manifest.output_schema_digest.as_deref(), Some(validated.digest.as_str()));
    assert_eq!(done.structured_output_status, Some(SubagentStructuredOutputStatus::Validated));
    assert!(done.terminal_report.as_deref().unwrap_or("").contains(r#""verdict":"approve""#));
    assert_eq!(service.get_output_schema_for_run("run-cli-so-1", "chat-1", "ws-1"), Some(validated.schema));
    assert!(service.get_output_schema_for_run("run-cli-so-1", "chat-other", "ws-1").is_none());
    assert!(service.get_output_schema_for_run("run-cli-so-1", "chat-1", "ws-other").is_none());
    service.shutdown(500).await.unwrap();
}

/// ts: CLI bundle runs Slice B2 acceptance gates, persists digest-only acceptanceRecords, and purges them on deleteChat
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_runs_slice_b2_acceptance_gates_persists_digest_only_acceptance_records_and_purges_them_on_delete_chat()
 {
    let dir = tempfile::tempdir().unwrap();
    let spec = parse_subagent_acceptance_input(
        Some(&serde_json::json!({ "mode": "checked", "reviewRequired": true })),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap()
    .unwrap();
    let caps = SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: true,
        shell: true,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    };
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: caps.workspace_write,
        shell: caps.shell,
        spec: Some(&spec),
        enabled: true,
    });
    assert_eq!(policy.mode, SubagentAcceptanceMode::Checked);
    assert!(policy.review_required);
    assert_eq!(policy.policy_digest.len(), 64);

    let terminal = Arc::new(Mutex::new(None));
    let t_done = Arc::clone(&terminal);
    let t_notify = Arc::new(Notify::new());
    let t_notify_cb = Arc::clone(&t_notify);
    let reviewer_dispatched = Arc::new(AtomicBool::new(false));
    let rev_flag = Arc::clone(&reviewer_dispatched);

    let service = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            now: Some(Arc::new(|| 6_000)),
            on_terminal: Some(Arc::new(move |run| {
                *t_done.lock().unwrap() = Some(run.clone());
                t_notify_cb.notify_one();
            })),
            run_acceptance_reviewer: Some(Arc::new(move |input| {
                let flag = Arc::clone(&rev_flag);
                Box::pin(async move {
                    flag.store(true, Ordering::SeqCst);
                    assert!(!input.authority.capabilities.workspace_write);
                    assert!(!input.authority.capabilities.shell);
                    assert_eq!(
                        input.request.acceptance.as_ref().and_then(|v| v.get("mode")).and_then(|v| v.as_str()),
                        Some("none")
                    );
                    let mut res = make_result(
                        SubagentRole::Reviewer,
                        "Acceptance Reviewer",
                        SubagentTaskStatus::Completed,
                        "Approved",
                    );
                    res.structured_output_status = Some("valid".to_owned());
                    res.structured_output = Some(serde_json::json!({
                        "verdict": "approve",
                        "summary": "Looks clean",
                        "blockers": [],
                    }));
                    res
                })
            })),
            run_child: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(make_result(
                        SubagentRole::Implementer,
                        "CLI Gated Implementer",
                        SubagentTaskStatus::Completed,
                        "Edited file\nACCEPTANCE: passed",
                    ))
                })
            })),
            ..Default::default()
        },
    )
    .unwrap();
    service.initialize().await.unwrap();
    let authority = make_authority("run-cli-acc-1", "chat-1", "ws-1", None, Some(caps));
    service
        .launch(CliBackgroundLaunchInput {
            snapshot: make_snapshot(&authority, SubagentRole::Implementer, "CLI Gated Implementer", "Edit file"),
            authority,
            task: "Edit file".to_owned(),
            group_id: Some("group-cli-acc".to_owned()),
            output_schema: None,
            output_schema_digest: None,
            acceptance: Some(spec),
            acceptance_policy_digest: Some(policy.policy_digest.clone()),
            workspace_root: dir.path().to_string_lossy().into_owned(),
        })
        .await
        .unwrap();

    t_notify.notified().await;
    let done = terminal.lock().unwrap().clone().unwrap();
    assert!(reviewer_dispatched.load(Ordering::SeqCst));
    assert_eq!(done.snapshot.state, SubagentRunStateV2::Completed);
    assert_eq!(done.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert!(done.snapshot.milestones.as_deref().unwrap_or(&[]).contains(&SubagentMilestoneKind::Verifying));

    let saved = service.get_acceptance_record("run-cli-acc-1").await.unwrap().unwrap();
    assert_eq!(saved.status, SubagentAcceptanceStatus::Accepted);
    assert_eq!(saved.policy_digest, policy.policy_digest);
    assert!(service.get_acceptance_spec_for_run("run-cli-acc-1", "chat-1", "ws-1").is_some());
    assert!(service.get_acceptance_spec_for_run("run-cli-acc-1", "chat-other", "ws-1").is_none());

    service.delete_chat("chat-1").await.unwrap();
    assert!(service.list_acceptance_records_by_chat("chat-1").await.unwrap().is_empty());
    service.shutdown(500).await.unwrap();
}

/// ts: CLI bundle runs Electron-free Slice B3 LSP pre-pass and rejects new blockers in acceptance gate
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_runs_electron_free_slice_b3_lsp_pre_pass_and_rejects_new_blockers_in_acceptance_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules/fake-lsp")).unwrap();
    std::fs::create_dir_all(ws.join("node_modules/.bin")).unwrap();

    let node_bin = which_node();
    let server_path = ws.join("node_modules/fake-lsp/server.mjs");
    let script = format!(
        r#"#!{node_bin}
let buf = Buffer.alloc(0);
const send = (obj) => {{
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  process.stdout.write("Content-Length: " + body.length + "\r\n\r\n");
  process.stdout.write(body);
}};
const analyze = (text) =>
  text.includes("BAD_CODE")
    ? [{{ range: {{ start: {{ line: 0, character: 0 }} }}, severity: 1, code: 2304, source: "ts", message: "CLI bundle blocker" }}]
    : [];
process.stdin.on("data", (chunk) => {{
  buf = Buffer.concat([buf, chunk]);
  while (true) {{
    const idx = buf.indexOf("\r\n\r\n");
    if (idx === -1) break;
    const m = /Content-Length:\s*(\d+)/i.exec(buf.subarray(0, idx).toString("ascii"));
    const len = Number.parseInt(m[1], 10);
    if (buf.length < idx + 4 + len) break;
    const msg = JSON.parse(buf.subarray(idx + 4, idx + 4 + len).toString("utf8"));
    buf = buf.subarray(idx + 4 + len);
    if (msg.method === "initialize") send({{ jsonrpc: "2.0", id: msg.id, result: {{ capabilities: {{}} }} }});
    else if (msg.method === "textDocument/didOpen") {{
      send({{ jsonrpc: "2.0", method: "textDocument/publishDiagnostics", params: {{ uri: msg.params.textDocument.uri, version: msg.params.textDocument.version, diagnostics: analyze(msg.params.textDocument.text) }} }});
    }} else if (msg.method === "textDocument/didChange") {{
      send({{ jsonrpc: "2.0", method: "textDocument/publishDiagnostics", params: {{ uri: msg.params.textDocument.uri, version: msg.params.textDocument.version, diagnostics: analyze(msg.params.contentChanges[0].text) }} }});
    }} else if (msg.method === "shutdown") send({{ jsonrpc: "2.0", id: msg.id, result: null }});
    else if (msg.method === "exit") process.exit(0);
  }}
}});
"#
    );
    std::fs::write(&server_path, script).unwrap();
    std::fs::set_permissions(&server_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("../fake-lsp/server.mjs", ws.join("node_modules/.bin/typescript-language-server"))
        .unwrap();

    let file_path = ws.join("src/cli-edit.ts");
    std::fs::write(&file_path, "export const ok = 1;\n").unwrap();
    let mut baseline = HashMap::new();
    baseline.insert("src/cli-edit.ts".to_owned(), snapshot_workspace_lsp_baseline_file(&ws, "src/cli-edit.ts"));
    std::fs::write(&file_path, "export const broken = BAD_CODE;\n").unwrap();

    let prepass = run_workspace_lsp_prepass(RunWorkspaceLspPrepassInput {
        workspace_root: ws.clone(),
        changed_files: vec!["src/cli-edit.ts".to_owned()],
        baseline_snapshots: baseline,
        signal: None,
        timeout_ms: None,
        settle_ms: Some(20),
        enabled: true,
        standard_path_dirs: Some(Vec::new()),
    })
    .await;
    assert!(prepass.available, "{prepass:?}");
    assert_eq!(prepass.blockers.len(), 1);
    assert_eq!(prepass.blocker_lines[0], "src/cli-edit.ts:1:1 [ts 2304] CLI bundle blocker");

    let caps = SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: true,
        shell: true,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    };
    let policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Foreground,
        workspace_write: caps.workspace_write,
        shell: caps.shell,
        spec: None,
        enabled: true,
    });
    let authority = make_authority("run-cli-lsp-1", "chat-1", "ws-1", None, Some(caps));
    let child_result = make_result(
        SubagentRole::Implementer,
        "CLI LSP Implementer",
        SubagentTaskStatus::Completed,
        "Edited\nACCEPTANCE: passed",
    );
    let gated = evaluate_subagent_acceptance_gate_v2(EvaluateSubagentAcceptanceInput {
        policy,
        authority,
        child_id: "child-cli-lsp-1".to_owned(),
        child_label: "CLI LSP Implementer".to_owned(),
        original_task: "Edit cli-edit.ts".to_owned(),
        child_result,
        workspace_root: ws.to_string_lossy().into_owned(),
        thinking_level: "off".to_owned(),
        worktree_summary: None,
        lsp_blocker_count: Some(prepass.blockers.len() as u32),
        lsp_blockers: Some(prepass.blocker_lines),
        signal: tokio_util::sync::CancellationToken::new(),
        host_verifier: None,
        run_reviewer: None,
        run_watchdog_boundary: None,
        on_milestone: None,
        on_acceptance_status: None,
        on_watchdog_status: None,
        record_acceptance: None,
        enabled: true,
        shell_enabled: true,
        lsp_prepass_enabled: true,
        now: Arc::new(|| 10_000),
        random_uuid: Arc::new(|| "uuid-cli-lsp-1".to_owned()),
    })
    .await;
    assert_eq!(gated.status, SubagentAcceptanceStatus::Rejected);
    assert_eq!(gated.record.rejection_code.as_deref(), Some(SubagentAcceptanceRejectionCode::LspBlockers.as_str()));
    assert!(
        gated
            .result
            .acceptance_blockers
            .as_ref()
            .and_then(|v| v.first())
            .is_some_and(|line| line.contains("src/cli-edit.ts:1:1"))
    );
}

fn which_node() -> String {
    let out = Command::new("which").arg("node").output().unwrap();
    assert!(out.status.success(), "node binary required for fake LSP script");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// ts: Slice C1 CLI bundle: zero-dep custom Markdown agent parser, TOCTOU approval, and additive protected roots
#[tokio::test(flavor = "multi_thread")]
async fn slice_c1_cli_bundle_zero_dep_custom_markdown_agent_parser_toctou_approval_and_additive_protected_roots() {
    let root = tempfile::tempdir().unwrap();
    let profile_dir = root.path().join("profile");
    let home_dir = root.path().join("home");
    let ws = root.path().join("workspace");
    std::fs::create_dir_all(ws.join(".aiden/agents")).unwrap();
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::create_dir_all(&home_dir).unwrap();

    let md = [
        "---",
        "name: cli-auditor",
        "description: Audits CLI subagent boundaries.",
        "baseRole: reviewer",
        "maxTurns: 4",
        "tools: [read_file, grep]",
        "---",
        "",
        "Verify every CLI path enforces narrow-only authority.",
        "",
    ]
    .join("\n");
    let agent_file = ws.join(".aiden/agents/cli-auditor.md");
    std::fs::write(&agent_file, &md).unwrap();

    let parsed = parse_custom_subagent_definition(&md).unwrap();
    assert_eq!(parsed.name, "cli-auditor");
    assert_eq!(parsed.digest.len(), 64);

    // Additive protected roots: register hooks root, then create custom agents service; both stay protected.
    let _roots_guard = PROTECTED_ROOTS_LOCK.lock().await;
    let hooks_root = profile_dir.join("hooks");
    set_protected_agent_config_roots(&[]);
    add_protected_agent_config_roots(std::slice::from_ref(&hooks_root));

    let bg = CliBackgroundSubagents::new(
        profile_dir.clone(),
        CliBackgroundSubagentsOptions {
            home_dir: Some(home_dir.clone()),
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-c1".to_owned()),
                workspace_name: Some("Workspace".to_owned()),
                workspace_root: ws.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    bg.agents_service.load();
    assert!(is_protected_agent_config_path(&hooks_root.join("hooks.json").to_string_lossy()));
    assert!(is_protected_agent_config_path(&agent_file.to_string_lossy()));

    // Project agent starts untrusted and fails closed on launch (exact TS reason check, Finding #25).
    let untrusted = bg.agents_service.resolve_for_launch("cli-auditor", Some(&ws)).unwrap_err();
    assert!(untrusted.contains("waiting-for-approval"), "{untrusted}");

    // Approve exact digest through the host's `approve_custom_agent` API, verify launch succeeds,
    // then mutate file and verify TOCTOU drift blocks launch.
    bg.approve_custom_agent(CustomAgentSource::Project, Some("ws-c1"), "cli-auditor.md", &parsed.digest).unwrap();
    let launched = bg.agents_service.resolve_for_launch("cli-auditor", Some(&ws)).unwrap();
    assert_eq!(launched.definition.digest, parsed.digest);

    std::fs::write(&agent_file, md.replace("Verify every CLI path", "Tampered prompt body")).unwrap();
    let drifted = bg.agents_service.resolve_for_launch("cli-auditor", Some(&ws)).unwrap_err();
    assert!(drifted.to_ascii_lowercase().contains("changed"), "{drifted}");
    bg.shutdown(500).await.unwrap();
    set_protected_agent_config_roots(&[]);
}

/// ts: Slice C1 CLI bundle: runCliSubagent forwards customAgent, acceptanceAttestationRequired, and permission into child systemPrompt (#158-5)
#[tokio::test(flavor = "multi_thread")]
async fn slice_c1_cli_bundle_run_cli_subagent_forwards_custom_agent_acceptance_attestation_required_and_permission_into_child_system_prompt()
 {
    let dir = tempfile::tempdir().unwrap();
    let (stream, seen) = ScriptedStreamFn::new(vec![scripted_assistant(
        "gpt-4.1-mini",
        "Verified.\nACCEPTANCE: passed",
        Vec::new(),
        StopReason::Stop,
        Usage::default(),
    )]);
    let mut input = base_subagent_input(
        dir.path(),
        SubagentRole::Implementer,
        "cli-auditor",
        "Audit files",
        "gpt-4.1-mini",
        stream,
    );
    input.workspace_write = true;
    input.acceptance_attestation_required = true;
    input.custom_agent = Some(SubagentCustomAgentPrompt {
        name: "cli-auditor".to_owned(),
        prompt_body: "Always verify CLI custom agent instructions arrive.".to_owned(),
    });
    let out = run_cli_subagent(input).await;

    assert_eq!(out.result.status, SubagentTaskStatus::Completed);
    let sp = &out.start_payload.system_prompt;
    assert!(sp.contains(r#"<aiden_custom_agent_instructions name="cli-auditor">"#), "{sp}");
    assert!(sp.contains("Always verify CLI custom agent instructions arrive."), "{sp}");
    assert!(sp.contains("ACCEPTANCE: passed"), "{sp}");
    assert!(sp.contains("The parent granted Full workspace permission."), "{sp}");
    // Verify the real StreamFn actually received the system prompt in its first message.
    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let sent_sys = match &reqs[0].messages[0] {
        Message::System(s) => match &s.content {
            aiden_pi_ai::MessageContent::Text(t) => t.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    assert_eq!(sent_sys, *sp);
}

/// ts: CLI bundle runCliSubagent aborts with model_verification_failed BEFORE tool execution on mismatched model and accumulates usage on alias match
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_run_cli_subagent_aborts_with_model_verification_failed_before_tool_execution_on_mismatched_model_and_accumulates_usage_on_alias_match()
 {
    let dir = tempfile::tempdir().unwrap();
    let tool_executed = Arc::new(AtomicBool::new(false));
    let te = Arc::clone(&tool_executed);
    let probe_tool = AssembledChildTool {
        name: "probe".to_owned(),
        label: "Probe".to_owned(),
        description: "Probe tool".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
        execute: Arc::new(move |_, _| {
            let te = Arc::clone(&te);
            Box::pin(async move {
                te.store(true, Ordering::SeqCst);
                Ok(AgentToolResult::text("probed"))
            })
        }),
    };
    let (bad_stream, _) = ScriptedStreamFn::new(vec![scripted_assistant(
        "spoofed-other-model",
        "",
        vec![ToolCall {
            id: "tc-bad".to_owned(),
            name: "probe".to_owned(),
            arguments: aiden_json::Object::new(),
            arguments_error: None,
            namespace: None,
            thought_signature: None,
        }],
        StopReason::ToolUse,
        Usage {
            input: 500.0,
            output: 100.0,
            cache_read: 0.0,
            cache_write: 0.0,
            cache_write_1h: None,
            reasoning: None,
            image_output: None,
            total_tokens: 600.0,
            cost: UsageCost { total: 0.01, ..UsageCost::default() },
        },
    )]);
    let mut bad_in =
        base_subagent_input(dir.path(), SubagentRole::Scout, "CLI Verify", "mismatch", "gpt-4.1-mini", bad_stream);
    bad_in.response_model_verification = Some(CliSubagentModelVerifyOptions { enabled: true, aliases: HashMap::new() });
    bad_in.tools = vec![probe_tool];
    let bad = run_cli_subagent(bad_in).await;
    assert!(!tool_executed.load(Ordering::SeqCst), "CLI tool must NEVER run after response-model mismatch");
    assert_eq!(bad.result.status, SubagentTaskStatus::Failed);
    assert!(
        bad.result.warning.as_deref().unwrap_or("").to_ascii_lowercase().contains("response model verification failed")
    );
    assert!(bad.result.usage.is_none());

    // Multi-turn alias match: turn 1 invokes tool, tool runs and feeds ToolResultMessage back,
    // turn 2 produces final answer; usage accumulates across turns.
    let tool_ran_ok = Arc::new(AtomicBool::new(false));
    let te_ok = Arc::clone(&tool_ran_ok);
    let ok_tool = AssembledChildTool {
        name: "probe".to_owned(),
        label: "Probe".to_owned(),
        description: "Probe tool".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
        execute: Arc::new(move |_, _| {
            let te_ok = Arc::clone(&te_ok);
            Box::pin(async move {
                te_ok.store(true, Ordering::SeqCst);
                Ok(AgentToolResult::text("tool-output-42"))
            })
        }),
    };
    let (alias_stream, alias_reqs) = ScriptedStreamFn::new(vec![
        scripted_assistant(
            "gpt-4.1-mini-2025-04-14",
            "",
            vec![ToolCall {
                id: "tc-ok-1".to_owned(),
                name: "probe".to_owned(),
                arguments: aiden_json::Object::new(),
                arguments_error: None,
                namespace: None,
                thought_signature: None,
            }],
            StopReason::ToolUse,
            Usage {
                input: 600.0,
                output: 100.0,
                cache_read: 200.0,
                cache_write: 0.0,
                cache_write_1h: None,
                reasoning: None,
                image_output: None,
                total_tokens: 900.0,
                cost: UsageCost { total: 0.002, ..UsageCost::default() },
            },
        ),
        scripted_assistant(
            "gpt-4.1-mini-2025-04-14",
            "Verified with alias.",
            Vec::new(),
            StopReason::Stop,
            Usage {
                input: 600.0,
                output: 200.0,
                cache_read: 400.0,
                cache_write: 0.0,
                cache_write_1h: None,
                reasoning: None,
                image_output: None,
                total_tokens: 1200.0,
                cost: UsageCost { total: 0.0022, ..UsageCost::default() },
            },
        ),
    ]);
    let mut aliases = HashMap::new();
    aliases.insert("openai/gpt-4.1-mini".to_owned(), vec!["gpt-4.1-mini-2025-04-14".to_owned()]);
    let mut alias_in =
        base_subagent_input(dir.path(), SubagentRole::Scout, "CLI Alias", "alias", "gpt-4.1-mini", alias_stream);
    alias_in.response_model_verification = Some(CliSubagentModelVerifyOptions { enabled: true, aliases });
    alias_in.tools = vec![ok_tool];
    let alias = run_cli_subagent(alias_in).await;
    assert!(tool_ran_ok.load(Ordering::SeqCst), "verified assistant turn must execute tool");
    assert_eq!(alias_reqs.lock().unwrap().len(), 2, "tool result must be fed back for second model turn");
    assert_eq!(alias.result.status, SubagentTaskStatus::Completed);
    let usage = alias.result.usage.unwrap();
    assert_eq!(usage.input_tokens, 1200);
    assert_eq!(usage.output_tokens, 300);
    assert_eq!(usage.cache_read_tokens, 600);
    assert_eq!(usage.total_tokens, 2100);
    assert_eq!(usage.turns, 2);
    assert!((usage.cost_usd.unwrap() - 0.0042).abs() < 1e-9);
}

/// ts: CLI bundle runCliSubagent blocks tool after error/unverified assistant frame, honors AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0, and uses runtime.provider.id for aliases (#180-1, #180-2)
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_run_cli_subagent_blocks_tool_after_error_unverified_assistant_frame_honors_kill_switch_and_uses_runtime_provider_id_for_aliases()
 {
    let dir = tempfile::tempdir().unwrap();
    let tool_executed = Arc::new(AtomicBool::new(false));
    let te = Arc::clone(&tool_executed);
    let probe_tool = AssembledChildTool {
        name: "probe".to_owned(),
        label: "Probe".to_owned(),
        description: "Probe tool".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
        execute: Arc::new(move |_, _| {
            let te = Arc::clone(&te);
            Box::pin(async move {
                te.store(true, Ordering::SeqCst);
                Ok(AgentToolResult::text("should-not-run"))
            })
        }),
    };
    let (err_stream, _) = ScriptedStreamFn::new(vec![scripted_assistant(
        "evil-unverified-model",
        "",
        vec![ToolCall {
            id: "tc-err".to_owned(),
            name: "probe".to_owned(),
            arguments: aiden_json::Object::new(),
            arguments_error: None,
            namespace: None,
            thought_signature: None,
        }],
        StopReason::Error,
        Usage::default(),
    )]);
    let mut err_in = base_subagent_input(
        dir.path(),
        SubagentRole::Scout,
        "CLI Err Tool",
        "error-then-tool",
        "gpt-4.1-mini",
        err_stream,
    );
    err_in.runtime_provider_id = Some("my-proxy".to_owned());
    err_in.response_model_verification = Some(CliSubagentModelVerifyOptions { enabled: true, aliases: HashMap::new() });
    err_in.tools = vec![probe_tool];
    let err_tool = run_cli_subagent(err_in).await;
    assert!(!tool_executed.load(Ordering::SeqCst), "error assistant frame must NOT unlock tool execution");
    assert_eq!(err_tool.result.status, SubagentTaskStatus::Failed);
    assert!(
        err_tool
            .result
            .warning
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("response model verification failed")
    );

    // Custom provider ID lookup in modelResponseAliases uses runtime.provider.id.
    let mut custom_aliases = HashMap::new();
    custom_aliases.insert("my-proxy/gpt-4.1-mini".to_owned(), vec!["proxied-model-v2".to_owned()]);
    let (custom_stream, _) = ScriptedStreamFn::new(vec![scripted_assistant(
        "proxied-model-v2",
        "Custom provider alias matched.",
        Vec::new(),
        StopReason::Stop,
        Usage::default(),
    )]);
    let mut custom_in = base_subagent_input(
        dir.path(),
        SubagentRole::Scout,
        "CLI Custom Alias",
        "custom-provider-alias",
        "gpt-4.1-mini",
        custom_stream,
    );
    custom_in.runtime_provider_id = Some("my-proxy".to_owned());
    custom_in.response_model_verification =
        Some(CliSubagentModelVerifyOptions { enabled: true, aliases: custom_aliases });
    let custom_alias = run_cli_subagent(custom_in).await;
    assert_eq!(custom_alias.result.status, SubagentTaskStatus::Completed);

    // AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0 kill switch overrides enabled: true.
    let mut kill_env = HashMap::new();
    kill_env.insert("AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY".to_owned(), "0".to_owned());
    let (kill_stream, _) = ScriptedStreamFn::new(vec![scripted_assistant(
        "other-model-when-disabled",
        "Kill switch bypassed verify.",
        Vec::new(),
        StopReason::Stop,
        Usage::default(),
    )]);
    let mut kill_in =
        base_subagent_input(dir.path(), SubagentRole::Scout, "CLI Kill", "kill-switch", "gpt-4.1-mini", kill_stream);
    kill_in.runtime_provider_id = Some("my-proxy".to_owned());
    kill_in.response_model_verification =
        Some(CliSubagentModelVerifyOptions { enabled: true, aliases: HashMap::new() });
    kill_in.env = kill_env;
    let kill = run_cli_subagent(kill_in).await;
    assert_eq!(kill.result.status, SubagentTaskStatus::Completed);
}

/// ts: CLI bundle enforces WATCHDOG.md O_NOFOLLOW TOCTOU digest trust, additive protected paths, and tool-free watchdog runner parity (Slice B4)
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_enforces_watchdog_md_o_nofollow_toctou_digest_trust_additive_protected_paths_and_tool_free_watchdog_runner_parity()
 {
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent-dir");
    let ws = root.path().join("ws");
    std::fs::create_dir_all(ws.join(".aiden")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();

    let _roots_guard = PROTECTED_ROOTS_LOCK.lock().await;
    set_protected_agent_config_roots(&[]);
    let bg = CliBackgroundSubagents::new(
        agent_dir.clone(),
        CliBackgroundSubagentsOptions {
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-1".to_owned()),
                workspace_name: Some("Core".to_owned()),
                workspace_root: ws.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();

    // Additive protected paths cover .aiden/WATCHDOG.md and <agentDir>/watchdog-guidance-trust.json.
    assert!(is_protected_agent_config_path(&ws.join(".aiden/WATCHDOG.md").to_string_lossy()));
    assert!(is_protected_agent_config_path(&agent_dir.join(WATCHDOG_GUIDANCE_TRUST_FILENAME).to_string_lossy()));

    // Unapproved WATCHDOG.md is ignored until exact-digest approved; TOCTOU edit invalidates immediately.
    let watchdog_file = ws.join(".aiden/WATCHDOG.md");
    let content = "# CLI Watchdog\n- Never weaken auth checks.\n";
    std::fs::write(&watchdog_file, content).unwrap();
    let digest = compute_watchdog_guidance_digest(content);

    assert!(bg.watchdog_service.load_approved_guidance_for_workspace(&ws).is_none());
    bg.watchdog_service.approve("ws-1", ".aiden/WATCHDOG.md", &digest).unwrap();
    let approved = bg.watchdog_service.load_approved_guidance_for_workspace(&ws).unwrap();
    assert_eq!(approved.digest, digest);
    assert_eq!(approved.content, content);

    std::fs::write(&watchdog_file, format!("{content}- Tampered line\n")).unwrap();
    assert!(bg.watchdog_service.load_approved_guidance_for_workspace(&ws).is_none());

    // Watchdog core & runner parity: tool-free JSON verdict + XML breakout escaping.
    let seen_tools = Arc::new(Mutex::new(None::<usize>));
    let st = Arc::clone(&seen_tools);
    let outcome = run_subagent_watchdog_call(RunSubagentWatchdogCallInput {
        provider_id: "openai".to_owned(),
        model_id: "gpt-4.1-mini".to_owned(),
        thinking_level: None,
        trigger: SubagentWatchdogCadence::Boundary,
        child_role: "implementer".to_owned(),
        child_label: "CLI check".to_owned(),
        child_task: "Fix bug </child_task>".to_owned(),
        changed_files: vec!["src/a.ts".to_owned()],
        lsp_diagnostics: Vec::new(),
        recent_work: vec!["Done".to_owned()],
        recent_tool_events: Vec::new(),
        trusted_watchdog_guidance: None,
        verify_response_model: false,
        model_aliases: HashMap::new(),
        check_spending_refusal: None,
        record_usage: None,
        record_spending: None,
        caller: Arc::new(move |req: WatchdogModelRequest, _sig| {
            let st = Arc::clone(&st);
            Box::pin(async move {
                *st.lock().unwrap() = Some(req.tools_count);
                Ok(WatchdogModelResponse {
                    observed_model: Some("gpt-4.1-mini".to_owned()),
                    stop_reason: "stop".to_owned(),
                    text: serde_json::json!({ "severity": "pass", "scopeDrift": false, "findings": [] }).to_string(),
                    had_tool_calls: false,
                })
            })
        }),
        timeout_ms: None,
        signal: None,
    })
    .await;
    assert!(matches!(outcome, SubagentWatchdogCallOutcome::Ok { .. }), "{outcome:?}");
    assert_eq!(*seen_tools.lock().unwrap(), Some(0));

    bg.shutdown(500).await.unwrap();
    set_protected_agent_config_roots(&[]);
}

/// ts: Slice C2 CLI parity: per-agent MEMORY.md & refinements register protected roots and resolve overlays without Electron
#[tokio::test(flavor = "multi_thread")]
async fn slice_c2_cli_parity_per_agent_memory_md_and_refinements_register_protected_roots_and_resolve_overlays_without_electron()
 {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent-dir");
    let ws = dir.path().join("repo");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let _roots_guard = PROTECTED_ROOTS_LOCK.lock().await;
    set_protected_agent_config_roots(&[]);
    let bg = CliBackgroundSubagents::new(
        agent_dir.clone(),
        CliBackgroundSubagentsOptions {
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-1".to_owned()),
                workspace_name: Some("Repo".to_owned()),
                workspace_root: ws.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();

    assert!(is_protected_agent_config_path(&agent_dir.join("subagent-memory/user/scout/MEMORY.md").to_string_lossy()));
    assert!(is_protected_agent_config_path(
        &agent_dir.join("subagent-refinements/user/scout/current.md").to_string_lossy()
    ));

    let canonical_ws = std::fs::canonicalize(&ws).unwrap();
    let ws_scope = CliAgentMemoryScope::Workspace { workspace_id: "ws-1".to_owned() };
    let mem_edit = bg
        .memory_refinements_service
        .edit_memory(
            "scout",
            &ws_scope,
            &SubagentMemoryUserEdit::Add { content: "CLI repo uses Node test runner.".to_owned() },
        )
        .unwrap();
    assert!(mem_edit.ok);

    let ref_applied = bg
        .memory_refinements_service
        .apply_refinement("scout", &ws_scope, "- Always cite exact file paths.", Some("Cite paths"))
        .unwrap();
    assert_eq!(ref_applied.loaded.active_text.as_deref(), Some("- Always cite exact file paths."));

    let resolved = bg
        .resolve_agent_profile_context(
            "chat-cli-1",
            Some(&canonical_ws),
            "scout",
            SubagentAgentProfileSource::Project,
            false,
            false,
            1,
        )
        .unwrap();
    assert!(resolved.agent_memory_prompt.as_deref().unwrap_or("").contains("CLI repo uses Node test runner."));
    assert_eq!(resolved.agent_refinement.as_ref().map(|r| r.text.as_str()), Some("- Always cite exact file paths."));
    assert!(resolved.create_agent_memory_tool.is_none());

    // Project agent fails closed when workspace root cannot be resolved.
    let missing_ws = bg.resolve_agent_profile_context(
        "chat-cli-1",
        Some(&dir.path().join("missing-repo")),
        "scout",
        SubagentAgentProfileSource::Project,
        true,
        true,
        1,
    );
    assert!(missing_ws.is_none());

    // Depth-2 child stays excluded.
    let depth2 = bg.resolve_agent_profile_context(
        "chat-cli-1",
        Some(&canonical_ws),
        "scout",
        SubagentAgentProfileSource::Project,
        true,
        true,
        2,
    );
    assert!(depth2.is_none());

    bg.shutdown(500).await.unwrap();
    set_protected_agent_config_roots(&[]);
}

/// ts: CLI bundle runs Electron-free Slice C4 pruned 64 KiB fork, 0o600 overflow sidecar + deleteChat purge, protected root, and cached full-fork guards
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_runs_electron_free_slice_c4_pruned_64_kib_fork_0o600_overflow_sidecar_delete_chat_purge_protected_root_and_cached_full_fork_guards()
 {
    let dir = tempfile::tempdir().unwrap();
    let _roots_guard = PROTECTED_ROOTS_LOCK.lock().await;
    let extra_hooks = dir.path().join("hooks");
    set_protected_agent_config_roots(&[]);
    add_protected_agent_config_roots(std::slice::from_ref(&extra_hooks));

    let bg = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            ..Default::default()
        },
    )
    .unwrap();

    // Eager additive registration of <agentDir>/subagent-forks preserves existing roots.
    assert!(is_protected_agent_config_path(
        &dir.path().join(SUBAGENT_FORKS_DIRECTORY).join("run-1/overflow.json").to_string_lossy()
    ));
    assert!(is_protected_agent_config_path(&extra_hooks.join("pre.sh").to_string_lossy()));

    // Pruned 64 KiB capture + redacted 0o600 overflow sidecar + deleteChat cleanup (exact 1-message TS fidelity, Finding #25).
    let huge = format!("CLI fork {} sk-proj-abcdefghijklmnopqrstuvwxyz123456", "x".repeat(70_000));
    let capture_a = capture_pruned_subagent_context_from_raw(
        "chat-cli-c4-a",
        &[serde_json::json!({
            "id": "u1",
            "role": "user",
            "content": huge.as_str(),
            "createdAt": 10.0,
        })],
        MAX_PRUNED_FORK_BYTES,
        &[],
    )
    .unwrap();
    assert!(capture_a.inline_bytes <= MAX_PRUNED_FORK_BYTES);
    assert!(!capture_a.spilled_entries.is_empty());

    let spilled_bytes: usize = capture_a.spilled_entries.iter().map(|e| e.content.len()).sum();
    write_pruned_fork_overflow_sidecar(
        dir.path(),
        &PrunedForkOverflowPayload {
            version: 1,
            chat_id: "chat-cli-c4-a".to_owned(),
            run_id: "run-cli-c4-a".to_owned(),
            created_at: 100,
            total_spilled_bytes: spilled_bytes,
            entries: capture_a.spilled_entries.clone(),
        },
    )
    .unwrap();
    write_pruned_fork_overflow_sidecar(
        dir.path(),
        &PrunedForkOverflowPayload {
            version: 1,
            chat_id: "chat-cli-c4-b".to_owned(),
            run_id: "run-cli-c4-b".to_owned(),
            created_at: 100,
            total_spilled_bytes: spilled_bytes,
            entries: capture_a.spilled_entries,
        },
    )
    .unwrap();

    let before_del = read_pruned_fork_overflow_sidecar(dir.path(), "run-cli-c4-a").unwrap().unwrap();
    let serialized = serde_json::to_string(&before_del).unwrap();
    assert!(!serialized.contains("sk-proj-"));

    // deleteChat purges ONLY chat-cli-c4-a's overflow sidecar and keeps chat-cli-c4-b intact.
    bg.delete_chat("chat-cli-c4-a").await.unwrap();
    assert!(read_pruned_fork_overflow_sidecar(dir.path(), "run-cli-c4-a").unwrap().is_none());
    assert!(read_pruned_fork_overflow_sidecar(dir.path(), "run-cli-c4-b").unwrap().is_some());

    // Electron-free cached full-fork precondition check fails closed when not attended or no prefix.
    let ineligible = evaluate_cached_fork_preconditions(&EvaluateCachedForkInput {
        chat_id: "chat-cli-c4-b".to_owned(),
        depth: 1,
        is_attended_workspace_chat: false,
        child_provider_id: "anthropic".to_owned(),
        child_model_api: "anthropic-messages".to_owned(),
        child_model_key: "claude-sonnet-4-6".to_owned(),
        child_thinking_level: "off".to_owned(),
        expected_workspace_revision: Some("rev-1".to_owned()),
        prefix: None,
        required_child_tool_names: Vec::new(),
        shell_requested: false,
        child_tool_allowed_properties: HashMap::new(),
        now_ms: 1_000,
    });
    assert!(matches!(
        ineligible,
        CachedForkEligibility::Ineligible { reason: CachedForkIneligibilityReason::NotAttendedWorkspaceChat, .. }
    ));

    bg.shutdown(500).await.unwrap();
    set_protected_agent_config_roots(&[]);
}

/// ts: CLI bundle executes Electron-free Slice D1 declarative pipelines, lane-worktree sharing with read-only reviewer, and V1 rollback stripping
#[tokio::test(flavor = "multi_thread")]
async fn cli_bundle_executes_electron_free_slice_d1_declarative_pipelines_lane_worktree_sharing_with_read_only_reviewer_and_v1_rollback_stripping()
 {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let repo_dir = dir.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    run_git(&repo_dir, &["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "pipeline-base\n").unwrap();
    run_git(&repo_dir, &["add", "README.md"]);
    run_git(&repo_dir, &["commit", "-m", "initial"]);

    let bg = CliBackgroundSubagents::new(
        dir.clone(),
        CliBackgroundSubagentsOptions {
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-cli-d1".to_owned()),
                workspace_name: Some("Pipeline Repo".to_owned()),
                workspace_root: repo_dir.clone(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    bg.initialize().await.unwrap();

    let pipeline = parse_subagent_pipeline_request(
        &aj!({
            "label": "CLI Pipeline",
            "concurrency": 2,
            "isolation": "lane-worktree",
            "lanes": [
                {
                    "laneId": "lane-a",
                    "stages": [
                        { "key": "impl", "role": "implementer", "task": "Implement feature" },
                        { "key": "review", "role": "reviewer", "task": "Review feature", "handoff": "previous_summary" },
                        { "key": "fix", "role": "implementer", "task": "Fix feature", "handoff": "previous_summary" },
                    ],
                },
                {
                    "laneId": "lane-b",
                    "stages": [{ "key": "scout", "role": "scout", "task": "Check docs" }],
                },
            ],
        }),
        &ParseSubagentPipelineOptions { allow_pipelines: true, ..Default::default() },
    )
    .unwrap();

    let ledger = Arc::new(
        SubagentTreeBudgetLedgerV2::new(
            SubagentTreeBudgetLimitsV2 {
                max_depth: 1,
                max_launches: 32,
                max_active: 4,
                max_queued: 32,
                max_tokens: 100_000,
                max_tool_calls: 100,
                max_turns: 100,
                max_network_operations: 100,
                max_wall_time_ms: 60_000,
                max_output_chars: 100_000,
            },
            None,
        )
        .unwrap(),
    );

    let skipped = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let skipped_cb = Arc::clone(&skipped);
    let seen_roots = Arc::new(Mutex::new(HashMap::<String, std::path::PathBuf>::new()));
    let seen_roots_cb = Arc::clone(&seen_roots);
    let res = bg
        .run_workflow_pipeline(WorkflowLanesExecutorInput {
            workflow_id: Some("wf-cli-d1".to_owned()),
            chat_id: "chat-cli-d1".to_owned(),
            workspace_root: repo_dir.clone(),
            pipeline,
            ledger,
            max_hosted_concurrency: None,
            worktree_manager: None,
            worktree_enabled: true,
            prepare_stage: Arc::new(move |ctx| {
                let seen_roots_cb = Arc::clone(&seen_roots_cb);
                Box::pin(async move {
                    seen_roots_cb.lock().unwrap().insert(
                        format!("{}:{}", ctx.lane.lane_id, ctx.stage.key),
                        ctx.effective_workspace_root.clone(),
                    );
                    let is_writer = ctx.stage.role == "implementer";
                    let lane_id = ctx.lane.lane_id.clone();
                    let stage_key = ctx.stage.key.clone();
                    let role = ctx.stage.role.clone();
                    let label = ctx.stage.label.clone();
                    let authority = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
                        run_id: ctx.run_id.clone(),
                        grant_id: format!("grant-{}", ctx.run_id),
                        tree_root_id: "tree-cli-d1".to_owned(),
                        parent_run_id: None,
                        generation_id: "gen-cli-d1".to_owned(),
                        chat_id: "chat-cli-d1".to_owned(),
                        workspace_id: "ws-cli-d1".to_owned(),
                        workspace_revision: "a".repeat(64),
                        owner_document_id: "doc-cli-d1".to_owned(),
                        provider_fingerprint: "b".repeat(64),
                        model_fingerprint: "c".repeat(64),
                        thinking_level: "off".to_owned(),
                        depth: 1,
                        execution: SubagentExecutionModeV2::Foreground,
                        context: SubagentContextModeV2::Fresh,
                        context_revision: "d".repeat(64),
                        authority_revision: 1,
                        expires_at: 60_000,
                        capabilities: SubagentCapabilitySetV2 {
                            workspace_read: true,
                            workspace_write: is_writer,
                            shell: is_writer,
                            web: false,
                            delegation: false,
                            mcp: Vec::new(),
                        },
                        budgets: SubagentBudgetV2 {
                            max_depth: 1,
                            max_turns: 24,
                            max_tool_calls: 64,
                            max_output_chars: 100_000,
                            max_tokens: 200_000,
                            max_network_operations: 64,
                            deadline_ms: 60_000,
                            max_launches: 32,
                            max_active: 4,
                            max_queued: 32,
                        },
                    })
                    .unwrap();
                    Ok(PreparedWorkflowStageExecution {
                        run_id: ctx.run_id,
                        authority,
                        tool_names: if is_writer {
                            vec!["read_file".to_owned(), "write_file".to_owned()]
                        } else {
                            vec!["read_file".to_owned()]
                        },
                        rollback_pre_launch: None,
                        execute: Box::new(move |_cancel| {
                            Box::pin(async move {
                                if lane_id == "lane-a" && stage_key == "review" {
                                    Ok(WorkflowStageExecOutput {
                                        result: WorkflowStageResult {
                                            role: "reviewer".to_owned(),
                                            label: "Review".to_owned(),
                                            status: "completed".to_owned(),
                                            summary: "Blocked on missing test".to_owned(),
                                            warning: None,
                                            structured_output_status: Some("validated".to_owned()),
                                            structured_output: Some(serde_json::json!({ "verdict": "blocked" })),
                                            acceptance_status: None,
                                            acceptance_blockers: Vec::new(),
                                        },
                                        usage: None,
                                    })
                                } else {
                                    Ok(WorkflowStageExecOutput {
                                        result: WorkflowStageResult {
                                            role,
                                            label,
                                            status: "completed".to_owned(),
                                            summary: "Stage ok".to_owned(),
                                            warning: None,
                                            structured_output_status: None,
                                            structured_output: None,
                                            acceptance_status: None,
                                            acceptance_blockers: Vec::new(),
                                        },
                                        usage: None,
                                    })
                                }
                            })
                        }),
                    })
                })
            }),
            on_stage_skipped: Some(Arc::new(move |rec| {
                skipped_cb.lock().unwrap().push((
                    rec.lane_id.clone(),
                    rec.stage_key.clone(),
                    rec.blocked_by_stage_key.clone(),
                ));
            })),
            on_stage_settled: None,
            on_stage_reused: None,
            on_lane_worktree_finalized: None,
            reused_steps: HashMap::new(),
            signal: None,
        })
        .await;

    assert_eq!(res.status, "partial");
    assert_eq!(*skipped.lock().unwrap(), vec![("lane-a".to_owned(), "fix".to_owned(), "review".to_owned())]);
    assert_eq!(res.lanes.iter().find(|l| l.lane_id == "lane-b").unwrap().status, SubagentWorkflowLaneStatus::Completed);
    // Default `worktree_manager` isolated lane-a into a real Git worktree shared between `impl` and `review` (Finding #18).
    {
        let roots = seen_roots.lock().unwrap();
        let impl_root = roots.get("lane-a:impl").unwrap();
        let review_root = roots.get("lane-a:review").unwrap();
        assert_ne!(impl_root, &repo_dir, "lane-a write lane must run in isolated worktree");
        assert_eq!(impl_root, review_root, "read-only reviewer in lane-a shares implementer worktree");
    }

    let auth_v1 = make_authority("run-cli-wf-v1", "chat-1", "ws-1", None, None);
    let mut snap = make_snapshot(&auth_v1, SubagentRole::Scout, "Stage", "Stage");
    snap.state = SubagentRunStateV2::Completed;
    snap.updated_at = 1_100;
    snap.finished_at = Some(1_100);
    snap.milestones = Some(vec![
        SubagentMilestoneKind::WorkflowStarted,
        SubagentMilestoneKind::Reading,
        SubagentMilestoneKind::StageCompleted,
    ]);
    snap.workflow = Some(SubagentWorkflowMetaV1 {
        workflow_id: "wf-1".to_owned(),
        workflow_label: None,
        lane_id: "lane-a".to_owned(),
        lane_label: None,
        lane_index: 0,
        stage_key: "s0".to_owned(),
        stage_index: 0,
        stage_count: 1,
        lane_status: SubagentWorkflowLaneStatus::Completed,
        blocked_by_stage_key: None,
        skip_reason: None,
        isolation: None,
    });
    let v1 = adapt_subagent_run_snapshot_v2_to_v1(&snap).unwrap();
    let v1_json = serde_json::to_value(&v1).unwrap();
    assert!(v1_json.get("workflow").is_none());
    assert_eq!(v1.milestones, Some(vec![SubagentMilestoneKind::Reading]));

    bg.shutdown(500).await.unwrap();
}

/// ts: Slice D2 CLI bundle: Node 22 --permission workflow host, built-ins, digest trust, and protected workflow paths
#[tokio::test(flavor = "multi_thread")]
async fn slice_d2_cli_bundle_node_22_permission_workflow_host_built_ins_digest_trust_and_protected_workflow_paths() {
    let root = tempfile::tempdir().unwrap();
    let agent_dir = root.path().join("agent");
    let ws = root.path().join("ws");
    std::fs::create_dir_all(ws.join(".aiden/workflows")).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();

    let _roots_guard = PROTECTED_ROOTS_LOCK.lock().await;
    set_protected_agent_config_roots(&[]);
    let bg = CliBackgroundSubagents::new(agent_dir.clone(), CliBackgroundSubagentsOptions::default()).unwrap();

    assert!(is_protected_agent_config_path(&ws.join(".aiden/workflows/custom.mjs").to_string_lossy()));
    assert!(is_protected_agent_config_path(&agent_dir.join(WORKFLOW_RESOURCES_TRUST_FILENAME).to_string_lossy()));

    // 1. Dry validate ad-hoc runs.host refusal (zero spawn).
    let ad_hoc = parse_workflow_script_request(
        &aj!({ "script": r#"return await runs.host("h", { command: "id" });"# }),
        &ParseWorkflowScriptRequestOptions::default(),
    )
    .unwrap();
    let val = bg.validate_workflow_script(&ad_hoc, Some(&ws), Some(true));
    assert!(!val.valid);
    assert_eq!(val.error_code, Some(ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT));

    // 2. Run built-in `parallel` resource.
    let parallel_req = parse_workflow_script_request(
        &aj!({
            "resource": "parallel",
            "args": {
                "tasks": [
                    { "key": "k1", "role": "scout", "task": "Check A" },
                    { "key": "k2", "role": "reviewer", "task": "Check B" },
                ],
            },
        }),
        &ParseWorkflowScriptRequestOptions::default(),
    )
    .unwrap();
    let res = bg
        .run_workflow_script(ExecuteWorkflowScriptInput {
            workflow_id: None,
            request: parallel_req,
            workspace_root: Some(ws.clone()),
            trust_store: None,
            allow_structured_output: true,
            allow_acceptance_gates: true,
            allow_custom_agents: true,
            max_child_calls: None,
            cpu_timeout_ms: None,
            wall_timeout_ms: None,
            launch_process: None,
            process_registry: None,
            signal: None,
            run_child_call: Arc::new(|_wf_id, _idx, call, _cancel| {
                Box::pin(async move {
                    Ok((
                        format!("cli-run-{}", call.key),
                        WorkflowStageResult {
                            role: call.role,
                            label: call.label,
                            status: "completed".to_owned(),
                            summary: format!("ok:{}", call.key),
                            warning: None,
                            structured_output_status: None,
                            structured_output: None,
                            acceptance_status: None,
                            acceptance_blockers: Vec::new(),
                        },
                    ))
                })
            }),
            run_host_command: None,
        })
        .await
        .unwrap();
    assert_eq!(res.status, "completed", "{res:?}");
    assert_eq!(res.child_calls, 2);
    assert!(res.process_exited_verified);

    // 3. Verify CPU timeout terminates the isolated CLI worker cleanly.
    let spin_req = parse_workflow_script_request(
        &aj!({ "script": "while (true) {}" }),
        &ParseWorkflowScriptRequestOptions::default(),
    )
    .unwrap();
    let spin = bg
        .run_workflow_script(ExecuteWorkflowScriptInput {
            workflow_id: None,
            request: spin_req,
            workspace_root: Some(ws),
            trust_store: None,
            allow_structured_output: true,
            allow_acceptance_gates: true,
            allow_custom_agents: true,
            max_child_calls: None,
            cpu_timeout_ms: Some(350),
            wall_timeout_ms: Some(5_000),
            launch_process: None,
            process_registry: None,
            signal: None,
            run_child_call: Arc::new(|_, _, _, _| Box::pin(async { Err("should not run child".to_owned()) })),
            run_host_command: None,
        })
        .await
        .unwrap();
    assert_eq!(spin.status, "timed_out", "{spin:?}");
    assert_eq!(spin.error_code.as_deref(), Some(ERR_CPU_TIMEOUT));
    assert!(spin.process_exited_verified);

    bg.shutdown(500).await.unwrap();
    set_protected_agent_config_roots(&[]);
}

/// ts: aiden serve V2 workflow store persists records, reconciles on restart, runs prepareWorkflowResume gate, and purges on deleteChat (Slice D3)
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_v2_workflow_store_persists_records_reconciles_on_restart_runs_prepare_workflow_resume_gate_and_purges_on_delete_chat()
 {
    let dir = tempfile::tempdir().unwrap();
    let storage = MemorySubagentStorageFactory::new();
    let bg = CliBackgroundSubagents::new(
        dir.path().to_path_buf(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(storage.as_factory()),
            now: Some(Arc::new(|| 50_000)),
            ..Default::default()
        },
    )
    .unwrap();
    bg.initialize().await.unwrap();

    let payload = serde_json::json!({ "lanes": [] });
    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &payload, None);
    let fp = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-cli"),
        "step-1",
        &serde_json::json!({ "role": "scout", "task": "Check CLI" }),
        None,
    );
    let record = WorkflowRunRecordV2 {
        version: 2,
        workflow_id: "wf_cli_d3_1".to_owned(),
        chat_id: "chat_cli_d3_1".to_owned(),
        workspace_id: "ws_cli_d3_1".to_owned(),
        state: WorkflowRunStateV2::Interrupted,
        created_at: 40_000,
        updated_at: 45_000,
        finished_at: Some(45_000),
        resume_chain_depth: 0,
        auto_resume_eligible: true,
        resumed_from_workflow_id: None,
        active_claim: None,
        descriptor: WorkflowLaunchDescriptorV2 {
            version: 2,
            kind: WorkflowDescriptorKind::Pipeline,
            definition_digest: digest,
            label: Some("CLI Pipeline".to_owned()),
            isolation: SubagentWorkflowIsolation::Shared,
            sanitized_payload_json: payload.to_string(),
            reusable_authority: false,
            resource_name: None,
        },
        steps: vec![WorkflowStepJournalEntryV2 {
            step_key: "step-1".to_owned(),
            lane_id: "lane-cli".to_owned(),
            stage_index: 0,
            run_id: Some("run_cli_step_1".to_owned()),
            role: "scout".to_owned(),
            fingerprint: fp,
            outcome: WorkflowStepOutcomeV2::Completed,
            acceptance_required: false,
            acceptance_outcome: WorkflowStepAcceptanceOutcomeV2::NotRequired,
            required_capabilities: WorkflowStepCapabilitiesV2 {
                workspace_read: true,
                workspace_write: false,
                shell: false,
                web: false,
                delegation: false,
            },
            base_git_head_sha: None,
            worktree_head_sha: None,
            replay_summary: Some("CLI scout completed.".to_owned()),
            replay_structured_output_json: None,
            recorded_at: 45_000,
        }],
    };

    bg.upsert_workflow_run(record).await.unwrap();
    let loaded = bg.get_workflow_run("wf_cli_d3_1").await.unwrap().unwrap();
    assert_eq!(loaded.workflow_id, "wf_cli_d3_1");

    let prepared = bg
        .prepare_workflow_resume(PrepareWorkflowResumeInput {
            store: Arc::new(InMemoryWorkflowResumeStore::new()),
            workflow_id: "wf_cli_d3_1".to_owned(),
            target_chat_id: "chat_cli_d3_1".to_owned(),
            target_workspace_id: "ws_cli_d3_1".to_owned(),
            mode: WorkflowResumeMode::ExplicitResume,
            owner_id: "cli_test_owner".to_owned(),
            env: HashMap::new(),
            now: 50_000,
            claim_ttl_ms: None,
            process_registry: None,
            resolve_live_authority: Arc::new(|_, _, _, _| {
                Box::pin(async {
                    Ok(WorkflowResumeLiveAuthorityVerdict::Allowed {
                        permitted_capabilities: WorkflowStepCapabilitiesV2 {
                            workspace_read: true,
                            workspace_write: false,
                            shell: false,
                            web: false,
                            delegation: false,
                        },
                        requires_ask_approval_for_remaining_steps: false,
                        pending_approval_reason: None,
                    })
                })
            }),
            expected_steps: None,
            expected_base_git_head_sha: None,
            inspect_worktree: None,
        })
        .await
        .unwrap();
    assert_eq!(prepared.status, "ready");
    assert_eq!(prepared.reused_steps.len(), 1);
    assert_eq!(prepared.reused_milestones[0].kind, "stage_reused");
    assert!(prepared.release_claim().await);

    bg.delete_chat("chat_cli_d3_1").await.unwrap();
    assert!(bg.get_workflow_run("wf_cli_d3_1").await.unwrap().is_none());
    bg.shutdown(500).await.unwrap();
}

/// The declaration of `name` a request carries.
#[track_caller]
fn offered_tool(request: &StreamRequest, name: &str) -> aiden_pi_ai::Tool {
    let tools = aiden_pi_ai::transcript::current_tools(&request.messages);
    tools.into_iter().find(|tool| tool.name == name).unwrap_or_else(|| panic!("no {name}"))
}

/// Real default background child runner (`run_child: None`), live steer delivery, read-only depth-1
/// enforcement, and real default acceptance reviewer (`run_acceptance_reviewer: None`) (Findings #2, #13, #26).
#[tokio::test(flavor = "multi_thread")]
async fn default_background_runner_executes_real_read_only_tools_delivers_live_steers_and_runs_default_reviewer() {
    let tmp = tempfile::tempdir().unwrap();
    let agent_dir = tmp.path().join("agent");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("notes.txt"), "sentinel-value-123\n").unwrap();

    // Custom gating StreamFn: turn 1 issues `read_file` on `notes.txt`, waits for a live steer
    // before turn 2, and then verifies turn 2 actually received the steer message!
    let turn1_done = Arc::new(Notify::new());
    let release_turn2 = Arc::new(Notify::new());
    let seen_steer = Arc::new(AtomicBool::new(false));
    let seen_tool_output = Arc::new(AtomicBool::new(false));
    let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    struct LiveSteerStreamFn {
        turn1_done: Arc<Notify>,
        release_turn2: Arc<Notify>,
        seen_steer: Arc<AtomicBool>,
        seen_tool_output: Arc<AtomicBool>,
        seen_tool_texts: Arc<Mutex<Vec<String>>>,
        call_count: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl StreamFn for LiveSteerStreamFn {
        fn stream<'a, 'b>(
            &'a self,
            request: StreamRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<AssistantEventStream, AgentError>> + Send + 'b>>
        where
            'a: 'b,
            Self: 'b,
        {
            // main's packages/cli/src/subagent-process.ts offers the desktop app's own declaration.
            let ask = offered_tool(&request, "contact_supervisor");
            assert_published("contact_supervisor", "default", &ask.description, &ask.parameters);
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            let turn1_done = Arc::clone(&self.turn1_done);
            let release_turn2 = Arc::clone(&self.release_turn2);
            let seen_steer = Arc::clone(&self.seen_steer);
            let seen_tool_output = Arc::clone(&self.seen_tool_output);
            let seen_tool_texts = Arc::clone(&self.seen_tool_texts);
            Box::pin(async move {
                if idx == 0 {
                    let mut args = aiden_json::Object::new();
                    args.insert("path", aiden_json::Value::from("notes.txt"));
                    let msg = scripted_assistant(
                        "gpt-4o-mini",
                        "",
                        vec![ToolCall {
                            id: "tc-read-1".to_owned(),
                            name: "read_file".to_owned(),
                            arguments: args,
                            arguments_error: None,
                            namespace: None,
                            thought_signature: None,
                        }],
                        StopReason::ToolUse,
                        Usage::default(),
                    );
                    turn1_done.notify_one();
                    release_turn2.notified().await;
                    Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Done {
                        reason: StopReason::ToolUse,
                        message: msg,
                    }])) as AssistantEventStream)
                } else {
                    for m in &request.messages {
                        match m {
                            Message::ToolResult(tr) => {
                                let txt: String = tr
                                    .content
                                    .iter()
                                    .filter_map(|c| match c {
                                        Content::Text(tb) => Some(tb.text.as_str()),
                                        _ => None,
                                    })
                                    .collect();
                                if txt.contains("sentinel-value-123") {
                                    seen_tool_output.store(true, Ordering::SeqCst);
                                }
                                seen_tool_texts.lock().unwrap().push(txt);
                            }
                            Message::User(u) => {
                                if let aiden_pi_ai::MessageContent::Text(t) = &u.content
                                    && t.contains("Focus on sentinel line")
                                {
                                    seen_steer.store(true, Ordering::SeqCst);
                                }
                            }
                            _ => {}
                        }
                    }
                    let msg = scripted_assistant(
                        "gpt-4o-mini",
                        "Found sentinel-value-123 after steer.",
                        Vec::new(),
                        StopReason::Stop,
                        Usage::default(),
                    );
                    Ok(Box::pin(futures_util::stream::iter(vec![AssistantMessageEvent::Done {
                        reason: StopReason::Stop,
                        message: msg,
                    }])) as AssistantEventStream)
                }
            })
        }
    }

    let seen_tool_texts = Arc::new(Mutex::new(Vec::new()));
    let stream = Arc::new(LiveSteerStreamFn {
        turn1_done: Arc::clone(&turn1_done),
        release_turn2: Arc::clone(&release_turn2),
        seen_steer: Arc::clone(&seen_steer),
        seen_tool_output: Arc::clone(&seen_tool_output),
        seen_tool_texts: Arc::clone(&seen_tool_texts),
        call_count: Arc::clone(&call_count),
    });
    let terminal_done = Arc::new(Notify::new());
    let td = Arc::clone(&terminal_done);

    // Note: BOTH `run_child` AND `run_acceptance_reviewer` are `None` — exercises production defaults!
    let bg = CliBackgroundSubagents::new(
        agent_dir.clone(),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            stream_fn: Some(stream),
            now: Some(Arc::new(|| 5_000)),
            on_terminal: Some(Arc::new(move |_| td.notify_one())),
            ..Default::default()
        },
    )
    .unwrap();
    bg.initialize().await.unwrap();

    let auth = make_authority("run-default-1", "chat-def-1", "ws-def-1", None, None);
    bg.launch(CliBackgroundLaunchInput {
        snapshot: make_snapshot(&auth, SubagentRole::Scout, "Default Scout", "Inspect notes.txt"),
        authority: auth,
        task: "Inspect notes.txt".to_owned(),
        group_id: Some("grp-def-1".to_owned()),
        output_schema: None,
        output_schema_digest: None,
        acceptance: None,
        acceptance_policy_digest: None,
        workspace_root: ws.to_string_lossy().into_owned(),
    })
    .await
    .unwrap();

    turn1_done.notified().await;
    // Deliver a LIVE steer while the child is running!
    bg.manage_for_chat(
        "chat-def-1",
        "ws-def-1",
        "run-default-1",
        BackgroundManagementAction::Steer,
        Some("Focus on sentinel line".to_owned()),
    )
    .await
    .unwrap();
    release_turn2.notify_one();

    terminal_done.notified().await;
    let run = bg.get_run("run-default-1").await.unwrap().unwrap();
    assert_eq!(run.snapshot.state, SubagentRunStateV2::Completed, "err={:?}", run.snapshot.error);
    assert!(
        seen_tool_output.load(Ordering::SeqCst),
        "default runner must execute real read_file tool; saw: {:?}",
        seen_tool_texts.lock().unwrap()
    );
    assert!(seen_steer.load(Ordering::SeqCst), "live steer must reach running child before next model turn");
    assert!(
        run.terminal_report.as_deref().unwrap_or("").contains("Found sentinel-value-123"),
        "{:?}",
        run.terminal_report
    );

    // Non-read-only background authority fails closed in default CLI background runner.
    let write_caps = SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: true,
        shell: false,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    };
    let write_auth = make_authority("run-default-write", "chat-def-2", "ws-def-1", None, Some(write_caps));
    bg.launch(CliBackgroundLaunchInput {
        snapshot: make_snapshot(&write_auth, SubagentRole::Implementer, "Write Blocked", "Try write"),
        authority: write_auth,
        task: "Try write".to_owned(),
        group_id: None,
        output_schema: None,
        output_schema_digest: None,
        acceptance: None,
        acceptance_policy_digest: None,
        workspace_root: ws.to_string_lossy().into_owned(),
    })
    .await
    .unwrap();
    let failed = wait_until(
        "write authority failed",
        || async { bg.get_run("run-default-write").await.unwrap() },
        |r| r.as_ref().is_some_and(|x| x.snapshot.state == SubagentRunStateV2::Failed),
    )
    .await
    .unwrap();
    let err_text = failed.snapshot.error.as_deref().or(failed.terminal_report.as_deref()).unwrap_or("");
    assert!(
        err_text.contains("read-only depth-1"),
        "error={:?} report={:?}",
        failed.snapshot.error,
        failed.terminal_report
    );
    bg.shutdown(500).await.unwrap();

    // Also exercise the default acceptance reviewer (`run_acceptance_reviewer: None`) with a real
    // non-`gpt-4o-mini` model (`anthropic`/`claude-sonnet-4-5`) so any regression back to a
    // hard-coded fallback model fails immediately (M-2).
    let (rev_stream, seen_rev_requests) = ScriptedStreamFn::new(vec![
        scripted_assistant(
            "claude-sonnet-4-5",
            "",
            vec![ToolCall {
                id: "tc-submit-rev".to_owned(),
                name: "submit_result".to_owned(),
                arguments: {
                    let mut obj = aiden_json::Object::new();
                    obj.insert(
                        "result",
                        aj!({
                            "verdict": "approve",
                            "summary": "Default CLI reviewer verified changes.",
                            "blockers": []
                        }),
                    );
                    obj
                },
                arguments_error: None,
                namespace: None,
                thought_signature: None,
            }],
            StopReason::ToolUse,
            Usage::default(),
        ),
        scripted_assistant("claude-sonnet-4-5", "Approved.", Vec::new(), StopReason::Stop, Usage::default()),
    ]);
    let spec = parse_subagent_acceptance_input(
        Some(&serde_json::json!({ "mode": "checked", "reviewRequired": true })),
        None,
        Some(ParseSubagentAcceptanceOptions { allow_acceptance_gates: Some(true) }),
    )
    .unwrap()
    .unwrap();
    let rev_caps = SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: true,
        shell: true,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    };
    let rev_policy = resolve_subagent_acceptance_policy(ResolveAcceptancePolicyInput {
        role: SubagentRole::Implementer,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        spec: Some(&spec),
        enabled: true,
    });
    let rev_done = Arc::new(Notify::new());
    let rev_done_cb = Arc::clone(&rev_done);
    let rev_bg = CliBackgroundSubagents::new(
        agent_dir.join("rev-agent"),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            stream_fn: Some(rev_stream),
            now: Some(Arc::new(|| 8_000)),
            on_terminal: Some(Arc::new(move |_| rev_done_cb.notify_one())),
            run_child: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(make_result(
                        SubagentRole::Implementer,
                        "Impl for default reviewer",
                        SubagentTaskStatus::Completed,
                        "Implemented\nACCEPTANCE: passed",
                    ))
                })
            })),
            run_acceptance_reviewer: None,
            ..Default::default()
        },
    )
    .unwrap();
    rev_bg.initialize().await.unwrap();
    let rev_auth = make_authority("run-default-rev-1", "chat-rev-1", "ws-def-1", None, Some(rev_caps));
    let mut rev_snapshot =
        make_snapshot(&rev_auth, SubagentRole::Implementer, "Impl for default reviewer", "Implement");
    rev_snapshot.provider_id = Some("anthropic".to_owned());
    rev_snapshot.model_id = "claude-sonnet-4-5".to_owned();
    rev_bg
        .launch(CliBackgroundLaunchInput {
            snapshot: rev_snapshot,
            authority: rev_auth,
            task: "Implement".to_owned(),
            group_id: Some("grp-rev-1".to_owned()),
            output_schema: None,
            output_schema_digest: None,
            acceptance: Some(spec),
            acceptance_policy_digest: Some(rev_policy.policy_digest),
            workspace_root: ws.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    rev_done.notified().await;
    let rev_run = rev_bg.get_run("run-default-rev-1").await.unwrap().unwrap();
    assert_eq!(rev_run.snapshot.state, SubagentRunStateV2::Completed, "err={:?}", rev_run.snapshot.error);
    assert_eq!(rev_run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    {
        let seen = seen_rev_requests.lock().unwrap();
        assert!(!seen.is_empty(), "acceptance reviewer must invoke the model");
        for req in seen.iter() {
            assert_eq!(req.model.provider, "anthropic", "reviewer must use parent run's provider");
            assert_eq!(req.model.id, "claude-sonnet-4-5", "reviewer must use parent run's model");
            // The description ends with the schema of the result; the rest is main's.
            let submit = offered_tool(req, "submit_result");
            let (words, schema) = submit.description.split_once("outputSchema:\n").expect("the schema");
            assert!(schema.contains("verdict"), "{schema}");
            assert_published(
                "submit_result",
                "helper",
                &format!("{words}outputSchema:\nundefined"),
                &submit.parameters,
            );
        }
    }
    rev_bg.shutdown(500).await.unwrap();
}

/// Minor 6: `answer_human` fires `on_escalation_settled` exactly once (from the waiter only).
#[tokio::test(flavor = "multi_thread")]
async fn answer_human_fires_on_escalation_settled_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let settled_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let settled_notify = Arc::new(Notify::new());
    let sc = Arc::clone(&settled_count);
    let sn = Arc::clone(&settled_notify);
    let bg = CliBackgroundSubagents::new(
        dir.path().join("agent"),
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            now: Some(Arc::new(|| 10_000)),
            on_escalation_settled: Some(Arc::new(move |_| {
                sc.fetch_add(1, Ordering::SeqCst);
                sn.notify_one();
            })),
            ..Default::default()
        },
    )
    .unwrap();
    bg.initialize().await.unwrap();

    let opened = bg
        .escalation_registry
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-esc-once".to_owned(),
            chat_id: "chat-esc-once".to_owned(),
            workspace_id: "ws-esc-once".to_owned(),
            role: SubagentRole::Scout,
            label: "Scout".to_owned(),
            execution: SubagentExecutionModeV2::Background,
            kind: SubagentEscalationBlockingKind::NeedDecision,
            summary: "Pick one?".to_owned(),
            options: Some(vec!["A".to_owned(), "B".to_owned()]),
            timeout_ms: Some(30_000),
        })
        .unwrap()
        .unwrap();
    assert!(bg.answer_escalation("chat-esc-once", "ws-esc-once", "run-esc-once", &opened.view.escalation_id, "A"));
    let resolution = opened.wait.await.unwrap();
    assert!(matches!(resolution, SubagentEscalationResolution::Answered { .. }));
    settled_notify.notified().await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(settled_count.load(Ordering::SeqCst), 1, "on_escalation_settled must fire exactly once");
    bg.shutdown(500).await.unwrap();
}

/// Minor 7: a hung tool call in `run_cli_subagent` is bounded by the subagent's remaining deadline.
#[tokio::test(flavor = "multi_thread")]
async fn run_cli_subagent_bounds_hung_tool_call_by_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let (stream, _) = ScriptedStreamFn::new(vec![scripted_assistant(
        "gpt-4o-mini",
        "",
        vec![ToolCall {
            id: "tc-hang-1".to_owned(),
            name: "slow_tool".to_owned(),
            arguments: aiden_json::Object::new(),
            arguments_error: None,
            namespace: None,
            thought_signature: None,
        }],
        StopReason::ToolUse,
        Usage::default(),
    )]);
    let hung_tool = AssembledChildTool {
        name: "slow_tool".to_owned(),
        label: "Slow Tool".to_owned(),
        description: "Sleeps well past the subagent deadline.".to_owned(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
        execute: Arc::new(|_, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(aiden_agent_core::AgentToolResult {
                    content: vec![Content::text("too late")],
                    details: None,
                    ..aiden_agent_core::AgentToolResult::default()
                })
            })
        }),
    };
    let mut input =
        base_subagent_input(dir.path(), SubagentRole::Scout, "Hung Tool", "Run slow_tool", "gpt-4o-mini", stream);
    input.tools = vec![hung_tool];
    input.budgets.deadline_ms = 120;

    let started = tokio::time::Instant::now();
    let out = run_cli_subagent(input).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "hung tool must be aborted at deadline, elapsed={elapsed:?}");
    assert_eq!(out.result.status, SubagentTaskStatus::TimedOut);
    assert!(out.result.warning.as_deref().unwrap_or("").contains("deadline"), "warning={:?}", out.result.warning);
}

/// Minor 10: worktree setup hooks receive the real `workspace_id` and forward their notices.
#[tokio::test(flavor = "multi_thread")]
async fn worktree_setup_hooks_receive_real_workspace_id_and_forward_notices() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    // Initialize a real git repo with one commit.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    // Install a WorktreeSetup hook via HookService that records its received JSON payload and prints a notice.
    let payload_file = dir.path().join("hook-payload.json");
    let hooks_dir = agent_dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    let hook_script =
        format!("cat > '{}' && printf '%s\\n' '{{\"systemMessage\":\"worktree hook ran\"}}'", payload_file.display());
    let setup_hooks = aiden_hooks::HookService::new(aiden_hooks::HookServiceDeps::new(hooks_dir, agent_dir.clone()));
    setup_hooks.load().await.unwrap();
    setup_hooks
        .save_hook(aiden_hooks::HookProposalInput {
            scope: aiden_hooks::HookScope::Global,
            event: "WorktreeSetup".to_owned(),
            matcher: None,
            handler: Some(serde_json::json!({ "type": "command", "command": hook_script })),
            name: Some("Test worktree setup".to_owned()),
            existing_id: None,
            delete: false,
            origin: aiden_hooks::HookOrigin::Owner,
        })
        .await
        .unwrap();
    setup_hooks.flush().await;

    let notices: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let notices_cb = Arc::clone(&notices);
    let bg = CliBackgroundSubagents::new(
        agent_dir,
        CliBackgroundSubagentsOptions {
            storage_factory: Some(MemorySubagentStorageFactory::new().as_factory()),
            workspaces: vec![DiscoverWorkspace {
                workspace_id: Some("ws-real-wt-id".to_owned()),
                workspace_name: Some("repo".to_owned()),
                workspace_root: repo.clone(),
            }],
            on_worktree_hook_notice: Some(Arc::new(move |msg: &str| {
                notices_cb.lock().unwrap().push(msg.to_owned());
            })),
            ..Default::default()
        },
    )
    .unwrap();

    let created =
        bg.worktree_manager.allocate_for_run("run-wt-hook-1", "chat-wt-1", "ws-real-wt-id", &repo).await.unwrap();
    assert!(created.worktree_root.exists());

    let raw_payload = std::fs::read_to_string(&payload_file).expect("WorktreeSetup hook should have run");
    let parsed: serde_json::Value = serde_json::from_str(&raw_payload).unwrap();
    assert_eq!(parsed.get("session_id").and_then(|v| v.as_str()), Some("ws-real-wt-id"));
    assert!(
        notices.lock().unwrap().iter().any(|n| n.contains("worktree hook ran")),
        "hook notices must be forwarded, got: {:?}",
        notices.lock().unwrap()
    );

    drop(bg.worktree_manager.discard_worktree("run-wt-hook-1", "chat-wt-1", "ws-real-wt-id", true).await);
    bg.shutdown(500).await.unwrap();
}
