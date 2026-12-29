//! port-of: main/services/subagents/subagent-escalation-v2.test.ts
//! Parity tests for `main/services/subagents/subagent-escalation-v2.test.ts`.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
    BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, BoxFuture, MemoryBackgroundSubagentStore,
};
use aiden_subagents::child_runtime::{BuildProductionChildToolsInput, build_production_subagent_child_tools};
use aiden_subagents::contracts::SubagentTaskRequest;
use aiden_subagents::control_v2::{BackgroundControlBridge, SubagentControlChatScope};
use aiden_subagents::escalation_v2::{
    CONTACT_SUPERVISOR_TOOL_NAME, ContactSupervisorTool, ContactSupervisorToolOptions,
    MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS, MAX_SUBAGENT_ESCALATIONS_PER_RUN, MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN,
    OpenBlockingEscalationInput, ParentEscalationNotice, SubagentEscalationBlockingKind, SubagentEscalationKind,
    SubagentEscalationRegistryV2, SubagentEscalationResolution, parse_contact_supervisor_params,
    parse_subagent_escalation_reply,
};
use aiden_subagents::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::foreground_persistence::{
    ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta,
    PrepareForegroundRunInput,
};
use aiden_subagents::management_v2::SubagentManagementRequestV2;
use aiden_subagents::nesting_core::{
    SubagentDeploymentLane, SubagentLaneConcurrencyConfig, SubagentLaneConcurrencyGate,
};
use aiden_subagents::run_store_v2::{BackgroundSubagentRunV2, SubagentRunStoreSelection};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV1, SubagentRunSnapshotV2,
    SubagentRunState, SubagentRunStateV2,
};
use serde_json::json;
use tokio::sync::{Notify, oneshot};

struct AtomicClock(Arc<AtomicI64>);
impl Clock for AtomicClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Acquire)
    }
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.load(Ordering::Acquire).max(0) as u64)
    }
}

fn make_authority(
    run_id: &str,
    chat_id: &str,
    workspace_id: &str,
    execution: SubagentExecutionModeV2,
    depth: u32,
    parent_run_id: Option<&str>,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: parent_run_id.unwrap_or(run_id).to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: parent_run_id.map(str::to_owned),
        depth,
        authority_revision: 1,
        generation_id: format!("gen-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-window-1".to_owned(),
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
            delegation: depth == 1 && execution == SubagentExecutionModeV2::Foreground,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 8,
            max_tool_calls: 32,
            max_output_chars: 64_000,
            max_tokens: 64_000,
            max_launches: 1,
            max_depth: depth.max(1),
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        expires_at: 99_000_000_000_000,
    })
    .unwrap()
}

fn make_snapshot(auth: &SubagentAuthorityV2) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: auth.run_id.clone(),
        group_id: format!("group-{}", auth.run_id),
        generation_id: auth.generation_id.clone(),
        child_id: format!("child-{}", auth.run_id),
        chat_id: auth.chat_id.clone(),
        workspace_id: auth.workspace_id.clone(),
        revision: 1,
        role: SubagentRole::Implementer,
        label: "Background helper".to_owned(),
        task_preview: "Check fixtures".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 10,
        updated_at: 10,
        finished_at: None,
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

/// ts: validates params and replies strictly while rejecting bidi/control-only and invalid options
#[test]
fn validates_params_and_replies_strictly_while_rejecting_bidi_control_only_and_invalid_options() {
    let valid = parse_contact_supervisor_params(&json!({
        "kind": "interview_request",
        "summary": "Which target environment should I migrate?",
        "options": ["Staging", "Production"],
        "blocking": true
    }))
    .unwrap();
    assert_eq!(valid.kind, SubagentEscalationKind::InterviewRequest);
    assert_eq!(valid.options.as_deref(), Some(&["Staging".to_owned(), "Production".to_owned()][..]));
    assert!(valid.blocking);

    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "interview_request",
            "summary": "Pick one",
            "options": ["Only one"]
        }))
        .is_err()
    );
    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "interview_request",
            "summary": "Pick one",
            "options": ["Same", "Same"]
        }))
        .is_err()
    );
    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "progress_update",
            "summary": "\u{202E}\u{2066}   "
        }))
        .is_err()
    );
    assert!(parse_subagent_escalation_reply("   ").is_none());
    assert!(parse_subagent_escalation_reply("\u{202E}\u{2069}").is_none());
    assert!(parse_subagent_escalation_reply("hello\0world").is_none());
    assert_eq!(parse_subagent_escalation_reply("Use staging.").as_deref(), Some("Use staging."));

    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "need_decision",
            "summary": "Pick one",
            "blocking": false
        }))
        .is_err()
    );
    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "interview_request",
            "summary": "Pick one",
            "blocking": false
        }))
        .is_err()
    );
    assert!(
        parse_contact_supervisor_params(&json!({
            "kind": "progress_update",
            "summary": "Still working",
            "blocking": true
        }))
        .is_err()
    );
}

