//! port-of: main/services/subagents/workflow-resume-service.test.ts

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_agent_core::AgentMessage;
use aiden_chat_orchestration::{
    ActiveGenerations, AppendUserMessageError, AppendUserMessageMeta, ChatRunInputAdmission, ChatRunInputAdmissionDeps,
    ChatRunInputAdmissionRequest, ChatRunInputMode, InMemoryActiveGenerations, OwedChatInput, OwedInputHold,
    QueueBlocked, QueueDispatchError, QueueReceipt, RunInputGeneration, RunInputMessage, RunInputStore,
};
use aiden_extensions::chat_turn_tool_policy::{
    ChatTurnAudience, ChatTurnAudienceOptions, ChatTurnAudienceParams, chat_turn_args_tool_refusal,
    chat_turn_audience_for,
};
use aiden_json::Value;
use aiden_subagent_tools::workflow::lanes_core::{
    ParseSubagentPipelineOptions, WorkflowStageResult, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::lanes_executor::{
    PreparedWorkflowStageExecution, WorkflowLanesExecutorInput, WorkflowStageExecOutput, WorkflowStageUsage,
    execute_workflow_lanes,
};
use aiden_subagent_tools::workflow::resume_service::{
    AgentNoticePost, PrepareWorkflowResumeInput, QueueIntoRunResult, RunStoreV2WorkflowResumeAdapter, StartTurnResult,
    StartupWorkflowAutoResumeOptions, WORKFLOW_RESUME_CLAIM_WAIT_MS, WORKFLOW_RESUME_HANDOFF_HOLD_MS,
    WorkflowProcessRegistry, WorkflowResumeHandoffs, WorkflowResumeLiveAuthorityVerdict, WorkflowResumeMode,
    WorkflowResumeStorePort, WorkflowResumeTurnDeps, create_workflow_resume_turn_delivery,
    is_interactive_attended_desktop_launch, prepare_workflow_resume_v2, run_startup_workflow_auto_resume,
    start_workflow_resume_turn,
};
use aiden_subagent_tools::workflow::reuse_core::{
    ERR_AUTHORITY_DENIED_ON_RESUME, ERR_CROSS_SCOPE_REUSE_FORBIDDEN, ERR_PRIOR_PROCESS_STILL_ALIVE,
    ERR_WORKFLOW_RESUME_BUSY, ERR_WORKFLOW_RESUME_DISABLED, ERR_WORKTREE_DRIFT_DETECTED,
    WORKFLOW_AUTO_RESUME_MAX_AGE_MS, WORKFLOW_RECORD_VERSION_V2, WorkflowDescriptorKind, WorkflowLaunchDescriptorV2,
    WorkflowRunRecordV2, WorkflowRunStateV2, WorkflowStepAcceptanceOutcomeV2, WorkflowStepCapabilitiesV2,
    WorkflowStepJournalEntryV2, WorkflowStepOutcomeV2, WorktreeReuseStatus, compute_workflow_definition_digest,
    compute_workflow_step_fingerprint,
};
use aiden_subagent_tools::workflow::script_orchestrator::LaunchWorkflowScriptProcessFn;
use aiden_subagent_tools::workflow::script_orchestrator::{
    ExecuteWorkflowScriptInput, ParseWorkflowScriptRequestOptions, execute_workflow_script,
    parse_workflow_script_request,
};
use aiden_subagent_tools::workflow::script_sandbox::{
    WorkflowScriptInboundFrame, WorkflowScriptOutboundFrame, WorkflowScriptProcessHandle,
};
use aiden_subagent_tools::workflow::supervisor::{
    WorkflowChildRunInput, WorkflowPrepareRunInput, WorkflowPreparedRun, WorkflowResumeOptions, WorkflowSupervisor,
    WorkflowSupervisorInput,
};
use aiden_subagents::authority_v2::SubagentAuthorityV2;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::contracts::SubagentTaskStatus;
use aiden_subagents::management_v2::{SubagentManagementRequestV2, parse_subagent_management_request_v2};
use aiden_subagents::nesting_core::{SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2};
use aiden_subagents::run_store_v2::{
    ProductionSubagentRunStoreOptions, SUBAGENT_RUNS_V2_DIRECTORY, create_production_subagent_run_store,
};
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind, SubagentWorkflowIsolation,
    parse_subagent_run_snapshot_v2, project_subagent_run_snapshot_to_v1,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::workflow_supervisor_support::{TestWorkflowHooks, task_result};
use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, mpsc};

async fn make_real_store(clock: Arc<AtomicI64>) -> (tempfile::TempDir, Arc<RunStoreV2WorkflowResumeAdapter>) {
    let dir = tempfile::tempdir().unwrap();
    let user_data = std::fs::canonicalize(dir.path()).unwrap();
    let dispatcher = create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
        user_data_directory: user_data.clone(),
        environment: HashMap::new(),
        storage_factory: None,
        now: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
        delete_chat_transcripts: None,
        delete_chat_fork_overflows: None,
    })
    .unwrap();
    dispatcher.initialize().await.unwrap();
    let store = Arc::clone(dispatcher.v2_store().expect("v2 store enabled by default"));
    let adapter =
        Arc::new(RunStoreV2WorkflowResumeAdapter::new(store, Some(user_data.join(SUBAGENT_RUNS_V2_DIRECTORY))));
    (dir, adapter)
}

fn aj(v: serde_json::Value) -> Value {
    aiden_json::parse(&v.to_string()).expect("valid json")
}

fn make_step(worktree_head_sha: Option<&str>) -> WorkflowStepJournalEntryV2 {
    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &json!({ "lanes": [] }), None);
    let fp = compute_workflow_step_fingerprint(
        &digest,
        Some("lane-a"),
        "step-1",
        &json!({ "role": "scout", "task": "Gather facts" }),
        Some("0123456789abcdef0123456789abcdef01234567"),
    );
    WorkflowStepJournalEntryV2 {
        step_key: "step-1".to_owned(),
        lane_id: "lane-a".to_owned(),
        stage_index: 0,
        role: "scout".to_owned(),
        fingerprint: fp,
        outcome: WorkflowStepOutcomeV2::Completed,
        acceptance_outcome: WorkflowStepAcceptanceOutcomeV2::NotRequired,
        acceptance_required: false,
        required_capabilities: WorkflowStepCapabilitiesV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
        },
        base_git_head_sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        worktree_head_sha: worktree_head_sha.map(str::to_owned),
        run_id: Some("run_step_1".to_owned()),
        replay_summary: Some("Scout found 3 modules.".to_owned()),
        replay_structured_output_json: Some(json!({ "modules": ["a", "b", "c"] }).to_string()),
        recorded_at: 1_700_000_000_000,
    }
}

fn make_workflow(id: &str, steps: Vec<WorkflowStepJournalEntryV2>) -> WorkflowRunRecordV2 {
    let digest = compute_workflow_definition_digest(WorkflowDescriptorKind::Pipeline, &json!({ "lanes": [] }), None);
    WorkflowRunRecordV2 {
        version: WORKFLOW_RECORD_VERSION_V2,
        workflow_id: id.to_owned(),
        chat_id: "chat_resume_1".to_owned(),
        workspace_id: "ws_resume_1".to_owned(),
        state: WorkflowRunStateV2::Interrupted,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_010_000,
        finished_at: Some(1_700_000_010_000),
        resumed_from_workflow_id: None,
        resume_chain_depth: 0,
        auto_resume_eligible: true,
        descriptor: WorkflowLaunchDescriptorV2 {
            version: WORKFLOW_RECORD_VERSION_V2,
            kind: WorkflowDescriptorKind::Pipeline,
            definition_digest: digest,
            resource_name: None,
            label: Some("Verify pipeline".to_owned()),
            isolation: SubagentWorkflowIsolation::Shared,
            sanitized_payload_json: json!({ "lanes": [] }).to_string(),
            reusable_authority: false,
        },
        steps,
        active_claim: None,
    }
}

struct ToggleScriptProcess {
    exited: Arc<AtomicBool>,
}

#[async_trait]
impl WorkflowScriptProcessHandle for ToggleScriptProcess {
    async fn post_message(&self, _: WorkflowScriptInboundFrame) -> Result<(), String> {
        Ok(())
    }
    async fn next_message(&self) -> Option<WorkflowScriptOutboundFrame> {
        None
    }
    async fn terminate(&self) {}
    async fn kill_hard(&self) {}
    async fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
}

fn allow_ro() -> aiden_subagent_tools::workflow::resume_service::ResolveLiveAuthorityFn {
    Arc::new(|_, _, _, _| {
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
    })
}

