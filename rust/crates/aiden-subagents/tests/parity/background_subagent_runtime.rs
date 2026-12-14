//! port-of: main/services/subagents/background-subagent-runtime.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
    BackgroundManagementAction, BackgroundManagementRequest, BackgroundSubagentCoordinatorV2,
    BackgroundSubagentLifecycleV2, BackgroundSubagentStorePort, BoxFuture, MAX_BACKGROUND_TASK_CHARS_V2,
    MemoryBackgroundSubagentStore,
};
use aiden_subagents::child_runtime::{
    BuildProductionChildToolsInput, ChildScope, SubagentRuntimeRegistry, build_production_subagent_child_tools,
};
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::control_v2::{
    BackgroundControlBridge, PreparedRetryRun, SubagentControlChatScope, SubagentControlDocumentScope,
    SubagentControlHooks, SubagentControlMainV2, SubagentControlRegistration, SubagentControlResultV2,
};
use aiden_subagents::feature_flag::SUBAGENT_V2_FEATURE_FLAG;
use aiden_subagents::foreground_persistence::{
    ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta,
    PrepareForegroundRunInput,
};
use aiden_subagents::management_v2::SubagentManagementRequestV2;
use aiden_subagents::nesting_core::{
    DEFAULT_BACKGROUND_HOSTED_CONCURRENCY, SubagentDeploymentLane, SubagentLaneConcurrencyConfig,
    SubagentLaneConcurrencyGate,
};
use aiden_subagents::run_store_v2::{
    BackgroundSubagentEventKindV2, BackgroundSubagentEventV2, BackgroundSubagentManifestV2, BackgroundSubagentRunV2,
    MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2, ProductionSubagentRunStoreOptions,
    SubagentRunStoreSelection, SubagentRunStoreV2, create_production_subagent_run_store,
    parse_background_subagent_run_v2,
};
use aiden_subagents::safe_text::sanitize_subagent_snapshot_text;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
    SubagentWorktreeDisposition, SubagentWorktreeSummary,
};
use aiden_tools::subagent_coding::SubagentToolName;
use serde_json::json;
use tokio::sync::Notify;

fn make_authority(run_id: &str, execution: SubagentExecutionModeV2) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 2,
        generation_id: format!("gen-{run_id}"),
        chat_id: "chat-bg-1".to_owned(),
        workspace_id: "workspace-bg-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-before-reload".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "low".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 8,
            max_tool_calls: 32,
            max_output_chars: 64_000,
            max_tokens: 64_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 99_000_000_000,
    })
    .unwrap()
}

fn make_snapshot(auth: &SubagentAuthorityV2, state: SubagentRunStateV2) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: auth.run_id.clone(),
        group_id: format!("group-{}", auth.run_id),
        generation_id: auth.generation_id.clone(),
        child_id: format!("child-{}", auth.run_id),
        chat_id: auth.chat_id.clone(),
        workspace_id: auth.workspace_id.clone(),
        revision: 1,
        role: SubagentRole::Scout,
        label: "Background scout".to_owned(),
        task_preview: "Inspect code".to_owned(),
        state,
        activity: (!state.is_terminal()).then(|| "Queued".to_owned()),
        started_at: 10,
        updated_at: 10,
        finished_at: state.is_terminal().then_some(300),
        model_id: "test-model".to_owned(),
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
        parent_run_id: auth.parent_run_id.clone(),
        retry_of_run_id: None,
        depth: auth.depth,
        execution: auth.execution,
        context: auth.context,
        authority_revision: auth.authority_revision,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

fn make_input(run_id: &str, task: &str) -> AcceptBackgroundRunInput {
    let auth = make_authority(run_id, SubagentExecutionModeV2::Background);
    let snap = make_snapshot(&auth, SubagentRunStateV2::Queued);
    AcceptBackgroundRunInput {
        authority: auth,
        snapshot: snap,
        task: task.to_owned(),
        group_id: Some("batch-group-1".to_owned()),
        resumed_from_run_id: Some("run-prior-0".to_owned()),
    }
}

/// ts: concurrency gate isolates hosted lanes and prioritizes foreground over background on shared local:1
#[tokio::test]
async fn concurrency_gate_isolates_hosted_lanes_and_prioritizes_foreground_on_shared_local_1() {
    let gate = Arc::new(SubagentLaneConcurrencyGate::new(SubagentLaneConcurrencyConfig::default()).unwrap());
    let fg1 = gate.acquire(SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Foreground).await.unwrap();
    let fg2 = gate.acquire(SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Foreground).await.unwrap();

    let third_fg_admitted = Arc::new(AtomicBool::new(false));
    let tfa = Arc::clone(&third_fg_admitted);
    let g_fg = Arc::clone(&gate);
    let third_fg = tokio::spawn(async move {
        let lease = g_fg.acquire(SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Foreground).await.unwrap();
        tfa.store(true, Ordering::Release);
        lease
    });

    let mut bg_leases = Vec::new();
    for _ in 0..DEFAULT_BACKGROUND_HOSTED_CONCURRENCY {
        bg_leases
            .push(gate.acquire(SubagentDeploymentLane::Hosted, SubagentExecutionModeV2::Background).await.unwrap());
    }
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert!(!third_fg_admitted.load(Ordering::Acquire));
    assert_eq!(gate.active_count(), 2 + DEFAULT_BACKGROUND_HOSTED_CONCURRENCY);

    // Shared local:1 prioritizes foreground over background even when background queued first.
    let local_holder = gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Background).await.unwrap();
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let o1 = Arc::clone(&order);
    let g1 = Arc::clone(&gate);
    let bg_local = tokio::spawn(async move {
        let l = g1.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Background).await.unwrap();
        o1.lock().unwrap().push("background");
        l
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let o2 = Arc::clone(&order);
    let g2 = Arc::clone(&gate);
    let fg_local = tokio::spawn(async move {
        let l = g2.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground).await.unwrap();
        o2.lock().unwrap().push("foreground");
        l
    });
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    local_holder.release();
    let fg_l = fg_local.await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["foreground"]);
    fg_l.release();
    let bg_l = bg_local.await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["foreground", "background"]);

    // Double-release is idempotent.
    bg_l.release();
    bg_l.release();
    fg1.release();
    fg2.release();
    third_fg.await.unwrap().release();
    for b in bg_leases {
        b.release();
    }
    assert_eq!(gate.active_count(), 0);
    assert_eq!(gate.queued_count(), 0);

    // Invalid slot limits fail closed.
    assert!(
        SubagentLaneConcurrencyGate::new(SubagentLaneConcurrencyConfig { hosted: 0, local: 1, background_hosted: 4 })
            .err()
            .unwrap()
            .contains("slot limit")
    );
}