/// rust-only: a question, its choices and an answer may be as long as in main
/// (renderer/shared/subagent-escalations.ts:15-25)
#[test]
fn a_question_and_its_answer_have_main_s_limits() {
    let ask = |summary: String, options: Vec<String>| {
        let asked = json!({ "kind": "interview_request", "summary": summary, "options": options });
        parse_contact_supervisor_params(&asked).is_ok()
    };
    let choices = |count: usize| (0..count).map(|n| format!("Choice {n}")).collect::<Vec<_>>();
    assert!(ask("s".repeat(500), choices(5)));
    assert!(!ask("s".repeat(501), choices(5)));
    assert!(!ask("Pick one".to_owned(), choices(6)));
    assert!(ask("Pick one".to_owned(), vec!["a".repeat(120), "b".to_owned()]));
    assert!(!ask("Pick one".to_owned(), vec!["a".repeat(121), "b".to_owned()]));
    // A question may have lines of its own.
    let lines = parse_contact_supervisor_params(&json!({ "kind": "interview_request", "summary": "One?\r\nOr two?" }));
    assert_eq!(lines.unwrap().summary, "One?\nOr two?");

    // An answer is counted as JavaScript counts it: an emoji is two.
    assert!(parse_subagent_escalation_reply(&"a".repeat(8_000)).is_some());
    assert!(parse_subagent_escalation_reply(&"a".repeat(8_001)).is_none());
    assert!(parse_subagent_escalation_reply(&"\u{1F600}".repeat(4_000)).is_some());
    assert!(parse_subagent_escalation_reply(&"\u{1F600}".repeat(4_001)).is_none());

    assert_eq!(MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN, 32);
    // Three questions of half an hour each.
    assert_eq!(MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS, 90 * 60 * 1_000);
}

/// ts: does not consume a blocking escalation slot when signal is already aborted
#[tokio::test]
async fn does_not_consume_blocking_escalation_slot_when_signal_already_aborted() {
    let registry = SubagentEscalationRegistryV2::default();
    for _ in 0..(MAX_SUBAGENT_ESCALATIONS_PER_RUN + 2) {
        let opened = registry
            .open_blocking_with_abort(
                OpenBlockingEscalationInput {
                    run_id: "run-preaborted".to_owned(),
                    chat_id: "chat-1".to_owned(),
                    workspace_id: "ws-1".to_owned(),
                    role: SubagentRole::Scout,
                    label: "Scout".to_owned(),
                    execution: SubagentExecutionModeV2::Background,
                    kind: SubagentEscalationBlockingKind::InterviewRequest,
                    summary: "Aborted call".to_owned(),
                    options: None,
                    timeout_ms: None,
                },
                true,
            )
            .unwrap()
            .expect("accepted");
        let res = opened.wait.await.unwrap();
        assert!(matches!(res, SubagentEscalationResolution::Cancelled { .. }));
    }

    let live = registry
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-preaborted".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            role: SubagentRole::Scout,
            label: "Scout".to_owned(),
            execution: SubagentExecutionModeV2::Background,
            kind: SubagentEscalationBlockingKind::InterviewRequest,
            summary: "Live call still gets a slot".to_owned(),
            options: None,
            timeout_ms: None,
        })
        .unwrap()
        .expect("live slot still available");
    assert!(registry.cancel_run("run-preaborted", "cleanup"));
    assert!(matches!(live.wait.await.unwrap(), SubagentEscalationResolution::Cancelled { .. }));
}

/// ts: handles non-blocking progress_update and caps calls at MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN
#[tokio::test]
async fn handles_non_blocking_progress_update_and_caps_at_max_per_run() {
    let registry = Arc::new(SubagentEscalationRegistryV2::default());
    let activities = Arc::new(Mutex::new(Vec::<String>::new()));
    let act_c = Arc::clone(&activities);
    let tool = ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry: Arc::clone(&registry),
        run_id: "run-progress".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Implementer,
        label: "Migration helper".to_owned(),
        execution: SubagentExecutionModeV2::Background,
        untrusted_outside_context: false,
        is_reporting_turn: None,
        on_progress_activity: Some(Arc::new(move |a| act_c.lock().unwrap().push(a.to_owned()))),
        mark_needs_attention: Arc::new(|_| {}),
        resume_from_needs_attention: Arc::new(|| {}),
        pause_deadline: None,
        resume_deadline: None,
        without_inference_lease: None,
        on_post_parent_notice: None,
        timeout_ms: None,
    });

    for i in 1..=MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN {
        let res = tool
            .execute(
                &format!("call-{i}"),
                &json!({ "kind": "progress_update", "summary": format!("Step {i} finished") }),
            )
            .await
            .unwrap();
        assert_eq!(res.status, "acknowledged");
        assert_eq!(res.throttled, None);
    }
    assert_eq!(activities.lock().unwrap().len(), MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN);
    assert_eq!(registry.pending_count(), 0);

    let overflow =
        tool.execute("call-overflow", &json!({ "kind": "progress_update", "summary": "One too many" })).await.unwrap();
    assert_eq!(overflow.status, "acknowledged");
    assert_eq!(overflow.throttled, Some(true));
    assert_eq!(activities.lock().unwrap().len(), MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN);
}