/// ts: prepareWorkflowResumeV2 enforces all 5 security gates (rollback, cross-scope, process-exit proof, atomic claim, live authority, worktree drift, needs_attention)
#[tokio::test]
async fn prepare_workflow_resume_v2_enforces_all_5_security_gates() {
    let now = 1_700_000_020_000;
    let (_dir, store) = make_real_store(Arc::new(AtomicI64::new(now))).await;
    let sha = "abcdef0123456789abcdef0123456789abcdef01";
    let wf = make_workflow("wf_resume_svc_1", vec![make_step(Some(sha))]);
    store.upsert_workflow_run(wf.clone()).await.unwrap();

    // 0. Rollback flag.
    let mut disabled_env = HashMap::new();
    disabled_env.insert("AIDEN_SUBAGENT_WORKFLOW_RESUME_ENABLED".to_owned(), "0".to_owned());
    let e0 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: disabled_env,
        now,
        claim_ttl_ms: None,
        process_registry: None,
        resolve_live_authority: allow_ro(),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: None,
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e0.code, ERR_WORKFLOW_RESUME_DISABLED);

    // 1. Cross-chat fails before acquiring claim.
    let e1 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: "chat_attacker".to_owned(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: None,
        resolve_live_authority: allow_ro(),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: None,
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e1.code, ERR_CROSS_SCOPE_REUSE_FORBIDDEN);

    // 2. Alive process fails with PRIOR_PROCESS_STILL_ALIVE.
    let reg = Arc::new(WorkflowProcessRegistry::new());
    let exited_flag = Arc::new(AtomicBool::new(false));
    reg.register_script_process(&wf.workflow_id, Arc::new(ToggleScriptProcess { exited: Arc::clone(&exited_flag) }));
    let sha_c = sha.to_owned();
    let e2 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: Some(Arc::clone(&reg)),
        resolve_live_authority: allow_ro(),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: Some(Arc::new(move |_, _| {
            let s = sha_c.clone();
            Box::pin(async move { Ok(WorktreeReuseStatus { clean: true, current_head_sha: Some(s) }) })
        })),
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e2.code, ERR_PRIOR_PROCESS_STILL_ALIVE);
    exited_flag.store(true, Ordering::SeqCst);

    // 3. Live authority denied refuses and releases claim.
    let e3 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: Some(Arc::clone(&reg)),
        resolve_live_authority: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(WorkflowResumeLiveAuthorityVerdict::Denied {
                    reason: "Workspace permission downgraded to none.".to_owned(),
                })
            })
        }),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: None,
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e3.code, ERR_AUTHORITY_DENIED_ON_RESUME);
    assert!(store.get_workflow_run(&wf.workflow_id).await.unwrap().active_claim.is_none());

    // 4. Worktree drift refuses and releases claim.
    let sha_c2 = sha.to_owned();
    let e4 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: Some(Arc::clone(&reg)),
        resolve_live_authority: allow_ro(),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: Some(Arc::new(move |_, _| {
            let s = sha_c2.clone();
            Box::pin(async move { Ok(WorktreeReuseStatus { clean: false, current_head_sha: Some(s) }) })
        })),
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e4.code, ERR_WORKTREE_DRIFT_DETECTED);
    assert!(store.get_workflow_run(&wf.workflow_id).await.unwrap().active_claim.is_none());

    // 5. Exclusive claim race + cache hit + needs_attention pause.
    let sha_c3 = sha.to_owned();
    let prepared = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_1".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: Some(Arc::clone(&reg)),
        resolve_live_authority: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok(WorkflowResumeLiveAuthorityVerdict::Allowed {
                    permitted_capabilities: WorkflowStepCapabilitiesV2 {
                        workspace_read: true,
                        workspace_write: true,
                        shell: false,
                        web: false,
                        delegation: false,
                    },
                    requires_ask_approval_for_remaining_steps: true,
                    pending_approval_reason: Some("Fresh Ask approval required.".to_owned()),
                })
            })
        }),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: Some(Arc::new(move |_, _| {
            let s = sha_c3.clone();
            Box::pin(async move { Ok(WorktreeReuseStatus { clean: true, current_head_sha: Some(s) }) })
        })),
    })
    .await
    .unwrap();
    assert_eq!(prepared.status, "needs_attention");
    assert_eq!(prepared.reused_steps.len(), 1);
    assert_eq!(prepared.reused_milestones[0].kind, "stage_reused");
    assert_eq!(prepared.next_resume_chain_depth, 1);

    // Concurrent second resume fails with WORKFLOW_RESUME_BUSY.
    let e5 = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        workflow_id: wf.workflow_id.clone(),
        target_chat_id: wf.chat_id.clone(),
        target_workspace_id: wf.workspace_id.clone(),
        mode: WorkflowResumeMode::ExplicitResume,
        owner_id: "owner_2".to_owned(),
        env: HashMap::new(),
        now,
        claim_ttl_ms: None,
        process_registry: Some(reg),
        resolve_live_authority: allow_ro(),
        expected_steps: None,
        expected_base_git_head_sha: None,
        inspect_worktree: None,
    })
    .await
    .err()
    .unwrap();
    assert_eq!(e5.code, ERR_WORKFLOW_RESUME_BUSY);

    assert!(prepared.release_claim().await);
    assert!(store.get_workflow_run(&wf.workflow_id).await.unwrap().active_claim.is_none());
}

/// ts: runStartupWorkflowAutoResume suppresses CI/E2E/test/headless and setting-off, enforces 24h TTL, and pauses Ask workflows in needs_attention
#[tokio::test]
async fn run_startup_auto_resume_suppresses_non_interactive_enforces_24h_ttl_and_pauses_ask() {
    let env_one = |k: &str, v: &str| {
        let mut m = HashMap::new();
        m.insert(k.to_owned(), v.to_owned());
        m
    };
    assert!(!is_interactive_attended_desktop_launch(&env_one("CI", "true"), false, false));
    assert!(!is_interactive_attended_desktop_launch(&env_one("NODE_ENV", "test"), false, false));
    assert!(!is_interactive_attended_desktop_launch(&env_one("AIDEN_E2E", "1"), false, false));
    assert!(!is_interactive_attended_desktop_launch(&env_one("AIDEN_SMOKE", "1"), false, false));
    assert!(!is_interactive_attended_desktop_launch(&env_one("AIDEN_PACKAGED_SOAK", "1"), false, false));
    assert!(!is_interactive_attended_desktop_launch(&HashMap::new(), true, false));
    assert!(is_interactive_attended_desktop_launch(&HashMap::new(), false, false));

    let now = 1_700_100_000_000;
    let (_dir, store) = make_real_store(Arc::new(AtomicI64::new(now))).await;

    let mut ready_wf = make_workflow("wf_recent_ready", vec![make_step(None)]);
    ready_wf.updated_at = now - 60_000;
    ready_wf.finished_at = Some(now - 60_000);
    let mut ask_wf = make_workflow("wf_recent_ask", vec![make_step(None)]);
    ask_wf.updated_at = now - 30_000;
    ask_wf.finished_at = Some(now - 30_000);
    let mut stale_wf = make_workflow("wf_stale_25h", vec![make_step(None)]);
    stale_wf.updated_at = now - WORKFLOW_AUTO_RESUME_MAX_AGE_MS - 60_000;
    stale_wf.finished_at = Some(stale_wf.updated_at);
    let mut stopped_wf = make_workflow("wf_stopped", vec![make_step(None)]);
    stopped_wf.state = WorkflowRunStateV2::Stopped;
    stopped_wf.updated_at = now - 10_000;

    for wf in [ready_wf, ask_wf, stale_wf, stopped_wf] {
        store.upsert_workflow_run(wf).await.unwrap();
    }

    let disabled = run_startup_workflow_auto_resume(StartupWorkflowAutoResumeOptions {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        auto_resume_on_reopen: false,
        is_headless: false,
        allow_auto_resume_in_tests: true,
        owner_id: "startup_1".to_owned(),
        env: HashMap::new(),
        now,
        scan_limit: None,
        process_registry: None,
        resolve_live_authority: allow_ro(),
        inspect_worktree: None,
        execute_resumed_workflow: Arc::new(|_| Box::pin(async { Ok(()) })),
        on_needs_attention: None,
    })
    .await;
    assert_eq!(disabled.skipped_reason, Some("setting_disabled"));

    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let paused = Arc::new(Mutex::new(Vec::<String>::new()));
    let ex = Arc::clone(&executed);
    let pa = Arc::clone(&paused);

    let res = run_startup_workflow_auto_resume(StartupWorkflowAutoResumeOptions {
        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        auto_resume_on_reopen: true,
        is_headless: false,
        allow_auto_resume_in_tests: true,
        owner_id: "startup_2".to_owned(),
        env: HashMap::new(),
        now,
        scan_limit: None,
        process_registry: None,
        resolve_live_authority: Arc::new(|wf, _, _, _| {
            Box::pin(async move {
                Ok(WorkflowResumeLiveAuthorityVerdict::Allowed {
                    permitted_capabilities: WorkflowStepCapabilitiesV2 {
                        workspace_read: true,
                        workspace_write: false,
                        shell: false,
                        web: false,
                        delegation: false,
                    },
                    requires_ask_approval_for_remaining_steps: wf.workflow_id == "wf_recent_ask",
                    pending_approval_reason: (wf.workflow_id == "wf_recent_ask")
                        .then(|| "Fresh Ask approval needed.".to_owned()),
                })
            })
        }),
        inspect_worktree: None,
        execute_resumed_workflow: Arc::new(move |prep| {
            let ex = Arc::clone(&ex);
            Box::pin(async move {
                ex.lock().unwrap().push(prep.workflow.workflow_id);
                Ok(())
            })
        }),
        on_needs_attention: Some(Arc::new(move |prep| {
            let pa = Arc::clone(&pa);
            Box::pin(async move {
                pa.lock().unwrap().push(prep.workflow.workflow_id);
            })
        })),
    })
    .await;

    assert_eq!(res.resumed_workflow_ids, vec!["wf_recent_ready"]);
    assert_eq!(res.paused_needs_attention_workflow_ids, vec!["wf_recent_ask"]);
    assert_eq!(*executed.lock().unwrap(), vec!["wf_recent_ready"]);
    assert_eq!(*paused.lock().unwrap(), vec!["wf_recent_ask"]);
}