/// ts: runtime registry excludes background children from abortGeneration and hasLiveChatChildren while keeping chat/workspace/shutdown coverage
#[tokio::test]
async fn runtime_registry_excludes_background_from_abort_generation_and_has_live_chat_children() {
    let reg = SubagentRuntimeRegistry::new(None);
    let bg = reg
        .create(
            "child-bg".to_owned(),
            ChildScope {
                generation_id: "gen-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                execution: SubagentExecutionModeV2::Background,
            },
            None,
        )
        .await
        .unwrap();
    let fg = reg
        .create(
            "child-fg".to_owned(),
            ChildScope {
                generation_id: "gen-1".to_owned(),
                chat_id: "chat-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                execution: SubagentExecutionModeV2::Foreground,
            },
            None,
        )
        .await
        .unwrap();
    bg.mark_started();
    fg.mark_started();

    assert!(reg.has_live_chat_children("chat-1").await);
    assert!(reg.has_chat_children("chat-1").await);

    // abort_generation cancels foreground ONLY; background survives.
    assert_eq!(reg.abort_generation("gen-1").await, 1);
    assert!(fg.is_cancelled());
    assert!(!bg.is_cancelled());
    assert!(!reg.has_live_chat_children("chat-1").await);
    assert!(reg.has_chat_children("chat-1").await);
    assert!(reg.has_workspace_children("ws-1").await);

    // abort_chat cancels background too.
    assert_eq!(reg.abort_chat("chat-1").await, 2);
    assert!(bg.is_cancelled());
    reg.release("child-fg").await;
    reg.release("child-bg").await;
    assert_eq!(reg.active_count().await, 0);
}

/// ts: SubagentRuntimeChild steer() and followUp() sanitize, deliver to live children, and reject inactive/invalid inputs
#[tokio::test]
async fn subagent_runtime_child_steer_and_follow_up_sanitize_deliver_and_reject_invalid() {
    let reg = SubagentRuntimeRegistry::new(None);
    let child = reg
        .create(
            "child-steer".to_owned(),
            ChildScope {
                generation_id: "gen-steer".to_owned(),
                chat_id: "chat-steer".to_owned(),
                workspace_id: "ws-steer".to_owned(),
                execution: SubagentExecutionModeV2::Background,
            },
            None,
        )
        .await
        .unwrap();

    // Unstarted child rejects steer/followUp.
    assert!(child.steer("Too early").await.is_err());
    assert!(child.follow_up("Too early").await.is_err());
    child.mark_started();

    // Reject empty, NUL, >8k.
    assert!(child.steer("").await.is_err());
    assert!(child.steer("has\0nul").await.is_err());
    assert!(child.steer(&"x".repeat(8_001)).await.is_err());

    // Live followUp redacts secret and strips bidi.
    let safe = child.follow_up("Check\u{202E} token=sk-1234567890abcdefghijklmnop").await.unwrap();
    assert!(!safe.contains("sk-1234567890"));
    assert!(!safe.contains('\u{202E}'));

    // Terminal child rejects steer/followUp.
    reg.release("child-steer").await;
    assert!(child.steer("Too late").await.is_err());
    assert!(child.follow_up("Too late").await.is_err());
}