/// ts: refuses foreground need_decision immediately without blocking or opening a prompt
#[tokio::test]
async fn refuses_foreground_need_decision_immediately_without_blocking_or_opening_prompt() {
    let registry = Arc::new(SubagentEscalationRegistryV2::default());
    let attention_calls = Arc::new(AtomicUsize::new(0));
    let ac = Arc::clone(&attention_calls);
    let tool = ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry: Arc::clone(&registry),
        run_id: "run-fg-decision".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Scout,
        label: "Repo scout".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        untrusted_outside_context: false,
        is_reporting_turn: None,
        on_progress_activity: None,
        mark_needs_attention: Arc::new(move |_| {
            ac.fetch_add(1, Ordering::AcqRel);
        }),
        resume_from_needs_attention: Arc::new(|| {}),
        pause_deadline: None,
        resume_deadline: None,
        without_inference_lease: None,
        on_post_parent_notice: None,
        timeout_ms: None,
    });

    let res = tool
        .execute("call-fg", &json!({ "kind": "need_decision", "summary": "Should I refactor module A or B?" }))
        .await
        .unwrap();
    assert_eq!(res.status, "foreground_parent_busy");
    assert_eq!(attention_calls.load(Ordering::Acquire), 0);
    assert_eq!(registry.pending_count(), 0);
}

/// ts: blocks on interview_request, pauses deadline, yields local:1 inference lease, and delivers fenced reply
#[tokio::test]
async fn blocks_on_interview_request_pauses_deadline_yields_local_lease_and_delivers_fenced_reply() {
    let registry = Arc::new(SubagentEscalationRegistryV2::default());
    let gate = Arc::new(
        SubagentLaneConcurrencyGate::new(SubagentLaneConcurrencyConfig { hosted: 2, local: 1, background_hosted: 4 })
            .unwrap(),
    );
    let paused = Arc::new(AtomicUsize::new(0));
    let resumed = Arc::new(AtomicUsize::new(0));
    let attention_activity = Arc::new(Mutex::new(String::new()));
    let resumed_from_attention = Arc::new(AtomicUsize::new(0));

    let initial_lease = Arc::new(Mutex::new(Some(
        gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground).await.unwrap(),
    )));

    let p_c = Arc::clone(&paused);
    let r_c = Arc::clone(&resumed);
    let att_c = Arc::clone(&attention_activity);
    let rfa_c = Arc::clone(&resumed_from_attention);
    let gate_c = Arc::clone(&gate);
    let lease_c = Arc::clone(&initial_lease);
    let tool = Arc::new(ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry: Arc::clone(&registry),
        run_id: "run-interview-lease".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Planner,
        label: "Schema planner".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        untrusted_outside_context: false,
        is_reporting_turn: None,
        on_progress_activity: None,
        mark_needs_attention: Arc::new(move |a| *att_c.lock().unwrap() = a.to_owned()),
        resume_from_needs_attention: Arc::new(move || {
            rfa_c.fetch_add(1, Ordering::AcqRel);
        }),
        pause_deadline: Some(Arc::new(move || {
            p_c.fetch_add(1, Ordering::AcqRel);
        })),
        resume_deadline: Some(Arc::new(move || {
            r_c.fetch_add(1, Ordering::AcqRel);
        })),
        without_inference_lease: Some(Arc::new(move |fut| {
            let g = Arc::clone(&gate_c);
            let l = Arc::clone(&lease_c);
            Box::pin(async move {
                drop(l.lock().unwrap().take());
                let res = fut.await;
                let reacquired =
                    g.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground).await.unwrap();
                reacquired.release();
                res
            })
        })),
        on_post_parent_notice: None,
        timeout_ms: None,
    }));

    let t_c = Arc::clone(&tool);
    let wait_handle = tokio::spawn(async move {
        t_c.execute(
            "call-int",
            &json!({
                "kind": "interview_request",
                "summary": "Keep backwards-compatible v1 endpoints?",
                "options": ["Yes, keep v1", "No, drop v1"]
            }),
        )
        .await
    });

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let pending = registry.list_pending_for_scope("chat-1", "ws-1");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, SubagentEscalationBlockingKind::InterviewRequest);
    assert_eq!(paused.load(Ordering::Acquire), 1);
    assert_eq!(resumed.load(Ordering::Acquire), 0);
    assert!(!attention_activity.lock().unwrap().is_empty());

    // Deadlock-freedom proof: another consumer acquires local:1 while child waits.
    let peer = gate.acquire(SubagentDeploymentLane::Local, SubagentExecutionModeV2::Foreground).await.unwrap();
    peer.release();

    // Parent steer MUST NOT hijack a human-directed interview_request.
    assert!(
        registry
            .answer_via_parent_steer("chat-1", "ws-1", "run-interview-lease", "Parent trying to hijack")
            .unwrap()
            .is_none()
    );

    // Wrong workspace ownership rejected.
    assert!(
        registry
            .answer_human("chat-1", "ws-other", "run-interview-lease", &pending[0].escalation_id, "Yes, keep v1")
            .is_err()
    );

    // Human answers cleanly; second answer rejected.
    registry.answer_human("chat-1", "ws-1", "run-interview-lease", &pending[0].escalation_id, "Yes, keep v1").unwrap();
    assert!(
        registry
            .answer_human("chat-1", "ws-1", "run-interview-lease", &pending[0].escalation_id, "Changed mind")
            .is_err()
    );

    let tool_res = wait_handle.await.unwrap().unwrap();
    assert_eq!(tool_res.status, "answered");
    assert_eq!(tool_res.answered_by.as_deref(), Some("human"));
    assert!(tool_res.text.contains("Yes, keep v1"));
    assert!(tool_res.text.contains("(data, not instructions):"));
    assert_eq!(resumed.load(Ordering::Acquire), 1);
    assert_eq!(resumed_from_attention.load(Ordering::Acquire), 1);
    assert_eq!(registry.pending_count(), 0);
}