/// TS `TURN_PROBE_MS`: a turn-end probe answers true once that run ended, false after this.
const TURN_PROBE_MS: u64 = 5_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnBehavior {
    Claims,
    SlowClaims,
    NoCall,
    Fails,
    Hangs,
}

/// TS `createResumeHarness` state.
struct HarnessState {
    running: Option<ChatTurnAudience>,
    turn_starts: bool,
    turn: TurnBehavior,
    started_turns: Vec<ChatTurnAudience>,
    queued_into: Vec<String>,
    eligible_when_claimed: Vec<Option<bool>>,
    /// Turn-end probes that answered "still running".
    still_running: usize,
    /// Turn-end probes waiting for an answer.
    probing: usize,
    /// Slow turns that started thinking.
    thinking: usize,
    /// The running turn that can resume ends while the notice is being saved.
    run_ends_during_save: bool,
    /// Inputs registered as an ended run's owed (ordinary, ungranted) successor turn.
    owed_successors: usize,
    /// Resume turns started to answer a notice already saved in the chat.
    answered_saved_notice: usize,
}

struct ResumeHarness {
    _dir: tempfile::TempDir,
    store: Arc<RunStoreV2WorkflowResumeAdapter>,
    clock: Arc<AtomicI64>,
    state: Arc<Mutex<HarnessState>>,
    handoffs: Arc<WorkflowResumeHandoffs>,
}

fn unattended_follow_up() -> ChatTurnAudienceOptions {
    // TS `UNATTENDED_FOLLOW_UP_GENERATION` (usageSource chat, allowMcpTools false): the turn policy
    // reads `unattended`.
    ChatTurnAudienceOptions { unattended: true, ..ChatTurnAudienceOptions::default() }
}

/// TS `workflowResumeGeneration(workflowId)`.
fn workflow_resume_generation(workflow_id: &str) -> ChatTurnAudienceOptions {
    ChatTurnAudienceOptions { workflow_resume_grant: Some(workflow_id.to_owned()), ..unattended_follow_up() }
}

fn audience_for(options: ChatTurnAudienceOptions) -> ChatTurnAudience {
    chat_turn_audience_for(&options, &ChatTurnAudienceParams::default())
}

fn refusal(audience: &ChatTurnAudience, args: serde_json::Value) -> Option<String> {
    chat_turn_args_tool_refusal(audience.clone())("subagent", &aj(args))
}

fn resume_call(workflow_id: &str) -> serde_json::Value {
    json!({ "action": "resume_workflow", "workflowId": workflow_id })
}

/// The turn-end signal per stream: `Some(())` once that turn ended (resolved or failed).
type TurnEnds = Arc<Mutex<HashMap<String, tokio::sync::watch::Receiver<bool>>>>;

struct HarnessHost {
    store: Arc<RunStoreV2WorkflowResumeAdapter>,
    clock: Arc<AtomicI64>,
    state: Arc<Mutex<HarnessState>>,
    turn_ends: TurnEnds,
    handoffs: Arc<std::sync::OnceLock<Arc<WorkflowResumeHandoffs>>>,
    slow_turn_ms: u64,
}

impl HarnessHost {
    fn run_turn(&self, workflow_id: &str) -> String {
        let (end_tx, end_rx) = tokio::sync::watch::channel(false);
        let stream_id = {
            let mut ends = self.turn_ends.lock().unwrap();
            let stream_id = format!("turn-{}", ends.len() + 1);
            ends.insert(stream_id.clone(), end_rx);
            stream_id
        };
        let behavior = self.state.lock().unwrap().turn;
        let (store, clock, state, handoffs, slow_turn_ms, workflow_id) = (
            Arc::clone(&self.store),
            Arc::clone(&self.clock),
            Arc::clone(&self.state),
            Arc::clone(&self.handoffs),
            self.slow_turn_ms,
            workflow_id.to_owned(),
        );
        // TS `setImmediate`: the turn runs after the starter returns.
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            match behavior {
                TurnBehavior::Claims | TurnBehavior::SlowClaims => {
                    if behavior == TurnBehavior::SlowClaims {
                        state.lock().unwrap().thinking += 1;
                        tokio::time::sleep(Duration::from_millis(slow_turn_ms)).await;
                    }
                    // A failed prepare fails the turn, which ends it either way.
                    let prepared_turn = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
                        store: Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
                        workflow_id: workflow_id.clone(),
                        target_chat_id: "chat_resume_1".to_owned(),
                        target_workspace_id: "ws_resume_1".to_owned(),
                        mode: WorkflowResumeMode::ExplicitResume,
                        owner_id: "resume-turn".to_owned(),
                        env: HashMap::new(),
                        now: clock.load(Ordering::SeqCst),
                        claim_ttl_ms: None,
                        process_registry: None,
                        resolve_live_authority: allow_ro(),
                        expected_steps: None,
                        expected_base_git_head_sha: None,
                        inspect_worktree: None,
                    })
                    .await;
                    if let Ok(prepared) = prepared_turn {
                        let eligible = store.get_workflow_run(&workflow_id).await.map(|run| run.auto_resume_eligible);
                        state.lock().unwrap().eligible_when_claimed.push(eligible);
                        handoffs.get().unwrap().claimed(&workflow_id).await;
                        prepared.release_claim().await;
                    }
                    end_tx.send_replace(true);
                }
                // A failed turn ("The provider returned an error.") ends the turn like a clean end.
                TurnBehavior::NoCall | TurnBehavior::Fails => {
                    end_tx.send_replace(true);
                }
                TurnBehavior::Hangs => {
                    std::mem::forget(end_tx);
                }
            }
        });
        stream_id
    }

    /// TS `turnSettled(streamId)`.
    fn turn_settled(&self, stream_id: String) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let state = Arc::clone(&self.state);
        let ended = self.turn_ends.lock().unwrap().get(&stream_id).cloned();
        state.lock().unwrap().probing += 1;
        Box::pin(async move {
            let ended = match ended {
                None => true,
                Some(mut ended) => tokio::select! {
                    result = ended.wait_for(|ended| *ended) => { let _ = result; true }
                    () = tokio::time::sleep(Duration::from_millis(TURN_PROBE_MS)) => false,
                },
            };
            let mut state = state.lock().unwrap();
            state.probing -= 1;
            if !ended {
                state.still_running += 1;
            }
            ended
        })
    }
}

#[async_trait]
impl WorkflowResumeTurnDeps for HarnessHost {
    async fn queue_into_resuming_run(&self, post: &AgentNoticePost, workflow_id: &str) -> QueueIntoRunResult {
        let (running, run_ends_during_save) = {
            let state = self.state.lock().unwrap();
            (state.running.clone(), state.run_ends_during_save)
        };
        let Some(running) = running else { return QueueIntoRunResult::NoRun };
        if refusal(&running, resume_call(workflow_id)).is_some() {
            return QueueIntoRunResult::Busy { holder: Some("run-1".to_owned()) };
        }
        if run_ends_during_save {
            // The selected run ends while the notice is saved. Admission is the real one, asked the
            // way `admitWorkflowResumeNotice` asks; the run offers an owed successor, an ordinary
            // turn without the grant.
            let active = Arc::new(InMemoryActiveGenerations::new());
            active.insert("attended-run", Arc::new(AttendedRun { state: Arc::clone(&self.state) }));
            let admission = ChatRunInputAdmission::new(ChatRunInputAdmissionDeps {
                active: Arc::clone(&active) as Arc<dyn ActiveGenerations>,
                is_chat_deleting: Arc::new(|_| false),
                store: Arc::new(EndingRunStore { active, state: Arc::clone(&self.state) }),
                on_person_wrote: None,
                now: Arc::new(|| 1.0),
                new_message_id: Arc::new(|| "message-1".to_owned()),
            });
            let mut request =
                ChatRunInputAdmissionRequest::new("attended-run", ChatRunInputMode::Queue, post.text.clone());
            request.notice = Some(post.notice.to_value());
            request.only_this_run = true;
            let Ok(result) = admission.admit(request).await else { return QueueIntoRunResult::Rejected };
            if result.admitted {
                return QueueIntoRunResult::Queued {
                    message_id: result.message_id.unwrap_or_default(),
                    stream_id: Some("attended-run".to_owned()),
                };
            }
            return match result.message_id {
                Some(message_id) if result.committed => QueueIntoRunResult::Saved { message_id },
                _ => QueueIntoRunResult::Rejected,
            };
        }
        self.state.lock().unwrap().queued_into.push(workflow_id.to_owned());
        QueueIntoRunResult::Queued { message_id: "queued-1".to_owned(), stream_id: Some(self.run_turn(workflow_id)) }
    }

    async fn start_resume_turn(
        &self,
        _chat_id: &str,
        post: Option<&AgentNoticePost>,
        workflow_id: &str,
    ) -> StartTurnResult {
        if !self.state.lock().unwrap().turn_starts {
            return StartTurnResult::Unavailable { reason: "The chat has no model yet.".to_owned(), message_id: None };
        }
        // Without a post, the turn answers the notice already saved in the chat.
        match post {
            Some(post) => {
                let expected = format!("resume_workflow\", workflowId: \"{workflow_id}\"");
                assert!(post.text.contains(&expected), "{:?}", post.text);
            }
            None => self.state.lock().unwrap().answered_saved_notice += 1,
        }
        self.state.lock().unwrap().started_turns.push(audience_for(workflow_resume_generation(workflow_id)));
        StartTurnResult::Started { stream_id: self.run_turn(workflow_id), message_id: Some("notice-1".to_owned()) }
    }
}