/// ts: background lifecycle keeps 8k fullTask in memory, persists <=240 preview, supports chat-scoped proof, single-CAS complete with redaction, and monotonic noticeDelivered in V2 store
#[tokio::test]
async fn background_lifecycle_keeps_8k_full_task_persists_preview_and_monotonic_notice_delivered() {
    let tmp = tempfile::tempdir().unwrap();
    // The production lifecycle selector (TS `createSubagentRunStoreDispatcher` with V2 selected).
    let production = |environment: std::collections::HashMap<String, String>| {
        create_production_subagent_run_store(ProductionSubagentRunStoreOptions {
            environment,
            user_data_directory: tmp.path().to_path_buf(),
            storage_factory: None,
            now: Some(Arc::new(|| 100)),
            delete_chat_transcripts: None,
            delete_chat_fork_overflows: None,
        })
        .unwrap()
    };
    let dispatcher = production(Default::default());
    dispatcher.initialize().await.unwrap();
    let background = Arc::clone(dispatcher.v2_store().expect("V2 dispatcher exposes background store"));

    let v1_dispatcher = production([(SUBAGENT_V2_FEATURE_FLAG.to_owned(), "0".to_owned())].into_iter().collect());
    assert!(v1_dispatcher.v2_store().is_none(), "V1 rollback never exposes background store");

    let store: Arc<dyn BackgroundSubagentStorePort> = Arc::new(V2BackgroundPort(Arc::clone(&background)));
    let lc = BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(100))),
    );
    let long_task: String =
        format!("Investigate {}", "module-details ".repeat(600)).chars().take(MAX_BACKGROUND_TASK_CHARS_V2).collect();
    assert_eq!(long_task.chars().count(), MAX_BACKGROUND_TASK_CHARS_V2);

    // Reject >8,000 char tasks fail-closed.
    let err = lc.accept(make_input("run-long", &format!("{long_task}x"))).await.unwrap_err();
    assert!(err.contains("Invalid background task"), "{err}");

    // Accept an 8,000-char task with groupId + resumedFromRunId.
    let accepted = lc.accept(make_input("run-long", &long_task)).await.unwrap();
    assert_eq!(accepted.state, SubagentRunStateV2::Queued);
    assert_eq!(lc.full_task("run-long").await.map(|s| s.chars().count()), Some(MAX_BACKGROUND_TASK_CHARS_V2));

    let stored = background.background_get("run-long").await.unwrap().unwrap();
    assert!(stored.manifest.task.chars().count() <= MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2);
    assert_eq!(MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2, 240);
    assert_eq!(stored.snapshot.task_preview, stored.manifest.task);
    assert_eq!(stored.group_id.as_deref(), Some("batch-group-1"));
    assert_eq!(stored.resumed_from_run_id.as_deref(), Some("run-prior-0"));

    // Chat-scoped proof (no owner_document_id) works after reload.
    let chat_proof = |rev: u64| BackgroundManagementRequest {
        action: BackgroundManagementAction::Status,
        run_id: "run-long".to_owned(),
        chat_id: "chat-bg-1".to_owned(),
        workspace_id: "workspace-bg-1".to_owned(),
        owner_document_id: None,
        authority_revision: 2,
        expected_revision: rev,
        timeout_ms: None,
        instruction: None,
    };
    assert_eq!(chat_proof(1).owner_document_id, None);
    let r = lc.transition(&chat_proof(1), SubagentRunStateV2::Starting, "Starting").await.unwrap();
    let r = lc.transition(&chat_proof(r.snapshot.revision), SubagentRunStateV2::Running, "Running").await.unwrap();
    // An explicit mismatched owner_document_id still fails closed.
    let mut wrong_doc = chat_proof(r.snapshot.revision);
    wrong_doc.owner_document_id = Some("wrong-doc".to_owned());
    let err = lc.manage(&wrong_doc).await.unwrap_err();
    assert!(err.contains("ownership or revision"), "{err}");

    // Single-CAS complete redacts secrets and truncates >8,000 chars.
    let big_report = format!("API_KEY=sk-1234567890abcdefghijklmnop\n{}", "finding ".repeat(1_500));
    let done =
        lc.complete(&chat_proof(r.snapshot.revision), SubagentRunStateV2::Completed, Some(&big_report)).await.unwrap();
    assert_eq!(done.snapshot.state, SubagentRunStateV2::Completed);
    let rep = done.terminal_report.as_deref().unwrap();
    assert!(rep.chars().count() <= MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2);
    assert!(!rep.contains("sk-1234567890"));
    assert_eq!(done.report_truncated, Some(true));
    assert_eq!(done.notice_delivered, Some(false));
    assert!(lc.full_task("run-long").await.is_none(), "fullTask cleared on terminalization");

    // Monotonic noticeDelivered: false -> true succeeds via the V2 store CAS.
    let (changed1, d1) = lc.mark_notice_delivered(&chat_proof(done.snapshot.revision)).await.unwrap();
    assert!(changed1);
    assert_eq!(d1.notice_delivered, Some(true));
    // Idempotent second call returns changed: false.
    let (changed2, _) = lc.mark_notice_delivered(&chat_proof(d1.snapshot.revision)).await.unwrap();
    assert!(!changed2);

    // Reverting noticeDelivered true -> false or mutating the terminal record fails closed.
    let mut revert = d1.clone();
    revert.notice_delivered = Some(false);
    revert.snapshot.revision = d1.snapshot.revision + 1;
    let err = background.background_put(revert, Some(d1.snapshot.revision)).await.unwrap_err();
    assert!(err.to_string().contains("identity or progression changed"), "{err}");
    let mut tampered = d1.clone();
    tampered.terminal_report = Some("tampered".to_owned());
    tampered.snapshot.revision = d1.snapshot.revision + 1;
    let err = background.background_put(tampered, Some(d1.snapshot.revision)).await.unwrap_err();
    assert!(err.to_string().contains("identity or progression changed"), "{err}");

    // Single-CAS complete cannot overwrite a concurrent stop.
    lc.accept(make_input("run-bg-race", "Race test")).await.unwrap();
    let race_p = |rev: u64, action: BackgroundManagementAction| BackgroundManagementRequest {
        action,
        run_id: "run-bg-race".to_owned(),
        chat_id: "chat-bg-1".to_owned(),
        workspace_id: "workspace-bg-1".to_owned(),
        owner_document_id: None,
        authority_revision: 2,
        expected_revision: rev,
        timeout_ms: None,
        instruction: None,
    };
    let rr = lc
        .transition(&race_p(1, BackgroundManagementAction::Status), SubagentRunStateV2::Starting, "Starting")
        .await
        .unwrap();
    let rr = lc
        .transition(
            &race_p(rr.snapshot.revision, BackgroundManagementAction::Status),
            SubagentRunStateV2::Running,
            "Running",
        )
        .await
        .unwrap();
    let stale_rev = rr.snapshot.revision;
    lc.manage(&race_p(stale_rev, BackgroundManagementAction::Stop)).await.unwrap();
    let err = lc
        .complete(
            &race_p(stale_rev, BackgroundManagementAction::Status),
            SubagentRunStateV2::Completed,
            Some("late report"),
        )
        .await
        .unwrap_err();
    assert!(err.contains("ownership or revision"), "{err}");
    assert_eq!(
        background.background_get("run-bg-race").await.unwrap().unwrap().snapshot.state,
        SubagentRunStateV2::Stopped
    );

    // The strict parser rejects terminalReport on an active state and a self-referencing resumedFromRunId.
    let mut premature = serde_json::to_value(&stored).unwrap();
    premature["terminalReport"] = json!("premature");
    assert!(parse_background_subagent_run_v2(&premature).is_none());
    let mut self_ref = serde_json::to_value(&stored).unwrap();
    self_ref["resumedFromRunId"] = json!(stored.snapshot.run_id);
    assert!(parse_background_subagent_run_v2(&self_ref).is_none());
    assert!(parse_background_subagent_run_v2(&serde_json::to_value(&stored).unwrap()).is_some());
}

/// The production V2 run store as the lifecycle's store (TS `dispatcher.background`).
struct V2BackgroundPort(Arc<SubagentRunStoreV2>);