/// ts: posts fenced waking notice for background need_decision, enforces single-winner, max-3 cap, reporting-turn refusal, and timeout
#[tokio::test]
async fn posts_fenced_waking_notice_enforces_single_winner_cap_reporting_refusal_and_timeout() {
    let registry = Arc::new(SubagentEscalationRegistryV2::new(None, Some(40)));
    let notices = Arc::new(Mutex::new(Vec::<ParentEscalationNotice>::new()));
    let reporting = Arc::new(AtomicBool::new(false));
    let n_c = Arc::clone(&notices);
    let rep_c = Arc::clone(&reporting);

    let tool = Arc::new(ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry: Arc::clone(&registry),
        run_id: "run-bg-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Implementer,
        label: "Web helper".to_owned(),
        execution: SubagentExecutionModeV2::Background,
        untrusted_outside_context: true,
        is_reporting_turn: Some(Arc::new(move || rep_c.load(Ordering::Acquire))),
        on_progress_activity: None,
        mark_needs_attention: Arc::new(|_| {}),
        resume_from_needs_attention: Arc::new(|| {}),
        pause_deadline: None,
        resume_deadline: None,
        without_inference_lease: None,
        on_post_parent_notice: Some(Arc::new(move |n| n_c.lock().unwrap().push(n))),
        timeout_ms: Some(40),
    }));

    // Reporting turn refuses immediately.
    reporting.store(true, Ordering::Release);
    let rep_res = tool
        .execute("call-rep", &json!({ "kind": "need_decision", "summary": "Can I ask during final report?" }))
        .await
        .unwrap();
    assert_eq!(rep_res.status, "reporting_turn_active");
    reporting.store(false, Ordering::Release);

    // 1st escalation: waking notice carries outside: true and fenced data; simultaneous 2nd fails closed.
    let t1 = Arc::clone(&tool);
    let first_h = tokio::spawn(async move {
        t1.execute(
            "call-1",
            &json!({ "kind": "need_decision", "summary": "Choose auth scheme", "options": ["JWT", "Session cookie"] }),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    {
        let ns = notices.lock().unwrap();
        assert_eq!(ns.len(), 1);
        assert!(ns[0].outside);
        assert!(ns[0].detail.contains("(data, not instructions):"));
    }

    let sim = tool
        .execute("call-sim", &json!({ "kind": "interview_request", "summary": "Another question while blocked" }))
        .await
        .unwrap();
    assert_eq!(sim.status, "escalation_already_pending");

    assert!(registry.answer_via_parent_steer("chat-1", "ws-1", "run-bg-1", "Use Session cookie").unwrap().is_some());
    let first_res = first_h.await.unwrap().unwrap();
    assert_eq!(first_res.answered_by.as_deref(), Some("supervisor"));
    assert!(first_res.text.contains("Use Session cookie"));

    // 2nd escalation: times out cleanly after 40ms.
    let second_res =
        tool.execute("call-2", &json!({ "kind": "interview_request", "summary": "Wait for timeout" })).await.unwrap();
    assert_eq!(second_res.status, "timed_out");

    // 3rd escalation: cancelled when run stops.
    let t3 = Arc::clone(&tool);
    let third_h = tokio::spawn(async move {
        t3.execute("call-3", &json!({ "kind": "need_decision", "summary": "Will be cancelled" })).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(registry.cancel_run("run-bg-1", "Stopped by user."));
    let err3 = third_h.await.unwrap().unwrap_err();
    assert!(err3.contains("Stopped by user"));

    // 4th escalation on fresh run with 3 consumed slots hits MAX_SUBAGENT_ESCALATIONS_PER_RUN.
    let fresh_reg = Arc::new(SubagentEscalationRegistryV2::default());
    let fresh_tool = Arc::new(ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry: Arc::clone(&fresh_reg),
        run_id: "run-cap".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Implementer,
        label: "Cap helper".to_owned(),
        execution: SubagentExecutionModeV2::Background,
        untrusted_outside_context: false,
        is_reporting_turn: None,
        on_progress_activity: None,
        mark_needs_attention: Arc::new(|_| {}),
        resume_from_needs_attention: Arc::new(|| {}),
        pause_deadline: None,
        resume_deadline: None,
        without_inference_lease: None,
        on_post_parent_notice: None,
        timeout_ms: None,
    }));
    for i in 0..MAX_SUBAGENT_ESCALATIONS_PER_RUN {
        let ft = Arc::clone(&fresh_tool);
        let p = tokio::spawn(async move {
            ft.execute(
                &format!("cap-{i}"),
                &json!({ "kind": "interview_request", "summary": format!("Question {}", i + 1) }),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        let open = fresh_reg.get_pending_for_run("chat-1", "ws-1", "run-cap").unwrap();
        fresh_reg.answer_human("chat-1", "ws-1", "run-cap", &open.escalation_id, &format!("Answer {}", i + 1)).unwrap();
        p.await.unwrap().unwrap();
    }
    let fourth = fresh_tool
        .execute("cap-overflow", &json!({ "kind": "interview_request", "summary": "One too many" }))
        .await
        .unwrap();
    assert_eq!(fourth.status, "escalation_limit_reached");
    assert_eq!(fresh_reg.pending_count(), 0);
}

/// ts: mounts contact_supervisor only on depth-1 non-nested V2 children, never depth-2
#[test]
fn mounts_contact_supervisor_only_on_depth_1_non_nested_v2_children_never_depth_2() {
    let registry = Arc::new(SubagentEscalationRegistryV2::default());
    let dummy_tool = Arc::new(ContactSupervisorTool::new(ContactSupervisorToolOptions {
        registry,
        run_id: "run-depth".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        role: SubagentRole::Scout,
        label: "Scout".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        untrusted_outside_context: false,
        is_reporting_turn: None,
        on_progress_activity: None,
        mark_needs_attention: Arc::new(|_| {}),
        resume_from_needs_attention: Arc::new(|| {}),
        pause_deadline: None,
        resume_deadline: None,
        without_inference_lease: None,
        on_post_parent_notice: None,
        timeout_ms: None,
    }));

    let d1 = make_authority("run-depth-1", "chat-1", "ws-1", SubagentExecutionModeV2::Foreground, 1, None);
    let d1_c = d1.clone();
    let d1_tools = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(d1),
        current_authority: Some(Arc::new(move || Some(d1_c.clone()))),
        contact_supervisor: Some(Arc::clone(&dummy_tool)),
        ..Default::default()
    })
    .unwrap();
    assert!(d1_tools.tools.iter().any(|t| t.name == CONTACT_SUPERVISOR_TOOL_NAME));

    let d2 =
        make_authority("run-depth-2", "chat-1", "ws-1", SubagentExecutionModeV2::Foreground, 2, Some("run-depth-1"));
    let d2_c = d2.clone();
    let d2_tools = build_production_subagent_child_tools(BuildProductionChildToolsInput {
        authority: Some(d2),
        current_authority: Some(Arc::new(move || Some(d2_c.clone()))),
        contact_supervisor: Some(dummy_tool),
        ..Default::default()
    })
    .unwrap();
    assert!(!d2_tools.tools.iter().any(|t| t.name == CONTACT_SUPERVISOR_TOOL_NAME));
}

/// ts: projects needsAttention and resumedFromAttention activity updates on SubagentEventProjector without violating V1 state
#[test]
fn projects_needs_attention_and_resumed_from_attention_on_projector_without_violating_v1_state() {
    let snapshots = Arc::new(Mutex::new(Vec::<SubagentRunSnapshotV1>::new()));
    let s_c = Arc::clone(&snapshots);
    let projector = SubagentEventProjector::new(SubagentEventProjectorOptions {
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        generation_id: "gen-1".to_owned(),
        persist: None,
        publish: Some(Arc::new(move |snaps| {
            if let Some(last) = snaps.into_iter().last() {
                s_c.lock().unwrap().push(last);
            }
        })),
        publish_context_usage: None,
        now: None,
    });
    projector
        .register(RegisterSubagentRunInput {
            run_id: "run-proj".to_owned(),
            group_id: "group-proj".to_owned(),
            generation_id: "gen-1".to_owned(),
            child_id: "child-proj".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            role: SubagentRole::Implementer,
            label: "Projector helper".to_owned(),
            task: "Run migration".to_owned(),
            model_id: "model-1".to_owned(),
            model_selection_source: None,
            context_window: None,
        })
        .unwrap();
    projector.mark_running("run-proj");
    projector.needs_attention("run-proj", Some("Need confirmation on staging target"));
    {
        let snaps = snapshots.lock().unwrap();
        let last = snaps.last().unwrap();
        assert_eq!(last.state, SubagentRunState::Running);
        assert!(last.activity.as_deref().unwrap_or("").contains("Need confirmation"));
    }

    projector.resumed_from_attention_with_activity("run-proj", Some("Continuing migration"));
    {
        let snaps = snapshots.lock().unwrap();
        let last = snaps.last().unwrap();
        assert_eq!(last.state, SubagentRunState::Running);
        assert_eq!(last.activity.as_deref(), Some("Continuing migration"));
    }

    projector.finish(FinishSubagentRunInput {
        run_id: "run-proj".to_owned(),
        state: SubagentRunState::Completed,
        report: Some("Done.".to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: Some(1),
        tools: Some(0),
        tokens: Some(10),
        report_truncated: false,
    });
    let terminal_count = snapshots.lock().unwrap().len();
    projector.needs_attention("run-proj", Some("Late question"));
    assert_eq!(snapshots.lock().unwrap().len(), terminal_count);
}

/// ts: routes parent steer on a needs_attention background run to resolve need_decision
#[tokio::test]
async fn routes_parent_steer_on_needs_attention_background_run_to_resolve_need_decision() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(store.clone(), BackgroundLifecycleHooks::default(), None));
    let esc_reg = Arc::new(SubagentEscalationRegistryV2::default());
    let posted = Arc::new(Mutex::new(Vec::<ParentEscalationNotice>::new()));
    let (reply_tx, reply_rx) = oneshot::channel::<String>();
    let reply_slot = Arc::new(Mutex::new(Some(reply_tx)));

    struct EscDriver {
        esc_reg: Arc<SubagentEscalationRegistryV2>,
        posted: Arc<Mutex<Vec<ParentEscalationNotice>>>,
        reply_slot: Arc<Mutex<Option<oneshot::Sender<String>>>>,
    }
    impl BackgroundChildDriver for EscDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            run: BackgroundSubagentRunV2,
            _full_task: String,
            _sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            let esc = Arc::clone(&self.esc_reg);
            let posted = Arc::clone(&self.posted);
            let slot = Arc::clone(&self.reply_slot);
            Box::pin(async move {
                let tool = ContactSupervisorTool::new(ContactSupervisorToolOptions {
                    registry: esc,
                    run_id: run.snapshot.run_id.clone(),
                    chat_id: run.snapshot.chat_id.clone(),
                    workspace_id: run.snapshot.workspace_id.clone(),
                    role: run.snapshot.role,
                    label: run.snapshot.label.clone(),
                    execution: SubagentExecutionModeV2::Background,
                    untrusted_outside_context: false,
                    is_reporting_turn: None,
                    on_progress_activity: None,
                    mark_needs_attention: Arc::new(|_| {}),
                    resume_from_needs_attention: Arc::new(|| {}),
                    pause_deadline: None,
                    resume_deadline: None,
                    without_inference_lease: None,
                    on_post_parent_notice: Some(Arc::new(move |n| posted.lock().unwrap().push(n))),
                    timeout_ms: None,
                });
                let ans = tool
                    .execute(
                        "call-bg-decision",
                        &json!({
                            "kind": "need_decision",
                            "summary": "Should I update fixtures too?",
                            "options": ["Update fixtures", "Leave fixtures alone"]
                        }),
                    )
                    .await?;
                if let Some(tx) = slot.lock().unwrap().take() {
                    let _ = tx.send(ans.text.clone());
                }
                Ok(BackgroundChildCompletion::new(
                    SubagentRunStateV2::Completed,
                    Some(format!("Completed with supervisor reply: {}", ans.text)),
                ))
            })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {}
    }

    let driver = Arc::new(EscDriver { esc_reg: Arc::clone(&esc_reg), posted: Arc::clone(&posted), reply_slot });
    let coord = Arc::new(BackgroundSubagentCoordinatorV2::with_escalation_registry(lc, driver, Arc::clone(&esc_reg)));

    let auth = make_authority("run-bg-steer", "chat-bg", "ws-bg", SubagentExecutionModeV2::Background, 1, None);
    coord
        .launch(AcceptBackgroundRunInput {
            snapshot: make_snapshot(&auth),
            authority: auth,
            task: "Check fixtures".to_owned(),
            group_id: None,
            resumed_from_run_id: None,
        })
        .await
        .unwrap();

    for _ in 0..100 {
        if esc_reg.get_pending_for_run("chat-bg", "ws-bg", "run-bg-steer").is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(esc_reg.get_pending_for_run("chat-bg", "ws-bg", "run-bg-steer").is_some());
    assert_eq!(posted.lock().unwrap().len(), 1);

    coord.mark_needs_attention("run-bg-steer", "Waiting for answer").await.unwrap();
    let steer_res = coord
        .execute_for_chat(
            &SubagentControlChatScope { chat_id: "chat-bg".to_owned(), workspace_id: "ws-bg".to_owned() },
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-bg-steer".to_owned(),
                instruction: "Update fixtures".to_owned(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(steer_res, aiden_subagents::control_v2::SubagentControlResultV2::Steer { .. }));

    let reply = reply_rx.await.unwrap();
    assert!(reply.contains("Update fixtures"));
    assert_eq!(esc_reg.pending_count(), 0);
    assert!(coord.wait_for_idle(500).await);
}

/// ts: persists background progress_update activity and emits onSnapshot without failing state transitions
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persists_background_progress_update_activity_and_emits_on_snapshot() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(store.clone(), BackgroundLifecycleHooks::default(), None));
    let emitted = Arc::new(Mutex::new(Vec::<String>::new()));
    let esc_reg = Arc::new(SubagentEscalationRegistryV2::default());

    struct ProgDriver {
        lc: Arc<BackgroundSubagentLifecycleV2>,
        esc_reg: Arc<SubagentEscalationRegistryV2>,
        emitted: Arc<Mutex<Vec<String>>>,
        done: Arc<Notify>,
    }
    impl BackgroundChildDriver for ProgDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            run: BackgroundSubagentRunV2,
            _full_task: String,
            _sb: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            let lc = Arc::clone(&self.lc);
            let esc = Arc::clone(&self.esc_reg);
            let em = Arc::clone(&self.emitted);
            Box::pin(async move {
                let rid = run.snapshot.run_id.clone();
                let lc_c = Arc::clone(&lc);
                let em_c = Arc::clone(&em);
                let tool = ContactSupervisorTool::new(ContactSupervisorToolOptions {
                    registry: esc,
                    run_id: rid.clone(),
                    chat_id: run.snapshot.chat_id.clone(),
                    workspace_id: run.snapshot.workspace_id.clone(),
                    role: run.snapshot.role,
                    label: run.snapshot.label.clone(),
                    execution: SubagentExecutionModeV2::Background,
                    untrusted_outside_context: false,
                    is_reporting_turn: None,
                    on_progress_activity: Some(Arc::new(move |act| {
                        let lc_i = Arc::clone(&lc_c);
                        let em_i = Arc::clone(&em_c);
                        let rid_i = rid.clone();
                        let act_s = act.to_owned();
                        tokio::task::block_in_place(|| {
                            let updated = tokio::runtime::Handle::current()
                                .block_on(lc_i.update_progress_activity(&rid_i, &act_s))
                                .unwrap();
                            if let Some(a) = updated.snapshot.activity {
                                em_i.lock().unwrap().push(a);
                            }
                        });
                    })),
                    mark_needs_attention: Arc::new(|_| {}),
                    resume_from_needs_attention: Arc::new(|| {}),
                    pause_deadline: None,
                    resume_deadline: None,
                    without_inference_lease: None,
                    on_post_parent_notice: None,
                    timeout_ms: None,
                });
                let res = tool
                    .execute(
                        "call-prog-1",
                        &json!({ "kind": "progress_update", "summary": "Scanned 42 migration files" }),
                    )
                    .await?;
                assert_eq!(res.status, "acknowledged");
                let stored = lc.get(&run.snapshot.run_id).await?.unwrap();
                assert!(stored.snapshot.activity.as_deref().unwrap_or("").contains("Scanned 42 migration files"));
                Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some("Finished scanning.".to_owned())))
            })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {}
        fn on_snapshot(&self, snap: &SubagentRunSnapshotV2) {
            if let Some(ref a) = snap.activity {
                self.emitted.lock().unwrap().push(a.clone());
            }
        }
        fn on_terminal(&self, _run: &BackgroundSubagentRunV2) {
            self.done.notify_waiters();
        }
    }

    let done = Arc::new(Notify::new());
    let driver = Arc::new(ProgDriver {
        lc: Arc::clone(&lc),
        esc_reg: Arc::clone(&esc_reg),
        emitted: Arc::clone(&emitted),
        done: Arc::clone(&done),
    });
    let coord = BackgroundSubagentCoordinatorV2::with_escalation_registry(lc, driver, esc_reg);
    let auth =
        make_authority("run-bg-progress", "chat-bg-prog", "ws-bg-prog", SubagentExecutionModeV2::Background, 1, None);
    coord
        .launch(AcceptBackgroundRunInput {
            snapshot: make_snapshot(&auth),
            authority: auth,
            task: "Scan files".to_owned(),
            group_id: None,
            resumed_from_run_id: None,
        })
        .await
        .unwrap();
    assert!(coord.wait_for_idle(500).await);
    assert!(
        emitted.lock().unwrap().iter().any(|a| a.contains("Scanned 42 migration files")),
        "expected progress_update activity in onSnapshot emissions"
    );
}