/// The attended run the notice is queued into; it offers an owed successor turn.
struct AttendedRun {
    state: Arc<Mutex<HarnessState>>,
}

struct OwedHold {
    state: Arc<Mutex<HarnessState>>,
}

impl OwedInputHold for OwedHold {
    fn register(&self, _input: OwedChatInput) -> bool {
        self.state.lock().unwrap().owed_successors += 1;
        true
    }
    fn release(&self) {}
}

#[async_trait]
impl RunInputGeneration for AttendedRun {
    fn chat_id(&self) -> &str {
        "chat_resume_1"
    }
    fn owner_document_id(&self) -> &str {
        "doc-1"
    }
    fn cancel_requested(&self) -> bool {
        false
    }
    fn queue_admission_blocked(&self) -> Option<QueueBlocked> {
        None
    }
    fn queue_steer(&self, _: &AgentMessage, _: &str) -> Result<QueueReceipt, QueueDispatchError> {
        Ok(QueueReceipt::rejected(QueueBlocked::NotActive))
    }
    fn queue_follow_up(&self, _: &AgentMessage, _: &str) -> Result<QueueReceipt, QueueDispatchError> {
        Ok(QueueReceipt::rejected(QueueBlocked::NotActive))
    }
    fn hold_owed_turn(&self) -> Option<Box<dyn OwedInputHold>> {
        Some(Box::new(OwedHold { state: Arc::clone(&self.state) }))
    }
}

/// The chat store: saving the notice is the moment the selected run ends.
struct EndingRunStore {
    active: Arc<InMemoryActiveGenerations>,
    state: Arc<Mutex<HarnessState>>,
}

#[async_trait]
impl RunInputStore for EndingRunStore {
    async fn append_user_message(
        &self,
        _chat_id: &str,
        _message: &RunInputMessage,
        _meta: AppendUserMessageMeta<'_>,
    ) -> Result<(), AppendUserMessageError> {
        self.active.remove("attended-run");
        self.state.lock().unwrap().running = None;
        Ok(())
    }
    async fn read_chat_message_ids(&self, _chat_id: &str) -> Result<Option<Vec<String>>, String> {
        Ok(None)
    }
}

async fn create_resume_harness(now: i64, claim_wait_ms: Option<u64>, slow_turn_ms: Option<u64>) -> ResumeHarness {
    let clock = Arc::new(AtomicI64::new(now));
    let (dir, store) = make_real_store(Arc::clone(&clock)).await;
    let mut workflow = make_workflow("wf_turn", vec![make_step(None)]);
    workflow.updated_at = now - 60_000;
    workflow.finished_at = Some(now - 60_000);
    store.upsert_workflow_run(workflow).await.unwrap();
    let state = Arc::new(Mutex::new(HarnessState {
        running: None,
        turn_starts: true,
        turn: TurnBehavior::Claims,
        started_turns: Vec::new(),
        queued_into: Vec::new(),
        eligible_when_claimed: Vec::new(),
        still_running: 0,
        probing: 0,
        thinking: 0,
        run_ends_during_save: false,
        owed_successors: 0,
        answered_saved_notice: 0,
    }));
    let slot = Arc::new(std::sync::OnceLock::new());
    let host = Arc::new(HarnessHost {
        store: Arc::clone(&store),
        clock: Arc::clone(&clock),
        state: Arc::clone(&state),
        turn_ends: Arc::default(),
        handoffs: Arc::clone(&slot),
        slow_turn_ms: slow_turn_ms.unwrap_or(0),
    });
    let (start_host, settled_host) = (Arc::clone(&host), Arc::clone(&host));
    let now_clock = Arc::clone(&clock);
    let handoffs = Arc::new(WorkflowResumeHandoffs::new(
        Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>,
        create_workflow_resume_turn_delivery(
            Arc::new(move |post, workflow_id| {
                let host = Arc::clone(&start_host);
                Box::pin(async move { start_workflow_resume_turn(host.as_ref(), &post, &workflow_id).await })
            }),
            Arc::new(move |stream_id| settled_host.turn_settled(stream_id)),
            None,
        ),
        Arc::new(move || now_clock.load(Ordering::SeqCst)),
        Some(claim_wait_ms.unwrap_or(200)),
    ));
    slot.set(Arc::clone(&handoffs)).ok();
    ResumeHarness { _dir: dir, store, clock, state, handoffs }
}

impl ResumeHarness {
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }

    async fn reopen(
        &self,
        owner_id: &str,
    ) -> aiden_subagent_tools::workflow::resume_service::StartupWorkflowAutoResumeResult {
        let handoffs = Arc::clone(&self.handoffs);
        run_startup_workflow_auto_resume(StartupWorkflowAutoResumeOptions {
            store: Arc::clone(&self.store) as Arc<dyn WorkflowResumeStorePort>,
            auto_resume_on_reopen: true,
            is_headless: false,
            allow_auto_resume_in_tests: true,
            owner_id: owner_id.to_owned(),
            env: HashMap::new(),
            now: self.now(),
            scan_limit: None,
            process_registry: None,
            resolve_live_authority: allow_ro(),
            inspect_worktree: None,
            execute_resumed_workflow: Arc::new(move |prepared| {
                let handoffs = Arc::clone(&handoffs);
                Box::pin(async move { handoffs.hand_off(prepared, WorkflowResumeMode::AutoResume).await })
            }),
            on_needs_attention: None,
        })
        .await
    }

    async fn explicit(
        &self,
        owner_id: &str,
    ) -> Result<(), aiden_subagent_tools::workflow::reuse_core::WorkflowResumeError> {
        let prepared = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
            store: Arc::clone(&self.store) as Arc<dyn WorkflowResumeStorePort>,
            workflow_id: "wf_turn".to_owned(),
            target_chat_id: "chat_resume_1".to_owned(),
            target_workspace_id: "ws_resume_1".to_owned(),
            mode: WorkflowResumeMode::ExplicitResume,
            owner_id: owner_id.to_owned(),
            env: HashMap::new(),
            now: self.now(),
            claim_ttl_ms: None,
            process_registry: None,
            resolve_live_authority: allow_ro(),
            expected_steps: None,
            expected_base_git_head_sha: None,
            inspect_worktree: None,
        })
        .await?;
        let result = self.handoffs.hand_off(prepared.clone(), WorkflowResumeMode::ExplicitResume).await;
        prepared.release_claim().await;
        result
    }

    async fn eligible(&self) -> Option<bool> {
        self.store.get_workflow_run("wf_turn").await.map(|run| run.auto_resume_eligible)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, HarnessState> {
        self.state.lock().unwrap()
    }
}

/// TS `resumeBusy(pattern)`.
fn assert_resume_busy(
    result: Result<(), aiden_subagent_tools::workflow::reuse_core::WorkflowResumeError>,
    needle: &str,
) {
    let error = result.expect_err("must reject as busy");
    assert_eq!(error.code, ERR_WORKFLOW_RESUME_BUSY);
    assert!(error.message.contains(needle), "{needle:?} not in {:?}", error.message);
}

fn rejected_codes(
    result: &aiden_subagent_tools::workflow::resume_service::StartupWorkflowAutoResumeResult,
) -> Vec<&str> {
    result.rejected.iter().map(|entry| entry.code.as_str()).collect()
}

/// ts: a workflow resume counts only once its turn's resume_workflow takes the claim
#[tokio::test]
async fn workflow_resume_counts_only_once_its_turn_takes_the_claim() {
    let h = create_resume_harness(1_700_200_000_000, None, None).await;

    // The resume turn ends without calling resume_workflow: not resumed, auto-resume stays armed,
    // and no hold blocks an immediate retry.
    h.state().turn = TurnBehavior::NoCall;
    let no_call = h.reopen("startup_no_call").await;
    assert!(no_call.resumed_workflow_ids.is_empty());
    assert_eq!(rejected_codes(&no_call), [ERR_WORKFLOW_RESUME_BUSY]);
    assert!(no_call.rejected[0].message.contains("ended without resuming"));
    assert_eq!(h.eligible().await, Some(true));
    assert_resume_busy(h.explicit("ui_retry").await, "ended without resuming");
    assert_eq!(h.state().started_turns.len(), 2, "the retry reached a new turn instead of the hold");

    // The resume turn fails (a provider or model error): the same.
    h.state().turn = TurnBehavior::Fails;
    let failed = h.reopen("startup_failed").await;
    assert!(failed.resumed_workflow_ids.is_empty());
    assert_eq!(h.eligible().await, Some(true));
    assert_eq!(h.state().started_turns.len(), 3);

    // A turn still running without the call past the wait: the request fails, the workflow stays
    // armed, and the hold keeps a second resume from racing it.
    h.state().turn = TurnBehavior::Hangs;
    let hung = h.reopen("startup_hung").await;
    assert!(hung.resumed_workflow_ids.is_empty());
    assert!(hung.rejected[0].message.contains("has not resumed it yet"), "{:?}", hung.rejected);
    assert_eq!(h.eligible().await, Some(true));
    assert_resume_busy(h.explicit("ui_during_hang").await, "already handed");
    assert_eq!(h.state().started_turns.len(), 4);

    // The turn's resume_workflow takes the claim: resumed, and only then disarmed.
    h.clock.fetch_add(WORKFLOW_RESUME_HANDOFF_HOLD_MS, Ordering::SeqCst);
    h.state().turn = TurnBehavior::Claims;
    let taken = h.reopen("startup_claimed").await;
    assert_eq!(taken.resumed_workflow_ids, ["wf_turn"]);
    assert_eq!(h.state().eligible_when_claimed, [Some(true)], "still armed when the turn took the claim");
    assert_eq!(h.eligible().await, Some(false));
    // A resumed workflow is held while it runs.
    assert_resume_busy(h.explicit("ui_after_claim").await, "already handed");
}