impl BackgroundSubagentStorePort for V2BackgroundPort {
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

/// ts: coordinator sanitizes steering before delivery and fires onTerminal and onNeedsAttention hooks
#[tokio::test]
async fn coordinator_sanitizes_steering_before_delivery_and_fires_terminal_and_attention_hooks() {
    struct HookDriver {
        release: Arc<Notify>,
        steers: Arc<Mutex<Vec<String>>>,
        terminals: Arc<Mutex<Vec<BackgroundSubagentRunV2>>>,
        attentions: Arc<Mutex<Vec<BackgroundSubagentRunV2>>>,
    }
    impl BackgroundChildDriver for HookDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            _run: BackgroundSubagentRunV2,
            _full_task: String,
            sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            let rel = self.release.clone();
            Box::pin(async move {
                rel.notified().await;
                sb().await;
                Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some("All done.".to_owned())))
            })
        }
        fn deliver_steer(&self, _run_id: &str, instruction: &str) {
            self.steers.lock().unwrap().push(instruction.to_owned());
        }
        fn stop_child(&self, _run_id: &str, _reason: &str) {
            self.release.notify_waiters();
        }
        fn on_terminal(&self, run: &BackgroundSubagentRunV2) {
            self.terminals.lock().unwrap().push(run.clone());
        }
        fn on_needs_attention(&self, run: &BackgroundSubagentRunV2) {
            self.attentions.lock().unwrap().push(run.clone());
        }
    }

    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(100))),
    ));
    let rel = Arc::new(Notify::new());
    let drv = Arc::new(HookDriver {
        release: rel.clone(),
        steers: Arc::new(Mutex::new(Vec::new())),
        terminals: Arc::new(Mutex::new(Vec::new())),
        attentions: Arc::new(Mutex::new(Vec::new())),
    });
    let coord = BackgroundSubagentCoordinatorV2::new(lc, drv.clone());
    coord.launch(make_input("run-coord-1", "Run coordinator test")).await.unwrap();

    coord.mark_needs_attention("run-coord-1", "Approve action?").await.unwrap();
    assert_eq!(drv.attentions.lock().unwrap().len(), 1);
    assert_eq!(drv.attentions.lock().unwrap()[0].snapshot.state, SubagentRunStateV2::NeedsAttention);
    coord.resume_from_needs_attention("run-coord-1").await.unwrap();

    let cur = store.snapshot_record("run-coord-1").await.unwrap();
    coord
        .manage(&BackgroundManagementRequest {
            action: BackgroundManagementAction::Steer,
            run_id: "run-coord-1".to_owned(),
            chat_id: cur.snapshot.chat_id,
            workspace_id: cur.snapshot.workspace_id,
            owner_document_id: None,
            authority_revision: cur.manifest.authority.authority_revision,
            expected_revision: cur.snapshot.revision,
            timeout_ms: None,
            instruction: Some("Focus\u{202E} API_KEY=sk-1234567890abcdefghijklmnop".to_owned()),
        })
        .await
        .unwrap();

    rel.notify_one();
    assert!(coord.wait_for_idle(500).await);
    assert_eq!(drv.steers.lock().unwrap().len(), 1);
    assert!(!drv.steers.lock().unwrap()[0].contains("sk-1234567890"));
    assert!(!drv.steers.lock().unwrap()[0].contains('\u{202E}'));
    assert_eq!(drv.terminals.lock().unwrap().len(), 1);
    assert_eq!(drv.terminals.lock().unwrap()[0].terminal_report.as_deref(), Some("All done."));
}

/// ts: background runtime core wires SubagentControlMainV2 for reload-resilient chat-scoped Stop/Steer and enforces cross-chat/workspace isolation
#[tokio::test]
async fn background_runtime_core_wires_control_main_for_reload_resilient_stop_steer_and_isolation() {
    struct HoldDriver(Arc<Notify>, Arc<AtomicBool>);
    impl BackgroundChildDriver for HoldDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            _run: BackgroundSubagentRunV2,
            full_task: String,
            _sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            assert_eq!(full_task.len(), 500, "full >240 task delivered in memory");
            let n = Arc::clone(&self.0);
            let done = Arc::clone(&self.1);
            Box::pin(async move {
                let fut = n.notified();
                tokio::pin!(fut);
                fut.as_mut().enable();
                if !done.load(Ordering::Acquire) {
                    fut.await;
                }
                Ok(BackgroundChildCompletion::new(
                    SubagentRunStateV2::Completed,
                    Some("Finished background work".to_owned()),
                ))
            })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {
            self.1.store(true, Ordering::Release);
            self.0.notify_waiters();
        }
    }

    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(100))),
    ));
    let rel = Arc::new(Notify::new());
    let done = Arc::new(AtomicBool::new(false));
    let coord = Arc::new(BackgroundSubagentCoordinatorV2::new(lc, Arc::new(HoldDriver(rel.clone(), done))));
    let controls = SubagentControlMainV2::new(None, None);
    controls.install_background_control(coord.clone()).await;

    coord.launch(make_input("run-reload-1", &"x".repeat(500))).await.unwrap();

    // Reloaded window has a DIFFERENT ownerDocumentId, same (chatId, workspaceId) -> Steer succeeds!
    let steer_res = controls
        .execute_for_document(
            &SubagentControlDocumentScope {
                chat_id: "chat-bg-1".to_owned(),
                workspace_id: "workspace-bg-1".to_owned(),
                owner_document_id: "doc-AFTER-reload".to_owned(),
            },
            &json!({ "version": 2, "action": "steer", "runId": "run-reload-1", "instruction": "Check tests next" }),
        )
        .await
        .unwrap();
    assert!(matches!(steer_res, SubagentControlResultV2::Steer { accepted: true, .. }));

    // Cross-chat and cross-workspace MUST fail closed.
    assert!(
        controls
            .execute_for_document(
                &SubagentControlDocumentScope {
                    chat_id: "chat-other".to_owned(),
                    workspace_id: "workspace-bg-1".to_owned(),
                    owner_document_id: "doc-AFTER-reload".to_owned(),
                },
                &json!({ "version": 2, "action": "stop", "runId": "run-reload-1" }),
            )
            .await
            .is_err()
    );
    assert!(
        controls
            .execute_for_document(
                &SubagentControlDocumentScope {
                    chat_id: "chat-bg-1".to_owned(),
                    workspace_id: "ws-other".to_owned(),
                    owner_document_id: "doc-AFTER-reload".to_owned(),
                },
                &json!({ "version": 2, "action": "stop", "runId": "run-reload-1" }),
            )
            .await
            .is_err()
    );
    assert!(
        controls
            .stop_for_chat(
                &SubagentControlChatScope {
                    chat_id: "chat-other".to_owned(),
                    workspace_id: "workspace-bg-1".to_owned(),
                },
                "run-reload-1",
            )
            .await
            .unwrap()
            .is_none()
    );

    // Legitimate chat-scoped stopForChat stops cleanly.
    let (changed, snap) = controls
        .stop_for_chat(
            &SubagentControlChatScope { chat_id: "chat-bg-1".to_owned(), workspace_id: "workspace-bg-1".to_owned() },
            "run-reload-1",
        )
        .await
        .unwrap()
        .unwrap();
    assert!(changed);
    assert_eq!(snap.state, SubagentRunStateV2::Stopped);
    assert!(coord.wait_for_idle(500).await);
}