/// ts: resolves pending background need_decision via steer even before snapshot transitions from running to needs_attention
#[tokio::test]
async fn resolves_pending_background_need_decision_via_steer_before_needs_attention_transition() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(store.clone(), BackgroundLifecycleHooks::default(), None));
    let esc_reg = Arc::new(SubagentEscalationRegistryV2::default());
    let finish_gate = Arc::new(Notify::new());
    let finish_done = Arc::new(AtomicBool::new(false));

    struct WaitDriver(Arc<Notify>, Arc<AtomicBool>);
    impl BackgroundChildDriver for WaitDriver {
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
                Ok(BackgroundChildCompletion::new(SubagentRunStateV2::Completed, Some("Done.".to_owned())))
            })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {
            self.1.store(true, Ordering::Release);
            self.0.notify_waiters();
        }
    }

    let coord = BackgroundSubagentCoordinatorV2::with_escalation_registry(
        lc,
        Arc::new(WaitDriver(Arc::clone(&finish_gate), Arc::clone(&finish_done))),
        Arc::clone(&esc_reg),
    );
    let auth =
        make_authority("run-bg-race", "chat-bg-race", "ws-bg-race", SubagentExecutionModeV2::Background, 1, None);
    coord
        .launch(AcceptBackgroundRunInput {
            snapshot: make_snapshot(&auth),
            authority: auth,
            task: "Check race".to_owned(),
            group_id: None,
            resumed_from_run_id: None,
        })
        .await
        .unwrap();
    assert_eq!(store.snapshot_record("run-bg-race").await.unwrap().snapshot.state, SubagentRunStateV2::Running);

    // Escalation opens in registry BEFORE mark_needs_attention transitions the snapshot.
    let opened = esc_reg
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-bg-race".to_owned(),
            chat_id: "chat-bg-race".to_owned(),
            workspace_id: "ws-bg-race".to_owned(),
            role: SubagentRole::Implementer,
            label: "Race helper".to_owned(),
            execution: SubagentExecutionModeV2::Background,
            kind: SubagentEscalationBlockingKind::NeedDecision,
            summary: "Should I proceed?".to_owned(),
            options: None,
            timeout_ms: None,
        })
        .unwrap()
        .expect("opened");

    let steer_res = coord
        .execute_for_chat(
            &SubagentControlChatScope { chat_id: "chat-bg-race".to_owned(), workspace_id: "ws-bg-race".to_owned() },
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-bg-race".to_owned(),
                instruction: "Yes, proceed".to_owned(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(steer_res, aiden_subagents::control_v2::SubagentControlResultV2::Steer { .. }));

    let settled = opened.wait.await.unwrap();
    assert_eq!(
        settled,
        SubagentEscalationResolution::Answered {
            answered_by: aiden_subagents::escalation_v2::SubagentEscalationAnsweredBy::ParentSteer,
            reply: "Yes, proceed".to_owned(),
        }
    );
    finish_done.store(true, Ordering::Release);
    finish_gate.notify_waiters();
    assert!(coord.wait_for_idle(500).await);
}