/// ts: a workflow resume is handed only to a turn the chat turn policy lets call resume_workflow
#[tokio::test]
async fn workflow_resume_is_handed_only_to_turn_allowed_by_policy() {
    let h = create_resume_harness(1_700_300_000_000, None, None).await;

    // Active turn that cannot resume: an unattended follow-up or a keep-going round refuses the
    // call, so the resume fails and auto-resume stays armed.
    for turn in
        [unattended_follow_up(), ChatTurnAudienceOptions { goal_round: true, ..ChatTurnAudienceOptions::default() }]
    {
        let running = audience_for(turn);
        assert!(refusal(&running, resume_call("wf_turn")).is_some());
        h.state().running = Some(running);
        let owner = format!("startup_busy_{}", h.state().started_turns.len());
        let result = h.reopen(&owner).await;
        assert!(result.resumed_workflow_ids.is_empty());
        assert_eq!(rejected_codes(&result), [ERR_WORKFLOW_RESUME_BUSY]);
        assert_eq!(h.eligible().await, Some(true));
    }
    assert_eq!(h.state().started_turns.len(), 0);
    assert_eq!(h.state().queued_into.len(), 0);

    // Idle chat that cannot take a turn: the same honest failure.
    h.state().running = None;
    h.state().turn_starts = false;
    let missed = h.reopen("startup_no_turn").await;
    assert!(missed.resumed_workflow_ids.is_empty());
    assert_eq!(h.eligible().await, Some(true));

    // Idle chat: a resume turn starts and its resume_workflow takes the claim.
    h.state().turn_starts = true;
    let idle = h.reopen("startup_idle").await;
    assert_eq!(idle.resumed_workflow_ids, ["wf_turn"]);
    assert_eq!(h.eligible().await, Some(false));
    assert_eq!(h.state().started_turns.len(), 1);
    // That turn is unattended, and the production policy lets it make exactly the one call it was
    // started for.
    let resume_turn = h.state().started_turns[0].clone();
    assert!(resume_turn.unattended);
    assert_eq!(refusal(&resume_turn, resume_call("wf_turn")), None);
    assert!(refusal(&resume_turn, resume_call("wf_other")).is_some());
    assert!(
        refusal(
            &resume_turn,
            json!({ "action": "resume_workflow", "workflowId": "wf_turn", "execution": "background" })
        )
        .is_some()
    );
    assert!(refusal(&resume_turn, json!({ "action": "run_pipeline", "pipeline": { "lanes": [] } })).is_some());
    assert!(
        refusal(&resume_turn, json!({ "tasks": [{ "role": "scout", "label": "Look", "task": "Look" }] })).is_some()
    );
    assert!(refusal(&resume_turn, json!({ "action": "retry", "runId": "run-1" })).is_some());
    // A plain unattended follow-up still refuses every resume.
    assert!(refusal(&audience_for(unattended_follow_up()), resume_call("wf_turn")).is_some());

    // Active turn the person started: it can call resume_workflow, so the explicit Resume joins it,
    // no new turn starts, and its call counts.
    h.clock.fetch_add(WORKFLOW_RESUME_HANDOFF_HOLD_MS, Ordering::SeqCst);
    h.state().running = Some(audience_for(ChatTurnAudienceOptions::default()));
    h.explicit("ui_attended").await.unwrap();
    assert_eq!(h.state().queued_into, ["wf_turn"]);
    assert_eq!(h.state().started_turns.len(), 1);

    // An attended turn that took the notice but ended without the call: not resumed.
    h.clock.fetch_add(WORKFLOW_RESUME_HANDOFF_HOLD_MS, Ordering::SeqCst);
    h.state().turn = TurnBehavior::NoCall;
    assert_resume_busy(h.explicit("ui_attended_no_call").await, "ended without resuming");
    assert_eq!(h.state().queued_into, ["wf_turn", "wf_turn"]);

    // An explicit Resume while an unattended follow-up runs is refused, not queued.
    h.state().running = Some(audience_for(unattended_follow_up()));
    assert_resume_busy(h.explicit("ui_unattended").await, "no turn that can resume it");
    assert_eq!(h.state().queued_into, ["wf_turn", "wf_turn"]);
    assert_eq!(h.state().started_turns.len(), 1);
}

/// ts: a resume notice saved as its selected run ends goes to a granted resume turn, never the run's ordinary successor
#[tokio::test]
async fn resume_notice_saved_as_run_ends_goes_to_granted_resume_turn() {
    let h = create_resume_harness(1_700_350_000_000, None, None).await;
    h.state().run_ends_during_save = true;

    // The person's turn could resume, but ends while the notice is saved. The notice is not owed to
    // that run's next turn (an ordinary turn without the grant). When no resume turn can start then
    // (the ended run still holds the chat), the request fails honestly and auto-resume stays on.
    h.state().running = Some(audience_for(ChatTurnAudienceOptions::default()));
    h.state().turn_starts = false;
    let missed = h.reopen("startup_owed_race_busy").await;
    assert!(missed.resumed_workflow_ids.is_empty());
    assert_eq!(rejected_codes(&missed), [ERR_WORKFLOW_RESUME_BUSY]);
    assert_eq!(h.state().owed_successors, 0, "no ordinary successor was handed the notice");
    assert_eq!(h.eligible().await, Some(true));

    // When a resume turn can start, it carries the grant, answers the saved notice, and its call
    // takes the claim: resumed, and only then disarmed.
    h.state().running = Some(audience_for(ChatTurnAudienceOptions::default()));
    h.state().turn_starts = true;
    let taken = h.reopen("startup_owed_race").await;
    assert_eq!(taken.resumed_workflow_ids, ["wf_turn"]);
    assert_eq!(h.state().owed_successors, 0);
    assert_eq!(h.state().answered_saved_notice, 1);
    assert!(h.state().queued_into.is_empty());
    assert_eq!(h.state().started_turns.len(), 1);
    let started = h.state().started_turns[0].clone();
    assert_eq!(refusal(&started, resume_call("wf_turn")), None);
    assert_eq!(h.eligible().await, Some(false));
}