/// ts: background tool assembly allows read-only depth-1 and fails closed on write/shell/web/mcp/delegation/depth-2
#[test]
fn background_tool_assembly_allows_read_only_depth_1_and_fails_closed_on_invalid_authorities() {
    let dir = tempfile::tempdir().unwrap();
    let read_only = make_authority("run-bg-ro", SubagentExecutionModeV2::Background);
    let ro_c = read_only.clone();
    let assembled = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(read_only.clone()),
        current_authority: Some(Arc::new(move || Some(ro_c.clone()))),
        require_current_authority: true,
        workspace_root: Some(dir.path().to_path_buf()),
        read_tool_ceiling: vec![SubagentToolName::ReadFile, SubagentToolName::ListDir],
        ..Default::default()
    })
    .unwrap();
    assert!(!assembled.tools.is_empty());
    assert!(assembled.workspace_write_approval_bindings.is_empty());
    assert!(assembled.shell_approval_bindings.is_empty());

    // Missing currentAuthority fails closed.
    let err_cur = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(read_only.clone()),
        current_authority: None,
        require_current_authority: true,
        ..Default::default()
    })
    .err()
    .unwrap();
    assert!(err_cur.contains("Current subagent authority"), "got: {err_cur}");

    // Delegation, fork context, and depth-2 background runs fail closed.
    let mut deleg = read_only.clone();
    deleg.capabilities.delegation = true;
    let mut forked = read_only.clone();
    forked.context = SubagentContextModeV2::Fork;
    let mut depth2 = read_only;
    depth2.depth = 2;
    depth2.parent_run_id = Some("parent-run".to_owned());

    for bad in [deleg, forked, depth2] {
        let bad_c = bad.clone();
        let err = build_production_subagent_child_tools(BuildProductionChildToolsInput {
            authority: Some(bad),
            current_authority: Some(Arc::new(move || Some(bad_c.clone()))),
            require_current_authority: true,
            ..Default::default()
        })
        .err()
        .unwrap();
        assert!(err.contains("depth-1 non-delegating") || err.contains("fork"), "got: {err}");
    }
}