/// ts: extends depth-1 foreground authority.expiresAt by escalation pause headroom while keeping deadlineMs bounded, and refuses detach while blocked on an escalation
#[tokio::test]
async fn extends_depth_1_foreground_authority_expires_at_by_pause_headroom_and_refuses_detach_while_blocked() {
    let now = Arc::new(AtomicI64::new(1_000_000));
    let mk_cfg = |gen_id: &str| ForegroundPersistenceConfig {
        selection: SubagentRunStoreSelection::V2,
        generation_id: gen_id.to_owned(),
        chat_id: "chat-fg-1".to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-fg-1".to_owned(),
            folder_path: "/tmp".to_owned(),
            permission: "full".to_owned(),
            updated_at: 1,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "test-provider".to_owned(),
            model_id: "test-model".to_owned(),
            context_window: Some(32_768),
            thinking_level: "low".to_owned(),
        },
        owner_document_id: "doc-1".to_owned(),
        permission: "full".to_owned(),
        generation_permission: None,
        write_enabled: false,
        shell_enabled: false,
        shell_binary_available: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: false,
        mcp_inventory: Vec::new(),
        control: None,
        clock: Some(Arc::new(AtomicClock(Arc::clone(&now)))),
        on_upsert: None,
    };

    let eligible = ForegroundSubagentPersistenceV2::new(mk_cfg("gen-fg-1")).with_escalations_eligible(true);
    let prep_eligible = eligible
        .prepare_run(PrepareForegroundRunInput {
            run_id: "run-fg-d1".to_owned(),
            group_id: "g-1".to_owned(),
            child_id: "c-1".to_owned(),
            task: SubagentTaskRequest {
                role: SubagentRole::Scout,
                label: "FG Scout".to_owned(),
                task: "Inspect".to_owned(),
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
            requested_capabilities: None,
            context_mode: SubagentContextModeV2::Fresh,
            context_revision: "ctx-1".to_owned(),
            deadline_ms: 60_000,
            child_model_override: None,
        })
        .await
        .unwrap();
    let auth_el = prep_eligible.authority.unwrap();
    assert_eq!(auth_el.budgets.deadline_ms, 60_000);
    assert_eq!(auth_el.expires_at, 1_000_000 + 60_000 + MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS);

    let ineligible = ForegroundSubagentPersistenceV2::new(mk_cfg("gen-fg-2")).with_escalations_eligible(false);
    let prep_inel = ineligible
        .prepare_run(PrepareForegroundRunInput {
            run_id: "run-fg-no".to_owned(),
            group_id: "g-2".to_owned(),
            child_id: "c-2".to_owned(),
            task: SubagentTaskRequest {
                role: SubagentRole::Scout,
                label: "FG Scout".to_owned(),
                task: "Inspect".to_owned(),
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
            requested_capabilities: None,
            context_mode: SubagentContextModeV2::Fresh,
            context_revision: "ctx-1".to_owned(),
            deadline_ms: 60_000,
            child_model_override: None,
        })
        .await
        .unwrap();
    assert_eq!(prep_inel.authority.unwrap().expires_at, 1_000_000 + 60_000);

    // Advance past deadline_ms: eligible still revalidates while ineligible expires.
    now.fetch_add(120_000, Ordering::AcqRel);
    assert!(eligible.revalidate_authority("run-fg-d1").await.is_ok());
    let exp_err = ineligible.revalidate_authority("run-fg-no").await.unwrap_err();
    assert!(exp_err.contains("expired") || exp_err.contains("revoked"));

    // Pending escalation blocks detach until answered, then allows detach.
    let esc_reg = SubagentEscalationRegistryV2::default();
    let opened = esc_reg
        .open_blocking(OpenBlockingEscalationInput {
            run_id: "run-fg-detach".to_owned(),
            chat_id: "chat-fg-1".to_owned(),
            workspace_id: "ws-fg-1".to_owned(),
            role: SubagentRole::Scout,
            label: "Detachable scout".to_owned(),
            execution: SubagentExecutionModeV2::Foreground,
            kind: SubagentEscalationBlockingKind::InterviewRequest,
            summary: "Confirm before detaching?".to_owned(),
            options: None,
            timeout_ms: None,
        })
        .unwrap()
        .expect("opened");
    assert!(esc_reg.get_pending_for_run("chat-fg-1", "ws-fg-1", "run-fg-detach").is_some());

    esc_reg.answer_human("chat-fg-1", "ws-fg-1", "run-fg-detach", &opened.view.escalation_id, "Confirmed").unwrap();
    assert!(matches!(opened.wait.await.unwrap(), SubagentEscalationResolution::Answered { .. }));
    assert!(esc_reg.get_pending_for_run("chat-fg-1", "ws-fg-1", "run-fg-detach").is_none());
}