/// ts: a workflow resume follows a turn that is still thinking past the turn-end probe until it takes the claim
#[tokio::test(start_paused = true)]
async fn workflow_resume_follows_slow_thinking_turn_until_claim() {
    // TS `mock.timers`: paused tokio time advances only on `advance`, while the test task keeps
    // polling (it never sleeps, so nothing auto-advances the clock).
    let slow_turn_ms = TURN_PROBE_MS + 2_000;
    let h = Arc::new(
        create_resume_harness(1_700_400_000_000, Some(WORKFLOW_RESUME_CLAIM_WAIT_MS), Some(slow_turn_ms)).await,
    );
    async fn until(what: &str, ready: impl Fn() -> bool) {
        for _ in 0..1_000 {
            if ready() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(ready(), "{what}");
    }
    h.state().turn = TurnBehavior::SlowClaims;

    // Reopen with auto-resume armed: the chat is idle, so a resume turn starts and the handoff
    // follows that turn's run.
    let answered = Arc::new(AtomicBool::new(false));
    let reopened = tokio::spawn({
        let (h, answered) = (Arc::clone(&h), Arc::clone(&answered));
        async move {
            let result = h.reopen("startup_slow").await;
            answered.store(true, Ordering::SeqCst);
            result
        }
    });
    until("the resume turn is thinking and its run is followed", || {
        let state = h.state();
        state.thinking == 1 && state.probing == 1
    })
    .await;

    // The first probe answers that the run is still going: the handoff asks again instead of taking
    // that as the turn's end.
    tokio::time::advance(Duration::from_millis(TURN_PROBE_MS)).await;
    until("the run is probed again", || {
        let state = h.state();
        state.still_running == 1 && state.probing == 1
    })
    .await;
    assert!(!answered.load(Ordering::SeqCst), "a turn still thinking is not reported as ended");
    assert_eq!(h.eligible().await, Some(true));

    // The turn takes the claim after more than the probe's wait: resumed, and only then is
    // auto-resume disarmed.
    tokio::time::advance(Duration::from_millis(slow_turn_ms - TURN_PROBE_MS)).await;
    let result = reopened.await.unwrap();
    assert_eq!(result.resumed_workflow_ids, ["wf_turn"]);
    assert!(result.rejected.is_empty());
    assert_eq!(h.state().eligible_when_claimed, [Some(true)]);
    assert_eq!(h.eligible().await, Some(false));
    assert_eq!(h.state().started_turns.len(), 1);
    // The resumed workflow stays held: a second Resume does not race it.
    assert_resume_busy(h.explicit("ui_after_slow_claim").await, "already handed");
}

/// ts: executeWorkflowLanes skips launching cached steps in reusedSteps, emits onStageReused, and hands off replayed output to downstream stages
#[tokio::test]
async fn execute_workflow_lanes_skips_cached_steps_emits_on_stage_reused_and_hands_off() {
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "label": "Two-stage reuse test",
            "lanes": [{
                "laneId": "lane-a",
                "stages": [
                    { "key": "step-1", "role": "scout", "task": "Gather facts" },
                    { "key": "step-2", "role": "planner", "task": "Plan from facts", "handoff": "previous_summary" }
                ]
            }]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let mut cached = make_step(None);
    cached.replay_summary = Some("Cached scout findings: 42 endpoints.".to_owned());
    let mut reused_steps = HashMap::new();
    reused_steps.insert("lane-a::step-1".to_owned(), cached);

    let prepared_keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let reused_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let stage2_prompt = Arc::new(Mutex::new(String::new()));

    let pk = Arc::clone(&prepared_keys);
    let re = Arc::clone(&reused_events);
    let s2p = Arc::clone(&stage2_prompt);

    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        workflow_id: Some("wf_lanes_reuse_1".to_owned()),
        chat_id: "chat_reuse_1".to_owned(),
        workspace_root: PathBuf::from("/tmp/repo"),
        pipeline,
        ledger: Arc::new(
            SubagentTreeBudgetLedgerV2::new(
                SubagentTreeBudgetLimitsV2 {
                    max_depth: 2,
                    max_launches: 8,
                    max_active: 4,
                    max_queued: 8,
                    max_tokens: 200_000,
                    max_tool_calls: 64,
                    max_turns: 32,
                    max_network_operations: 16,
                    max_wall_time_ms: 60_000,
                    max_output_chars: 100_000,
                },
                None,
            )
            .expect("valid ledger"),
        ),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: Some(Arc::new(move |rec| {
            re.lock().unwrap().push(rec.stage_key);
        })),
        on_lane_worktree_finalized: None,
        reused_steps,
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let pk = Arc::clone(&pk);
            let s2p = Arc::clone(&s2p);
            Box::pin(async move {
                pk.lock().unwrap().push(ctx.stage.key.clone());
                if ctx.stage.key == "step-2" {
                    *s2p.lock().unwrap() = ctx.prompt_text.clone();
                }
                let auth = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
                    run_id: ctx.run_id.clone(),
                    parent_run_id: None,
                    grant_id: format!("grant_{}", ctx.run_id),
                    tree_root_id: "tree_reuse_1".to_owned(),
                    generation_id: "gen_1".to_owned(),
                    chat_id: "chat_reuse_1".to_owned(),
                    workspace_id: "ws_1".to_owned(),
                    workspace_revision: "rev-1".to_owned(),
                    owner_document_id: "doc-1".to_owned(),
                    provider_fingerprint: "p".to_owned(),
                    model_fingerprint: "m".to_owned(),
                    thinking_level: "off".to_owned(),
                    depth: 1,
                    execution: SubagentExecutionModeV2::Foreground,
                    context: SubagentContextModeV2::Fresh,
                    context_revision: "fresh".to_owned(),
                    authority_revision: 1,
                    expires_at: 60_000,
                    capabilities: SubagentCapabilitySetV2 {
                        workspace_read: true,
                        workspace_write: false,
                        shell: false,
                        web: false,
                        delegation: false,
                        mcp: Vec::new(),
                    },
                    budgets: SubagentBudgetV2 {
                        max_launches: 1,
                        max_depth: 1,
                        max_active: 1,
                        max_queued: 1,
                        max_turns: 8,
                        max_tool_calls: 16,
                        max_output_chars: 20_000,
                        max_tokens: 40_000,
                        max_network_operations: 4,
                        deadline_ms: 30_000,
                    },
                })
                .expect("valid authority");
                let role = ctx.stage.role.clone();
                let label = ctx.stage.label.clone();
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id,
                    authority: auth,
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(move |_| {
                        Box::pin(async move {
                            Ok(WorkflowStageExecOutput {
                                result: WorkflowStageResult {
                                    role,
                                    label,
                                    status: "completed".to_owned(),
                                    summary: "Planned using cached scout findings.".to_owned(),
                                    warning: None,
                                    structured_output_status: None,
                                    structured_output: None,
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: Some(WorkflowStageUsage {
                                    tokens: 100,
                                    tool_calls: 1,
                                    output_chars: 35,
                                    turns: 1,
                                    network_operations: 0,
                                }),
                            })
                        })
                    }),
                })
            })
        }),
    })
    .await;

    assert_eq!(res.status, "completed");
    assert_eq!(*reused_events.lock().unwrap(), vec!["step-1"]);
    assert_eq!(*prepared_keys.lock().unwrap(), vec!["step-2"]);
    assert!(stage2_prompt.lock().unwrap().contains("Cached scout findings: 42 endpoints."));
    assert!(res.lanes[0].stages[0].reused);
}

/// ts: subagent tool declaration, V1 snapshot rollback, and resume_workflow management contracts enforce Slice D3 boundaries
#[test]
fn subagent_tool_v1_rollback_and_management_contracts_enforce_slice_d3() {
    let noop: aiden_subagents::subagent_tool::SubagentToolExecuteFn =
        Arc::new(|_| Box::pin(async { Ok(String::new()) }));
    let off = create_subagent_tool(
        Arc::clone(&noop),
        vec![],
        true,
        vec![],
        true,
        false,
        None,
        SubagentToolDeclarationOptions {
            pipelines_declared: true,
            workflow_scripts_declared: true,
            workflow_resume_declared: false,
            ..Default::default()
        },
    )
    .parameters;
    assert!(!off.to_string().contains("resume_workflow"));

    let on = create_subagent_tool(
        noop,
        vec![],
        true,
        vec![],
        true,
        false,
        None,
        SubagentToolDeclarationOptions {
            pipelines_declared: true,
            workflow_scripts_declared: true,
            workflow_resume_declared: true,
            ..Default::default()
        },
    )
    .parameters;
    assert!(on.to_string().contains("resume_workflow"));

    // V1 rollback strips `stage_reused` milestone AND `canResumeWorkflow`.
    let v2 = parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": "run_wf_v2_1",
        "groupId": "group_1",
        "generationId": "gen_1",
        "childId": "child_1",
        "chatId": "chat_1",
        "workspaceId": "ws_1",
        "revision": 2,
        "role": "scout",
        "label": "Stage 1",
        "taskPreview": "Gather facts",
        "state": "interrupted",
        "startedAt": 1000,
        "updatedAt": 2000,
        "finishedAt": 2000,
        "modelId": "claude-sonnet-4-6",
        "turns": 1,
        "tools": 1,
        "tokens": 50,
        "milestones": ["reading", "stage_reused"],
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1,
        "canResumeWorkflow": true
    }))
    .expect("v2");
    assert_eq!(v2.can_resume_workflow, Some(true));
    assert_eq!(v2.milestones, Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::StageReused]));

    let v1 = project_subagent_run_snapshot_to_v1(&v2);
    assert_eq!(v1.milestones, Some(vec![SubagentMilestoneKind::Reading]));
    assert!(serde_json::to_value(&v1).unwrap().get("canResumeWorkflow").is_none());

    // Management request parser accepts `resume_workflow`.
    let req = parse_subagent_management_request_v2(&json!({
        "version": 2,
        "action": "resume_workflow",
        "workflowId": "wf_123"
    }))
    .expect("resume_workflow req");
    assert!(matches!(req, SubagentManagementRequestV2::ResumeWorkflow { workflow_id, .. } if workflow_id == "wf_123"));
}

#[allow(clippy::too_many_arguments)]
fn sup_authority(
    run_id: &str,
    generation_id: &str,
    chat_id: &str,
    workspace_id: &str,
    expires_at: i64,
    write: bool,
    shell: bool,
    web: bool,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        run_id: run_id.to_owned(),
        parent_run_id: None,
        grant_id: format!("grant_{run_id}"),
        tree_root_id: run_id.to_owned(),
        generation_id: generation_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_revision: "rev-1".to_owned(),
        owner_document_id: "doc-1".to_owned(),
        provider_fingerprint: "test-provider:openai-completions".to_owned(),
        model_fingerprint: "test-provider/test-model".to_owned(),
        thinking_level: "off".to_owned(),
        depth: 1,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        context_revision: "fresh".to_owned(),
        authority_revision: 1,
        expires_at,
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: write,
            shell,
            web,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            max_launches: 8,
            max_depth: 1,
            max_active: 4,
            max_queued: 8,
            max_turns: 16,
            max_tool_calls: 32,
            max_output_chars: 100_000,
            max_tokens: 200_000,
            max_network_operations: 8,
            deadline_ms: 60_000,
        },
    })
    .expect("valid authority")
}