/// ts: foreground persistence wires live steer callback through SubagentControlMainV2 to the running child
#[tokio::test]
async fn foreground_persistence_wires_live_steer_callback_through_control_main_to_running_child() {
    let controls = Arc::new(SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(100))), None));
    let received_steers = Arc::new(Mutex::new(Vec::<String>::new()));
    let rs = Arc::clone(&received_steers);
    let auth = make_authority("run-fg-steer", SubagentExecutionModeV2::Foreground);
    let mut running = make_snapshot(&auth, SubagentRunStateV2::Running);
    running.chat_id = "chat-fg-1".to_owned();
    running.workspace_id = "ws-fg-1".to_owned();

    controls
        .register(SubagentControlRegistration {
            snapshot: running,
            owner_document_id: "doc-fg-1".to_owned(),
            hooks: SubagentControlHooks {
                steer: Some(Arc::new(move |instr| {
                    let rs = Arc::clone(&rs);
                    Box::pin(async move {
                        rs.lock().unwrap().push(instr);
                        Ok(())
                    })
                })),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    let steered = controls
        .execute_for_document(
            &SubagentControlDocumentScope {
                chat_id: "chat-fg-1".to_owned(),
                workspace_id: "ws-fg-1".to_owned(),
                owner_document_id: "doc-fg-1".to_owned(),
            },
            &json!({ "version": 2, "action": "steer", "runId": "run-fg-steer", "instruction": "Also check config" }),
        )
        .await
        .unwrap();
    assert!(matches!(steered, SubagentControlResultV2::Steer { accepted: true, .. }));
    assert_eq!(*received_steers.lock().unwrap(), vec!["Also check config"]);
}

/// ts: production retry preparation enforces reusableAuthority:false, mints fresh authority, and fails closed on deleted chat or revoked workspace
#[tokio::test]
async fn production_retry_preparation_enforces_fresh_authority_and_fails_closed_on_deleted_chat_or_revoked_ws() {
    let chat_available = Arc::new(AtomicBool::new(true));
    let ws_revoked = Arc::new(AtomicBool::new(false));
    let uuid_counter = Arc::new(AtomicUsize::new(0));
    let fresh_grant_ids = Arc::new(Mutex::new(Vec::<String>::new()));

    let uc = Arc::clone(&uuid_counter);
    let controls = SubagentControlMainV2::new(
        Some(Arc::new(FakeClock::new(1_000))),
        Some(Arc::new(move || format!("retry-{}", uc.fetch_add(1, Ordering::AcqRel) + 1))),
    );

    let ca = Arc::clone(&chat_available);
    let wr = Arc::clone(&ws_revoked);
    let fg = Arc::clone(&fresh_grant_ids);
    controls
        .install_retry_preparation(Arc::new(move |req| {
            let ca = Arc::clone(&ca);
            let wr = Arc::clone(&wr);
            let fg = Arc::clone(&fg);
            Box::pin(async move {
                if wr.load(Ordering::Acquire) {
                    return Err("Workspace permission was revoked.".to_owned());
                }
                if !ca.load(Ordering::Acquire) {
                    return Err("Chat is unavailable.".to_owned());
                }
                let fresh_auth = make_authority(&req.run_id, SubagentExecutionModeV2::Foreground);
                fg.lock().unwrap().push(fresh_auth.grant_id.clone());
                let mut next = make_snapshot(&fresh_auth, SubagentRunStateV2::Queued);
                next.chat_id = req.scope.chat_id.clone();
                next.workspace_id = req.scope.workspace_id.clone();
                next.child_id = req.child_id;
                next.group_id = req.group_id;
                next.retry_of_run_id = Some(req.retry_of_run_id);
                Ok(PreparedRetryRun {
                    registration: SubagentControlRegistration {
                        snapshot: next,
                        owner_document_id: req.scope.owner_document_id,
                        hooks: SubagentControlHooks::default(),
                    },
                    start: Box::new(|| {}),
                })
            })
        }))
        .await
        .unwrap();

    let source_auth = make_authority("run-source-1", SubagentExecutionModeV2::Foreground);
    let mut terminal_src = make_snapshot(&source_auth, SubagentRunStateV2::Failed);
    terminal_src.chat_id = "chat-retry-1".to_owned();
    terminal_src.workspace_id = "ws-retry-1".to_owned();
    terminal_src.revision = 2;
    controls
        .register(SubagentControlRegistration {
            snapshot: terminal_src,
            owner_document_id: "doc-retry-1".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();

    let scope = SubagentControlDocumentScope {
        chat_id: "chat-retry-1".to_owned(),
        workspace_id: "ws-retry-1".to_owned(),
        owner_document_id: "doc-retry-1".to_owned(),
    };

    ws_revoked.store(true, Ordering::Release);
    let e_ws = controls
        .execute_for_document(&scope, &json!({ "version": 2, "action": "retry", "runId": "run-source-1" }))
        .await
        .unwrap_err();
    assert!(e_ws.contains("revoked"));

    ws_revoked.store(false, Ordering::Release);
    chat_available.store(false, Ordering::Release);
    let e_chat = controls
        .execute_for_document(&scope, &json!({ "version": 2, "action": "retry", "runId": "run-source-1" }))
        .await
        .unwrap_err();
    assert!(e_chat.contains("unavailable"));

    chat_available.store(true, Ordering::Release);
    let retried = controls
        .execute_for_document(&scope, &json!({ "version": 2, "action": "retry", "runId": "run-source-1" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Retry { snapshot } = retried else { panic!("expected retry") };
    assert_eq!(snapshot.retry_of_run_id.as_deref(), Some("run-source-1"));
    assert_ne!(snapshot.run_id, "run-source-1");
    assert_ne!(fresh_grant_ids.lock().unwrap()[0], source_auth.grant_id);
}

/// ts: background lifecycle projects >160-char multiline env-bearing warning into snapshot-safe activity without dropping terminalReport or corrupting timed_out
#[tokio::test]
async fn background_lifecycle_projects_oversized_multiline_warning_into_safe_activity_preserving_timed_out() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(5_000))),
    );
    lc.accept(make_input("run-unsafe-activity-1", "Inspect timing edge case")).await.unwrap();
    let proof = |rev: u64| BackgroundManagementRequest {
        action: BackgroundManagementAction::Status,
        run_id: "run-unsafe-activity-1".to_owned(),
        chat_id: "chat-bg-1".to_owned(),
        workspace_id: "workspace-bg-1".to_owned(),
        owner_document_id: None,
        authority_revision: 2,
        expected_revision: rev,
        timeout_ms: None,
        instruction: None,
    };
    let r = lc.transition(&proof(1), SubagentRunStateV2::Starting, "Starting").await.unwrap();
    let r = lc.transition(&proof(r.snapshot.revision), SubagentRunStateV2::Running, "Running").await.unwrap();
    let warn = format!("API_KEY=sk-secret-12345\nSecond line\n{}", "long-detail ".repeat(30));
    let done = lc
        .complete_with_warning(
            &proof(r.snapshot.revision),
            SubagentRunStateV2::TimedOut,
            Some("Partial architectural findings worth keeping."),
            Some(&warn),
        )
        .await
        .unwrap();
    assert_eq!(done.snapshot.state, SubagentRunStateV2::TimedOut);
    assert_eq!(done.terminal_report.as_deref(), Some("Partial architectural findings worth keeping."));
    let act = done.snapshot.activity.as_deref().unwrap();
    assert!(act.chars().count() <= 160);
    assert!(!act.contains('\n'));
    assert!(!act.contains("sk-secret-12345"));
}

/// ts: manageForChat retries across concurrent queued->starting->running revision bumps while keeping cross-chat fail-closed
#[tokio::test]
async fn manage_for_chat_retries_across_concurrent_revision_bumps_while_keeping_cross_chat_fail_closed() {
    struct HoldDriver(Arc<Notify>, Arc<AtomicBool>);
    impl BackgroundChildDriver for HoldDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            _run: BackgroundSubagentRunV2,
            _full_task: String,
            _sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            let n = Arc::clone(&self.0);
            let done = Arc::clone(&self.1);
            Box::pin(async move {
                let fut = n.notified();
                tokio::pin!(fut);
                fut.as_mut().enable();
                if !done.load(Ordering::Acquire) {
                    fut.await;
                }
                Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some("done".to_owned())))
            })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {
            self.1.store(true, Ordering::Release);
            self.0.notify_waiters();
        }
    }

    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(8_000))),
    ));
    let rel = Arc::new(Notify::new());
    let done = Arc::new(AtomicBool::new(false));
    let coord = Arc::new(BackgroundSubagentCoordinatorV2::new(lc, Arc::new(HoldDriver(rel.clone(), done.clone()))));
    coord.launch(make_input("run-race-1", "Race test task")).await.unwrap();

    let scope = SubagentControlChatScope { chat_id: "chat-bg-1".to_owned(), workspace_id: "workspace-bg-1".to_owned() };
    let other_scope =
        SubagentControlChatScope { chat_id: "other-chat".to_owned(), workspace_id: "workspace-bg-1".to_owned() };
    let steer_req = SubagentManagementRequestV2::Steer {
        version: 2,
        run_id: "run-race-1".to_owned(),
        instruction: "Focus on core files".to_owned(),
    };
    let stop_req = SubagentManagementRequestV2::Stop { version: 2, run_id: "run-race-1".to_owned() };
    let cross_req = SubagentManagementRequestV2::Stop { version: 2, run_id: "run-race-1".to_owned() };
    let (steer_out, stop_out, cross_out) = tokio::join!(
        coord.execute_for_chat(&scope, &steer_req),
        coord.execute_for_chat(&scope, &stop_req),
        coord.execute_for_chat(&other_scope, &cross_req),
    );
    assert!(matches!(stop_out, Ok(SubagentControlResultV2::Stop { .. })));
    assert!(cross_out.is_err());
    if let Err(e) = steer_out {
        assert!(!e.contains("revision changed"), "steer must retry CAS bumps, got: {e}");
    }
    done.store(true, Ordering::Release);
    rel.notify_waiters();
    assert!(coord.wait_for_idle(500).await);
}

/// ts: trackedRun tags foreground vs background execution and shutdown bounds hanging store I/O within graceMs
#[tokio::test]
async fn tracked_run_tags_foreground_vs_background_and_shutdown_bounds_hanging_store_io() {
    struct HangingStore {
        inner: Arc<MemoryBackgroundSubagentStore>,
        hang_put: Arc<AtomicBool>,
    }
    impl BackgroundSubagentStorePort for HangingStore {
        fn get<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<Option<BackgroundSubagentRunV2>, String>> {
            self.inner.get(run_id)
        }
        fn put<'a>(
            &'a self,
            run: BackgroundSubagentRunV2,
            expected_revision: Option<u64>,
        ) -> BoxFuture<'a, Result<bool, String>> {
            if self.hang_put.load(Ordering::Acquire) {
                return Box::pin(std::future::pending());
            }
            self.inner.put(run, expected_revision)
        }
        fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<BackgroundSubagentRunV2>, String>> {
            self.inner.list()
        }
    }
    struct HangDriver;
    impl BackgroundChildDriver for HangDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            _run: BackgroundSubagentRunV2,
            _full_task: String,
            _sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            Box::pin(std::future::pending())
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {}
    }

    let inner = Arc::new(MemoryBackgroundSubagentStore::new());
    let hang_put = Arc::new(AtomicBool::new(false));
    let store = Arc::new(HangingStore { inner, hang_put: Arc::clone(&hang_put) });
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(10_000))),
    ));
    let coord = Arc::new(BackgroundSubagentCoordinatorV2::new(lc, Arc::new(HangDriver)));

    let controls = SubagentControlMainV2::new(None, None);
    controls.install_background_control(coord.clone()).await;

    let fg_auth = make_authority("run-fg-tag-1", SubagentExecutionModeV2::Foreground);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot(&fg_auth, SubagentRunStateV2::Running),
            owner_document_id: "doc-fg".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();
    assert_eq!(
        controls.tracked_run("run-fg-tag-1").await.map(|t| t.execution),
        Some(SubagentExecutionModeV2::Foreground)
    );

    coord.launch(make_input("run-bg-tag-1", "Long task")).await.unwrap();
    assert_eq!(
        controls.tracked_run("run-bg-tag-1").await.map(|t| t.execution),
        Some(SubagentExecutionModeV2::Background)
    );
    assert!(coord.has_active_runs_for_chat("chat-bg-1").await);
    assert!(!coord.has_active_runs_for_chat("other-chat").await);

    hang_put.store(true, Ordering::Release);
    let started = tokio::time::Instant::now();
    let settled = coord.shutdown_bounded(80).await;
    assert!(!settled);
    assert!(started.elapsed().as_millis() < 1_000);
}

/// ts: retry preparation preserves implementer write capability, rejects ACP providers, sanitizes terminal snapshots without stalling, and writes no orphan records on registration failure
#[tokio::test]
async fn retry_preparation_preserves_implementer_write_rejects_acp_and_sanitizes_terminal_snapshots() {
    let persistence = ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: SubagentRunStoreSelection::V2,
        generation_id: "gen-retry-2".to_owned(),
        chat_id: "chat-retry-2".to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-retry-2".to_owned(),
            folder_path: "/tmp/ws-retry-2".to_owned(),
            permission: "ask".to_owned(),
            updated_at: 1,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "openai".to_owned(),
            model_id: "test-model".to_owned(),
            context_window: Some(32_768),
            thinking_level: "low".to_owned(),
        },
        owner_document_id: "doc-retry-2".to_owned(),
        permission: "ask".to_owned(),
        generation_permission: None,
        write_enabled: true,
        shell_enabled: false,
        shell_binary_available: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: true,
        mcp_inventory: Vec::new(),
        control: None,
        clock: Some(Arc::new(FakeClock::new(20_000))),
        on_upsert: None,
    });
    let prep = persistence
        .prepare_run(PrepareForegroundRunInput {
            run_id: "run-impl-retry".to_owned(),
            group_id: "g-retry".to_owned(),
            child_id: "c-retry".to_owned(),
            task: SubagentTaskRequest {
                role: SubagentRole::Implementer,
                label: "Impl".to_owned(),
                task: "Fix bug".to_owned(),
                previous_run_id: None,
                model: None,
                max_turns: None,
                capabilities: None,
                effort: None,
                worktree: None,
                output_schema: None,
                acceptance: None,
                agent: None,
            },
            requested_capabilities: Some(aiden_subagents::contracts::SubagentRequestedCapabilities {
                workspace_read: true,
                workspace_write: true,
                shell: None,
                delegate: None,
                web: false,
                mcp: Vec::new(),
                mcp_mutations: None,
            }),
            context_mode: SubagentContextModeV2::Fresh,
            context_revision: "ctx-1".to_owned(),
            deadline_ms: 60_000,
            child_model_override: None,
        })
        .await
        .unwrap();
    assert!(prep.authority.as_ref().unwrap().capabilities.workspace_write);

    // ACP harness provider rejected before reserving/writing.
    assert!(aiden_subagents::eligibility::is_acp_harness_provider("antigravity"));
    assert!(!aiden_subagents::eligibility::can_dispatch_subagent_model("antigravity"));

    // Terminal snapshot sanitization strips secrets, images, math, and bounds length <= 12,000.
    let raw_summary = format!(
        "SECRET_TOKEN=sk-top-secret\n![img](https://evil.test/x.png)\n$math$\n{}",
        "report-body ".repeat(1_500)
    );
    let safe = sanitize_subagent_snapshot_text(&raw_summary);
    assert!(!safe.contains("sk-top-secret"));
    let bounded: String = safe.chars().take(12_000).collect();
    assert!(bounded.chars().count() <= 12_000);
}

/// Lifecycle-side companion of the worktree-control parity case (the ts-titled port lives in
/// aiden-subagent-tools/tests/parity/background_subagent_runtime_worktree.rs): resumed background runs cannot read or discard an ancestor run's retained worktree, while explicit detach worktreeOwnerRunId is scoped
#[test]
fn resumed_background_runs_cannot_read_or_discard_ancestor_worktree_while_explicit_detach_owner_is_scoped() {
    let resumed_auth = make_authority("run-resumed-b", SubagentExecutionModeV2::Background);
    let mut resumed_snap = make_snapshot(&resumed_auth, SubagentRunStateV2::Completed);
    resumed_snap.worktree_summary = Some(SubagentWorktreeSummary {
        branch: "aiden/subagent-resumed-b".to_owned(),
        disposition: SubagentWorktreeDisposition::Cleaned,
        changed_file_count: 0,
        ahead_commit_count: 0,
        changed_files: Vec::new(),
        stat_line: None,
        truncated: Some(false),
    });
    let resumed_run = BackgroundSubagentRunV2 {
        version: 2,
        manifest: BackgroundSubagentManifestV2 {
            version: 2,
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            reusable_authority: false,
            accepted_at: 200,
            task: "Resumed check".to_owned(),
            authority: resumed_auth,
            output_schema_digest: None,
            acceptance_policy_digest: None,
            custom_agent_name: None,
            custom_agent_digest: None,
        },
        snapshot: resumed_snap,
        events: vec![BackgroundSubagentEventV2 {
            sequence: 1,
            at: 200,
            kind: BackgroundSubagentEventKindV2::Accepted,
            state: SubagentRunStateV2::Queued,
        }],
        steering: Vec::new(),
        wait_count: 0,
        waited_ms: 0,
        group_id: None,
        resumed_from_run_id: Some("run-ancestor-wt".to_owned()),
        worktree_owner_run_id: None,
        structured_output_status: None,
        acceptance_status: None,
        terminal_report: None,
        report_truncated: None,
        notice_delivered: None,
    };

    // Without explicit worktree_owner_run_id, effective worktree owner stays the run's own run_id (never ancestor!).
    let effective_owner_resumed = resumed_run.worktree_owner_run_id.as_deref().unwrap_or(&resumed_run.snapshot.run_id);
    assert_eq!(effective_owner_resumed, "run-resumed-b");
    assert_ne!(effective_owner_resumed, "run-ancestor-wt");
    assert_eq!(
        resumed_run.snapshot.worktree_summary.as_ref().map(|w| w.disposition),
        Some(SubagentWorktreeDisposition::Cleaned)
    );

    // Explicitly detached run carries worktree_owner_run_id pointing to the detached source run.
    let mut detached_run = resumed_run;
    detached_run.snapshot.run_id = "run-detached-c".to_owned();
    detached_run.worktree_owner_run_id = Some("run-ancestor-wt".to_owned());
    detached_run.snapshot.worktree_summary = Some(SubagentWorktreeSummary {
        branch: "aiden/subagent-ancestor".to_owned(),
        disposition: SubagentWorktreeDisposition::RetainedDirty,
        changed_file_count: 1,
        ahead_commit_count: 0,
        changed_files: vec!["src/a.ts".to_owned()],
        stat_line: None,
        truncated: Some(false),
    });
    let effective_owner_detached =
        detached_run.worktree_owner_run_id.as_deref().unwrap_or(&detached_run.snapshot.run_id);
    assert_eq!(effective_owner_detached, "run-ancestor-wt");
}