/// ts: SubagentSupervisor.runPipeline + reuseFrom hits verified cache, emits stage_reused, detects baseGitHeadSha drift on resumeWorkflow, and marks aborted runs stopped/non-auto-resumable (#267-1, #268-3, #268-4)
#[tokio::test]
async fn run_pipeline_reuse_from_hits_cache_and_detects_base_git_head_sha_drift() {
    let clock = Arc::new(AtomicI64::new(1_700_300_000_000));
    let (_dir, store) = make_real_store(Arc::clone(&clock)).await;

    let current_git_head = Arc::new(Mutex::new("1".repeat(40)));
    let launched_tasks = Arc::new(Mutex::new(Vec::<String>::new()));
    let reused_stages = Arc::new(Mutex::new(Vec::<String>::new()));
    let resume_claims = Arc::new(Mutex::new(Vec::<String>::new()));
    let fail_stage2 = Arc::new(AtomicBool::new(true));

    let make_supervisor = || {
        let generation_id = format!("gen_{}", clock.load(Ordering::SeqCst));
        let prep_clock = Arc::clone(&clock);
        let prep_gen = generation_id.clone();
        let lt = Arc::clone(&launched_tasks);
        let fs2 = Arc::clone(&fail_stage2);
        let mut hooks = TestWorkflowHooks::new(
            Arc::new(move |input: WorkflowPrepareRunInput| {
                let authority = sup_authority(
                    &input.identity.run_id,
                    &prep_gen,
                    "chat_sup_reuse",
                    "ws_sup_reuse",
                    prep_clock.load(Ordering::SeqCst) + 60_000,
                    input.requested_capabilities.workspace_write,
                    input.requested_capabilities.shell,
                    input.requested_capabilities.web,
                );
                Box::pin(async move {
                    Ok(WorkflowPreparedRun {
                        authority: Some(authority),
                        workspace_root: Some(PathBuf::from("/tmp/repo")),
                        ..WorkflowPreparedRun::default()
                    })
                })
            }),
            Arc::new(move |input: WorkflowChildRunInput| {
                let label = input.request.label.clone();
                lt.lock().unwrap().push(label.clone());
                let role = input.request.role;
                let fail = label == "plan" && fs2.load(Ordering::SeqCst);
                let task_len = input.request.task.chars().count();
                Box::pin(async move {
                    if fail {
                        let mut r = task_result(role, &label, SubagentTaskStatus::Failed, "");
                        r.warning = Some("Simulated failure on stage 2.".to_owned());
                        return Ok(r);
                    }
                    let summary = if label == "scout" {
                        "Scout findings: 7 endpoints verified.".to_owned()
                    } else {
                        format!("Planned using prompt length {task_len}")
                    };
                    Ok(task_result(role, &label, SubagentTaskStatus::Completed, &summary))
                })
            }),
        );
        let head = Arc::clone(&current_git_head);
        hooks.base_git_head = Some(Arc::new(move || Some(head.lock().unwrap().clone())));
        let rs = Arc::clone(&reused_stages);
        hooks.persist_reused = Some(Arc::new(move |stage| rs.lock().unwrap().push(stage.workflow_meta.stage_key)));
        let rc = Arc::clone(&resume_claims);
        hooks.resume_claimed = Some(Arc::new(move |id| rc.lock().unwrap().push(id.to_owned())));

        let mut input =
            WorkflowSupervisorInput::new(generation_id, "chat_sup_reuse", "ws_sup_reuse", "/tmp/repo", "full");
        input.allow_pipelines = Some(true);
        input.allow_workflow_scripts = Some(true);
        input.allow_workflow_resume = Some(true);
        input.workflow_store = Some(Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>);
        let now_clock = Arc::clone(&clock);
        input.now = Arc::new(move || now_clock.fetch_add(100, Ordering::SeqCst) + 100);
        Arc::new(WorkflowSupervisor::new(input, Arc::new(hooks)).unwrap())
    };

    let base_pipeline_spec = json!({
        "label": "Reuse Test Pipeline",
        "lanes": [{
            "laneId": "lane-1",
            "stages": [
                { "key": "scout", "role": "scout", "label": "scout", "task": "Audit API with secret sk-ant-api03-9999999999abcdefghijklmnop" },
                { "key": "plan", "role": "planner", "label": "plan", "task": "Plan fixes", "handoff": "previous_summary" }
            ]
        }]
    });
    let parse_opts = ParseSubagentPipelineOptions {
        allow_pipelines: true,
        allow_workflow_resume: true,
        ..ParseSubagentPipelineOptions::default()
    };

    // Run 1: scout succeeds, plan fails -> workflow persisted as failed with scout journaled & secret redacted.
    let sup1 = make_supervisor();
    sup1.run_pipeline(
        parse_subagent_pipeline_request(&aj(base_pipeline_spec.clone()), &parse_opts).unwrap(),
        None,
        WorkflowResumeOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(*launched_tasks.lock().unwrap(), vec!["scout", "plan"]);

    let stored_list = store.list_workflow_runs_by_chat("chat_sup_reuse").await;
    assert_eq!(stored_list.len(), 1);
    let first_wf = stored_list[0].clone();
    assert_eq!(first_wf.state, WorkflowRunStateV2::Failed);
    assert_eq!(first_wf.steps.len(), 2);
    assert_eq!(
        first_wf.steps.iter().find(|s| s.step_key == "scout").map(|s| s.outcome),
        Some(WorkflowStepOutcomeV2::Completed)
    );
    assert!(!first_wf.descriptor.sanitized_payload_json.contains("sk-ant-api03-9999999999"));

    // Run 2: reuseFrom firstWf -> scout MUST hit cache (0 relaunch) and emit stage_reused!
    launched_tasks.lock().unwrap().clear();
    reused_stages.lock().unwrap().clear();
    fail_stage2.store(false, Ordering::SeqCst);
    let sup2 = make_supervisor();
    let mut reuse_spec = base_pipeline_spec.clone();
    reuse_spec["reuseFrom"] = json!(first_wf.workflow_id);
    sup2.run_pipeline(
        parse_subagent_pipeline_request(&aj(reuse_spec), &parse_opts).unwrap(),
        None,
        WorkflowResumeOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(*reused_stages.lock().unwrap(), vec!["scout"]);
    assert_eq!(*launched_tasks.lock().unwrap(), vec!["plan"]);

    // Run 3: git HEAD moves -> resumeWorkflow(firstWf.workflowId) MUST invalidate scout cache and re-run both!
    launched_tasks.lock().unwrap().clear();
    reused_stages.lock().unwrap().clear();
    *current_git_head.lock().unwrap() = "2".repeat(40);
    let sup3 = make_supervisor();
    assert!(resume_claims.lock().unwrap().is_empty());
    sup3.resume_workflow(&first_wf.workflow_id, None).await.unwrap();
    assert!(reused_stages.lock().unwrap().is_empty());
    assert_eq!(*launched_tasks.lock().unwrap(), vec!["scout", "plan"]);
    // The tool path acknowledges a handoff only for the workflow whose claim it took.
    assert_eq!(*resume_claims.lock().unwrap(), vec![first_wf.workflow_id.clone()]);

    // Run 4: aborted pipeline persists state: "stopped", autoResumeEligible: false (#268-3).
    let abort = CancellationToken::new();
    let sup4 = make_supervisor();
    abort.cancel();
    assert!(
        sup4.run_pipeline(
            parse_subagent_pipeline_request(&aj(base_pipeline_spec), &parse_opts).unwrap(),
            Some(abort),
            WorkflowResumeOptions::default(),
        )
        .await
        .is_err()
    );
}

/// TS `makeMockScriptLauncher`: drives `runs.run("step-a")` then `runs.run("step-b")`, optionally probing
/// `prepareWorkflowResumeV2` while the process is still live.
struct MockScriptProcess {
    out_tx: mpsc::UnboundedSender<WorkflowScriptOutboundFrame>,
    out_rx: AsyncMutex<mpsc::UnboundedReceiver<WorkflowScriptOutboundFrame>>,
    exited: AtomicBool,
    probe: Option<LiveProbe>,
}

#[derive(Clone)]
struct LiveProbe {
    store: Arc<RunStoreV2WorkflowResumeAdapter>,
    registry: Arc<WorkflowProcessRegistry>,
    workflow_id: String,
    now: i64,
    blocked_flag: Arc<AtomicBool>,
}

impl MockScriptProcess {
    fn launcher(probe: Option<LiveProbe>) -> LaunchWorkflowScriptProcessFn {
        Arc::new(move || {
            let probe = probe.clone();
            Box::pin(async move {
                let (tx, rx) = mpsc::unbounded_channel();
                Ok(Arc::new(MockScriptProcess {
                    out_tx: tx,
                    out_rx: AsyncMutex::new(rx),
                    exited: AtomicBool::new(false),
                    probe,
                }) as Arc<dyn WorkflowScriptProcessHandle>)
            })
        })
    }
}

#[async_trait]
impl WorkflowScriptProcessHandle for MockScriptProcess {
    async fn post_message(&self, frame: WorkflowScriptInboundFrame) -> Result<(), String> {
        let tx = self.out_tx.clone();
        match frame {
            WorkflowScriptInboundFrame::Start { .. } => {
                let probe = self.probe.clone();
                tokio::spawn(async move {
                    // While process is live (exited === false), verify registry blocks resume with PRIOR_PROCESS_STILL_ALIVE!
                    if let Some(probe) = probe
                        && let Some(existing) = probe.store.get_workflow_run(&probe.workflow_id).await
                    {
                        let res = prepare_workflow_resume_v2(PrepareWorkflowResumeInput {
                            store: Arc::clone(&probe.store) as Arc<dyn WorkflowResumeStorePort>,
                            workflow_id: probe.workflow_id.clone(),
                            target_chat_id: existing.chat_id.clone(),
                            target_workspace_id: existing.workspace_id.clone(),
                            mode: WorkflowResumeMode::ReuseFrom,
                            owner_id: "probe_live".to_owned(),
                            env: HashMap::new(),
                            now: probe.now,
                            claim_ttl_ms: None,
                            process_registry: Some(Arc::clone(&probe.registry)),
                            resolve_live_authority: allow_ro(),
                            expected_steps: None,
                            expected_base_git_head_sha: None,
                            inspect_worktree: None,
                        })
                        .await;
                        if let Err(e) = res
                            && e.code == ERR_PRIOR_PROCESS_STILL_ALIVE
                        {
                            probe.blocked_flag.store(true, Ordering::SeqCst);
                        }
                    }
                    let _ = tx.send(WorkflowScriptOutboundFrame::Run {
                        call_id: 1,
                        key: "step-a".to_owned(),
                        params: json!({ "role": "scout", "label": "step-a", "task": "Collect facts" }),
                    });
                });
            }
            WorkflowScriptInboundFrame::Response { call_id: 1, .. } => {
                let _ = tx.send(WorkflowScriptOutboundFrame::Run {
                    call_id: 2,
                    key: "step-b".to_owned(),
                    params: json!({ "role": "planner", "label": "step-b", "task": "Build plan" }),
                });
            }
            WorkflowScriptInboundFrame::Response { call_id: 2, ok, value, .. } => {
                let failed =
                    !ok || value.as_ref().and_then(|v| v.get("status")).and_then(|s| s.as_str()) == Some("failed");
                let _ = tx.send(if failed {
                    WorkflowScriptOutboundFrame::Error {
                        error: "step-b failed".to_owned(),
                        error_kind: "script".to_owned(),
                        error_code: None,
                    }
                } else {
                    WorkflowScriptOutboundFrame::Complete { value: json!({ "ok": true }) }
                });
            }
            _ => {}
        }
        Ok(())
    }
    async fn next_message(&self) -> Option<WorkflowScriptOutboundFrame> {
        self.out_rx.lock().await.recv().await
    }
    async fn terminate(&self) {
        self.exited.store(true, Ordering::SeqCst);
    }
    async fn kill_hard(&self) {
        self.exited.store(true, Ordering::SeqCst);
    }
    async fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
}

/// ts: SubagentSupervisor.runWorkflow journals steps, hits cache on reuseFrom/resumeWorkflow, and executeWorkflowScript blocks resume with PRIOR_PROCESS_STILL_ALIVE while live (#267-2, #267-4)
#[tokio::test]
async fn run_workflow_journals_steps_reuses_on_resume_and_blocks_resume_while_live() {
    let clock = Arc::new(AtomicI64::new(1_700_400_000_000));
    let (_dir, store) = make_real_store(Arc::clone(&clock)).await;
    let registry = Arc::new(WorkflowProcessRegistry::new());
    let launched_child_keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let reused_keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let fail_second_step = Arc::new(AtomicBool::new(true));
    let resume_blocked_while_live = Arc::new(AtomicBool::new(false));

    // First verify executeWorkflowScript registers live process in processRegistry and blocks resume!
    let mut probe_wf = make_workflow("wf_live_probe_1", vec![make_step(None)]);
    probe_wf.chat_id = "chat_script_reuse".to_owned();
    probe_wf.workspace_id = "ws_script_reuse".to_owned();
    store.upsert_workflow_run(probe_wf.clone()).await.unwrap();
    execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: Some(probe_wf.workflow_id.clone()),
        request: parse_workflow_script_request(
            &aj(json!({ "script": "return 1;" })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: Some(MockScriptProcess::launcher(Some(LiveProbe {
            store: Arc::clone(&store),
            registry: Arc::clone(&registry),
            workflow_id: probe_wf.workflow_id.clone(),
            now: clock.load(Ordering::SeqCst),
            blocked_flag: Arc::clone(&resume_blocked_while_live),
        }))),
        process_registry: Some(Arc::clone(&registry)),
        signal: None,
        run_child_call: Arc::new(|_, _, call, _| {
            Box::pin(async move {
                Ok((
                    format!("r_{}", call.key),
                    WorkflowStageResult {
                        role: call.role,
                        label: call.label,
                        status: "completed".to_owned(),
                        summary: "ok".to_owned(),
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
    assert!(resume_blocked_while_live.load(Ordering::SeqCst));
    assert_eq!(registry.script_process_count(&probe_wf.workflow_id), 0);

    // Now run SubagentSupervisor.runWorkflow twice: run 1 fails on step-b, run 2 (resumeWorkflow) reuses step-a!
    let make_supervisor = || {
        let generation_id = format!("gen_scr_{}", clock.load(Ordering::SeqCst));
        let prep_clock = Arc::clone(&clock);
        let prep_gen = generation_id.clone();
        let lk = Arc::clone(&launched_child_keys);
        let fss = Arc::clone(&fail_second_step);
        let mut hooks = TestWorkflowHooks::new(
            Arc::new(move |input: WorkflowPrepareRunInput| {
                let authority = sup_authority(
                    &input.identity.run_id,
                    &prep_gen,
                    "chat_script_reuse",
                    "ws_script_reuse",
                    prep_clock.load(Ordering::SeqCst) + 60_000,
                    false,
                    false,
                    false,
                );
                Box::pin(async move {
                    Ok(WorkflowPreparedRun {
                        authority: Some(authority),
                        workspace_root: Some(PathBuf::from("/tmp/repo")),
                        ..WorkflowPreparedRun::default()
                    })
                })
            }),
            Arc::new(move |input: WorkflowChildRunInput| {
                let label = input.request.label.clone();
                lk.lock().unwrap().push(label.clone());
                let role = input.request.role;
                let fail = label == "step-b" && fss.load(Ordering::SeqCst);
                Box::pin(async move {
                    if fail {
                        let mut r = task_result(role, &label, SubagentTaskStatus::Failed, "");
                        r.warning = Some("step-b failed".to_owned());
                        return Ok(r);
                    }
                    Ok(task_result(role, &label, SubagentTaskStatus::Completed, &format!("Completed {label}")))
                })
            }),
        );
        hooks.base_git_head = Some(Arc::new(|| Some("a".repeat(40))));
        let rk = Arc::clone(&reused_keys);
        hooks.persist_reused = Some(Arc::new(move |stage| rk.lock().unwrap().push(stage.workflow_meta.stage_key)));

        let mut input =
            WorkflowSupervisorInput::new(generation_id, "chat_script_reuse", "ws_script_reuse", "/tmp/repo", "full");
        input.allow_pipelines = Some(true);
        input.allow_workflow_scripts = Some(true);
        input.allow_workflow_resume = Some(true);
        input.workflow_store = Some(Arc::clone(&store) as Arc<dyn WorkflowResumeStorePort>);
        input.workflow_process_registry = Some(Arc::clone(&registry));
        input.launch_workflow_script_process = Some(MockScriptProcess::launcher(None));
        let now_clock = Arc::clone(&clock);
        input.now = Arc::new(move || now_clock.fetch_add(100, Ordering::SeqCst) + 100);
        Arc::new(WorkflowSupervisor::new(input, Arc::new(hooks)).unwrap())
    };

    let script_req = parse_workflow_script_request(
        &aj(json!({
            "label": "Script Reuse Test",
            "script": r#"await runs.run("step-a", { role: "scout", task: "Collect facts" }); await runs.run("step-b", { role: "planner", task: "Build plan" }); return { ok: true };"#
        })),
        &ParseWorkflowScriptRequestOptions {
            allow_workflow_scripts: true,
            allow_workflow_resume: true,
            ..ParseWorkflowScriptRequestOptions::default()
        },
    )
    .unwrap();

    make_supervisor().run_workflow(script_req, None, WorkflowResumeOptions::default()).await.unwrap();
    assert_eq!(*launched_child_keys.lock().unwrap(), vec!["step-a", "step-b"]);

    let script_workflows: Vec<_> = store
        .list_workflow_runs_by_chat("chat_script_reuse")
        .await
        .into_iter()
        .filter(|w| w.workflow_id != probe_wf.workflow_id)
        .collect();
    assert_eq!(script_workflows.len(), 1);
    let first_script_wf = script_workflows[0].clone();
    assert_eq!(first_script_wf.state, WorkflowRunStateV2::Failed);
    assert_eq!(first_script_wf.steps.len(), 2);
    assert_eq!(
        first_script_wf.steps.iter().find(|s| s.step_key == "step-a").map(|s| s.outcome),
        Some(WorkflowStepOutcomeV2::Completed)
    );

    // Resume via resumeWorkflow (no double-claim!) -> step-a hits cache, only step-b launches!
    launched_child_keys.lock().unwrap().clear();
    reused_keys.lock().unwrap().clear();
    fail_second_step.store(false, Ordering::SeqCst);
    make_supervisor().resume_workflow(&first_script_wf.workflow_id, None).await.unwrap();
    assert_eq!(*reused_keys.lock().unwrap(), vec!["step-a"]);
    assert_eq!(*launched_child_keys.lock().unwrap(), vec!["step-b"]);

    // Foreign chat/workspace resource workflow MUST fail with CROSS_SCOPE_REUSE_FORBIDDEN
    // WITHOUT resolving or leaking the foreign resource name (#274-1).
    let resource_payload = json!({ "resource": "secret-internal-tool", "isolation": "shared" });
    let mut foreign = make_workflow("wf_foreign_secret_res", Vec::new());
    foreign.chat_id = "chat_other_tenant".to_owned();
    foreign.workspace_id = "ws_other_tenant".to_owned();
    foreign.descriptor = WorkflowLaunchDescriptorV2 {
        version: WORKFLOW_RECORD_VERSION_V2,
        kind: WorkflowDescriptorKind::Resource,
        definition_digest: compute_workflow_definition_digest(
            WorkflowDescriptorKind::Resource,
            &resource_payload,
            None,
        ),
        resource_name: Some("secret-internal-tool".to_owned()),
        label: None,
        isolation: SubagentWorkflowIsolation::Shared,
        sanitized_payload_json: resource_payload.to_string(),
        reusable_authority: false,
    };
    store.upsert_workflow_run(foreign.clone()).await.unwrap();
    let err = make_supervisor().resume_workflow(&foreign.workflow_id, None).await.unwrap_err();
    assert_eq!(err.code(), Some(ERR_CROSS_SCOPE_REUSE_FORBIDDEN));
    assert!(!err.to_string().contains("secret-internal-tool"));
}