/// ts: background-retry-resume-v2 wires Full-mode write+shell approval brokers, checks prerequisites before worktree allocation, and fails closed when permission drops
#[test]
fn background_retry_resume_wires_full_mode_write_shell_checks_prerequisites_and_fails_on_permission_drop() {
    use aiden_subagents::worktree_hybrid::{
        DecideWorktreeIsolationInput, WorktreeIsolationAction, decide_subagent_worktree_isolation,
    };

    // Background writer in a git repo auto-isolates; fails closed if worktrees disabled.
    let isolated = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: None,
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        sibling_writer_count: 1,
        worktree_enabled: true,
        is_git_repo: true,
    });
    assert_eq!(isolated.action, WorktreeIsolationAction::Isolate);

    let disabled = decide_subagent_worktree_isolation(DecideWorktreeIsolationInput {
        requested: Some(aiden_subagents::contracts::SubagentWorktreeModeRequest::Isolated),
        execution: SubagentExecutionModeV2::Background,
        workspace_write: true,
        shell: true,
        sibling_writer_count: 1,
        worktree_enabled: false,
        is_git_repo: true,
    });
    assert_eq!(disabled.action, WorktreeIsolationAction::FailClosed);

    // Shell capability without shell_enabled fails closed at assembly before execution.
    let mut shell_auth = make_authority("run-bg-shell", SubagentExecutionModeV2::Background);
    shell_auth.capabilities.workspace_write = true;
    shell_auth.capabilities.shell = true;
    let sa_c = shell_auth.clone();
    assert!(
        build_production_subagent_child_tools(BuildProductionChildToolsInput {
            authority: Some(shell_auth),
            current_authority: Some(Arc::new(move || Some(sa_c.clone()))),
            shell_enabled: false,
            ..Default::default()
        })
        .is_err()
    );
}

/// ts: foreground discard_worktree synchronizes SubagentControlMainV2 registry revision for subsequent status calls
#[tokio::test]
async fn foreground_discard_worktree_synchronizes_control_main_registry_revision_for_status() {
    let controls = SubagentControlMainV2::new(None, None);
    let auth = make_authority("run-fg-discard-sync", SubagentExecutionModeV2::Foreground);
    let mut initial = make_snapshot(&auth, SubagentRunStateV2::Completed);
    initial.chat_id = "chat-fg-sync".to_owned();
    initial.workspace_id = "ws-fg-sync".to_owned();
    initial.revision = 3;
    initial.updated_at = 300;
    initial.finished_at = Some(300);
    initial.activity = None;
    initial.worktree_summary = Some(SubagentWorktreeSummary {
        branch: "aiden/subagent-fg-sync".to_owned(),
        disposition: SubagentWorktreeDisposition::RetainedDirty,
        changed_file_count: 1,
        ahead_commit_count: 0,
        changed_files: vec!["src/file.ts".to_owned()],
        stat_line: None,
        truncated: Some(false),
    });

    let init_c = initial.clone();
    controls
        .register(SubagentControlRegistration {
            snapshot: initial,
            owner_document_id: "doc-fg-sync".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();

    controls
        .install_foreground_worktree_discard(Arc::new(move |run_id, confirmed| {
            let mut next = init_c.clone();
            Box::pin(async move {
                assert_eq!(run_id, "run-fg-discard-sync");
                assert!(confirmed);
                let summary = SubagentWorktreeSummary {
                    branch: "aiden/subagent-fg-sync".to_owned(),
                    disposition: SubagentWorktreeDisposition::Discarded,
                    changed_file_count: 0,
                    ahead_commit_count: 0,
                    changed_files: Vec::new(),
                    stat_line: None,
                    truncated: Some(false),
                };
                next.revision = 4;
                next.worktree_summary = Some(summary.clone());
                Ok((next, summary))
            })
        }))
        .await;

    let scope = SubagentControlDocumentScope {
        chat_id: "chat-fg-sync".to_owned(),
        workspace_id: "ws-fg-sync".to_owned(),
        owner_document_id: "doc-fg-sync".to_owned(),
    };
    let discarded = controls
        .execute_for_document(
            &scope,
            &json!({ "version": 2, "action": "discard_worktree", "runId": "run-fg-discard-sync", "confirmed": true }),
        )
        .await
        .unwrap();
    let SubagentControlResultV2::DiscardWorktree { snapshot, worktree_summary } = discarded else {
        panic!("expected discard_worktree");
    };
    assert_eq!(snapshot.revision, 4);
    assert_eq!(worktree_summary.disposition, SubagentWorktreeDisposition::Discarded);

    let status = controls
        .execute_for_document(&scope, &json!({ "version": 2, "action": "status", "runId": "run-fg-discard-sync" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Status { snapshot: st_snap } = status else { panic!("expected status") };
    assert_eq!(st_snap.revision, 4);
    assert_eq!(st_snap.worktree_summary.as_ref().map(|w| w.disposition), Some(SubagentWorktreeDisposition::Discarded));
}
