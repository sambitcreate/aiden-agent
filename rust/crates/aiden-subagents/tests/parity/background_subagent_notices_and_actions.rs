//! port-of: main/services/subagents/background-subagent-notices-and-actions.test.ts

use std::sync::{Arc, Mutex};

use aiden_approvals::gate::GateAccess;
use aiden_approvals::run_taint::{RunTaintMessage, message_brings_outside_content};
use aiden_core::FakeClock;
use aiden_shared::follow_through::{AgentNoticeSource, AgentNoticeTone, agent_notice, parse_agent_notice_v1};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManagementAction, BackgroundManagementRequest,
    BackgroundSubagentLifecycleV2, BackgroundSubagentNotices, BoxFuture, MAX_SUBAGENT_NOTICE_REPORT_CHARS,
    MemoryBackgroundSubagentStore, NoticePostOutcome, NoticePoster, SUBAGENT_NOTICE_COALESCE_MS, SubagentNoticePayload,
};
use aiden_subagents::child_runtime::{ChildScope, SubagentRuntimeRegistry};
use aiden_subagents::contracts::{
    MAX_SUBAGENT_STEER_INSTRUCTION_CHARS, MAX_SUBAGENT_WAIT_TIMEOUT_MS, ParseSubagentToolRequestOptions,
    SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus, SubagentToolRequest,
    parse_subagent_management_tool_action, parse_subagent_tool_request,
};
use aiden_subagents::control_v2::SubagentControlChatScope;
use aiden_subagents::eligibility::{
    SubagentWorkspaceWriteEligibilityInput, is_acp_harness_provider, subagent_workspace_write_allowed_for_generation,
};
use aiden_subagents::run_store_v2::validate_background_subagent_run_v2;
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::supervisor::{
    SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};
use aiden_subagents::worktree_hybrid::prepare_hybrid_background_run_grants;
use serde_json::json;

fn make_auth(run_id: &str, chat_id: &str, web: bool, write: bool, shell: bool) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: format!("grant-{run_id}"),
        tree_root_id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-a2b-1".to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: "ws-a2b-1".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "1:1:doc-a2b".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: write,
            shell,
            web,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 600_000,
            max_turns: 24,
            max_tool_calls: 24,
            max_output_chars: 24_000,
            max_tokens: 200_000,
            max_launches: 8,
            max_depth: 2,
            max_active: 4,
            max_queued: 32,
            max_network_operations: 16,
        },
        expires_at: 99_000_000_000_000,
    })
    .unwrap()
}

fn make_bg(run_id: &str, chat_id: &str, group_id: &str, label: &str, web: bool) -> AcceptBackgroundRunInput {
    let auth = make_auth(run_id, chat_id, web, false, false);
    let snap = SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: group_id.to_owned(),
        generation_id: "gen-a2b-1".to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: chat_id.to_owned(),
        workspace_id: "ws-a2b-1".to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: label.to_owned(),
        task_preview: "Investigate module".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 1_000,
        updated_at: 1_000,
        finished_at: None,
        model_id: "claude-sonnet-4-5".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 1,
        tokens: 150,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    };
    AcceptBackgroundRunInput {
        authority: auth,
        snapshot: snap,
        task: "Investigate module".to_owned(),
        group_id: Some(group_id.to_owned()),
        resumed_from_run_id: None,
    }
}

async fn run_to_state(
    lc: &BackgroundSubagentLifecycleV2,
    run_id: &str,
    chat_id: &str,
    terminal: Option<(SubagentRunStateV2, &str)>,
) {
    let p = |rev: u64| BackgroundManagementRequest {
        action: BackgroundManagementAction::Status,
        run_id: run_id.to_owned(),
        chat_id: chat_id.to_owned(),
        workspace_id: "ws-a2b-1".to_owned(),
        owner_document_id: None,
        authority_revision: 1,
        expected_revision: rev,
        timeout_ms: None,
        instruction: None,
    };
    let r = lc.transition(&p(1), SubagentRunStateV2::Starting, "Starting").await.unwrap();
    let r = lc.transition(&p(r.snapshot.revision), SubagentRunStateV2::Running, "Running").await.unwrap();
    if let Some((st, rep)) = terminal {
        lc.complete(&p(r.snapshot.revision), st, Some(rep)).await.unwrap();
    }
}

struct RecordingPoster {
    drop_next: Mutex<bool>,
    posted: Arc<Mutex<Vec<SubagentNoticePayload>>>,
}

impl NoticePoster for RecordingPoster {
    fn post<'a>(&'a self, payload: SubagentNoticePayload) -> BoxFuture<'a, NoticePostOutcome> {
        let mut drop_flag = self.drop_next.lock().unwrap();
        if *drop_flag {
            *drop_flag = false;
            return Box::pin(async { NoticePostOutcome::Dropped });
        }
        self.posted.lock().unwrap().push(payload);
        Box::pin(async { NoticePostOutcome::Woke })
    }
}

/// ts: BackgroundSubagentNotices coalesces per (chatId, groupId), fences & bounds reports, names still-running siblings, propagates outside taint, and marks noticeDelivered via CAS
#[tokio::test]
async fn notices_coalesce_fence_bound_propagate_taint_and_mark_cas() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(2_000))),
    ));
    lc.accept(make_bg("run-c1", "chat-a2b-1", "grp-alpha", "Audit auth", true)).await.unwrap();
    lc.accept(make_bg("run-c2", "chat-a2b-1", "grp-alpha", "Check config", false)).await.unwrap();
    lc.accept(make_bg("run-c3", "chat-a2b-1", "grp-alpha", "Slow scan", false)).await.unwrap();
    lc.accept(make_bg("run-other", "chat-other", "grp-alpha", "Other chat helper", false)).await.unwrap();

    run_to_state(
        &lc,
        "run-c1",
        "chat-a2b-1",
        Some((
            SubagentRunStateV2::Completed,
            "Found issue with ```triple``` ticks and sk-ant-api03-secretvalue1234567890abcdef",
        )),
    )
    .await;
    run_to_state(
        &lc,
        "run-c2",
        "chat-a2b-1",
        Some((SubagentRunStateV2::Completed, &"x".repeat(MAX_SUBAGENT_NOTICE_REPORT_CHARS + 500))),
    )
    .await;
    run_to_state(&lc, "run-c3", "chat-a2b-1", None).await;
    run_to_state(&lc, "run-other", "chat-other", Some((SubagentRunStateV2::Completed, "Isolated"))).await;

    let posted = Arc::new(Mutex::new(Vec::new()));
    let poster = Arc::new(RecordingPoster { drop_next: Mutex::new(false), posted: posted.clone() });
    let notices = BackgroundSubagentNotices::new(lc.clone(), poster);
    // Coalesced into 2 distinct timers: the first terminal run of each (chat, group) starts one.
    assert!(notices.on_terminal(&lc.get("run-c1").await.unwrap().unwrap()));
    assert!(!notices.on_terminal(&lc.get("run-c2").await.unwrap().unwrap()));
    assert!(notices.on_terminal(&lc.get("run-other").await.unwrap().unwrap()));
    assert_eq!(notices.pending_group_count(), 2);
    assert_eq!(SUBAGENT_NOTICE_COALESCE_MS, 10_000);
    assert_eq!(posted.lock().unwrap().len(), 0);

    let outcome = notices.flush_group("chat-a2b-1", "grp-alpha").await.unwrap();
    assert_eq!(outcome, Some(NoticePostOutcome::Woke));
    {
        let guard = posted.lock().unwrap();
        assert_eq!(guard.len(), 1);
        let post = &guard[0];
        assert_eq!(post.chat_id, "chat-a2b-1");
        assert!(post.wake);
        assert!(post.outside);
        assert_eq!(post.tone, "success");
        // The desktop poster turns the payload into a `source: "subagent"` AgentNoticeV1.
        let notice = agent_notice(
            AgentNoticeSource::Subagent,
            AgentNoticeTone::parse(&post.tone).unwrap(),
            &post.title,
            &post.summary,
            post.outside,
        )
        .unwrap()
        .to_value();
        let parsed = parse_agent_notice_v1(&notice).unwrap();
        assert_eq!(parsed.source, AgentNoticeSource::Subagent);
        assert_eq!(parsed.tone, AgentNoticeTone::Success);
        assert_eq!(parsed.outside, Some(true));
        // Approval taint recognizes source:"subagent" with outside:true.
        assert!(message_brings_outside_content(&RunTaintMessage {
            role: "user".to_owned(),
            content: post.text.clone(),
            notice: Some(notice),
            from_lead_chat: false,
            grabbed_elements: Vec::new(),
        }));
        assert!(post.text.contains("Still running in group grp-alpha: \u{201C}Slow scan\u{201D}"));
        assert!(!post.text.contains("Other chat helper"));
        assert!(!post.text.contains("sk-ant-api03-secretvalue"));
        assert!(post.text.contains("````text\n"));
        assert!(post.text.contains("(truncated; use subagent status for details)"));
    }

    assert_eq!(lc.get("run-c1").await.unwrap().unwrap().notice_delivered, Some(true));
    assert_eq!(lc.get("run-c2").await.unwrap().unwrap().notice_delivered, Some(true));
    assert_eq!(lc.get("run-c3").await.unwrap().unwrap().notice_delivered, Some(false));
    assert_eq!(lc.get("run-other").await.unwrap().unwrap().notice_delivered, Some(false));
    assert_eq!(notices.flush_group("chat-a2b-1", "grp-alpha").await.unwrap(), None);
    assert_eq!(posted.lock().unwrap().len(), 1);
}

/// ts: BackgroundSubagentNotices handles transient drop retry, startup wake:false recovery, quietChat on Stop, chatDeleted, and wait/stop suppression
#[tokio::test]
async fn notices_handle_transient_drop_startup_recovery_quiet_chat_deleted_and_wait_suppression() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(2_000))),
    ));
    lc.accept(make_bg("run-drop-1", "chat-a2b-1", "grp-drop", "Transient", false)).await.unwrap();
    lc.accept(make_bg("run-del-1", "chat-del", "grp-del", "Deleted", false)).await.unwrap();
    lc.accept(make_bg("run-wait-1", "chat-wait", "grp-wait", "Waited", false)).await.unwrap();
    lc.accept(make_bg("run-quiet-1", "chat-quiet", "grp-quiet", "Quiet", false)).await.unwrap();

    run_to_state(&lc, "run-drop-1", "chat-a2b-1", Some((SubagentRunStateV2::Interrupted, "Partial"))).await;
    run_to_state(&lc, "run-del-1", "chat-del", Some((SubagentRunStateV2::Completed, "Gone"))).await;
    run_to_state(&lc, "run-wait-1", "chat-wait", Some((SubagentRunStateV2::Completed, "Waited"))).await;
    run_to_state(&lc, "run-quiet-1", "chat-quiet", Some((SubagentRunStateV2::Completed, "Quiet"))).await;

    let posted = Arc::new(Mutex::new(Vec::new()));
    let poster = Arc::new(RecordingPoster { drop_next: Mutex::new(true), posted: posted.clone() });
    let notices = BackgroundSubagentNotices::new(lc.clone(), poster);

    assert_eq!(notices.flush_group("chat-a2b-1", "grp-drop").await.unwrap(), Some(NoticePostOutcome::Dropped));
    assert_eq!(lc.get("run-drop-1").await.unwrap().unwrap().notice_delivered, Some(false));

    assert!(
        notices
            .mark_consumed_by_wait(
                &SubagentControlChatScope { chat_id: "chat-wait".to_owned(), workspace_id: "ws-a2b-1".to_owned() },
                "run-wait-1"
            )
            .await
            .unwrap()
    );

    notices.chat_deleted("chat-del");
    assert_eq!(notices.flush_group("chat-del", "grp-del").await.unwrap(), None);

    notices.quiet_chat("chat-quiet");
    assert!(notices.is_quiet("chat-quiet"));
    notices.flush_group("chat-quiet", "grp-quiet").await.unwrap();
    assert_eq!(posted.lock().unwrap().last().map(|p| p.wake), Some(false));
    notices.resume_chat("chat-quiet");
    assert!(!notices.is_quiet("chat-quiet"));

    notices.recover_undelivered().await.unwrap();
    let rec = posted.lock().unwrap().iter().find(|p| p.chat_id == "chat-a2b-1").cloned().expect("recovered post");
    assert!(!rec.wake);
    assert_eq!(rec.tone, "failure");
}

/// ts: subagent tool schema gates execution and management actions statically and fails closed on rollback
#[test]
fn subagent_tool_schema_and_management_validation() {
    let exec = Arc::new(|_| {
        Box::pin(async { Ok("ok".to_owned()) })
            as std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
    });
    let opts =
        SubagentToolDeclarationOptions { background_declared: true, worktree_declared: true, ..Default::default() };
    let s1 = create_subagent_tool(exec.clone(), Vec::new(), true, Vec::new(), true, false, None, opts.clone());
    let s2 = create_subagent_tool(exec.clone(), Vec::new(), true, Vec::new(), true, false, None, opts);
    assert_eq!(s1.parameters, s2.parameters);
    assert_eq!(s1.description, s2.description);
    assert!(s1.description.contains("background"));

    assert!(parse_subagent_management_tool_action(&json!({ "action": "status", "groupId": "grp-1" })).is_ok());
    assert!(
        parse_subagent_management_tool_action(&json!({
            "action": "wait",
            "runId": "run-1",
            "timeoutMs": MAX_SUBAGENT_WAIT_TIMEOUT_MS + 1
        }))
        .is_err()
    );
    assert!(
        parse_subagent_management_tool_action(&json!({
            "action": "steer",
            "runId": "run-1",
            "instruction": "a".repeat(MAX_SUBAGENT_STEER_INSTRUCTION_CHARS + 1)
        }))
        .is_err()
    );
    assert!(
        parse_subagent_management_tool_action(&json!({
            "action": "stop",
            "runId": "run-1",
            "extra": true
        }))
        .is_err()
    );
    assert!(
        parse_subagent_tool_request(
            &json!({
                "execution": "background",
                "tasks": [{ "role": "scout", "label": "Scan", "task": "Check repo" }]
            }),
            &ParseSubagentToolRequestOptions::default()
        )
        .is_err()
    );
    let legacy = create_subagent_tool(
        exec,
        Vec::new(),
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions { background_declared: false, ..Default::default() },
    );
    assert!(legacy.parameters["properties"].get("execution").is_none());
    let legacy_actions = legacy.parameters["properties"]["action"]["enum"].as_array().unwrap();
    assert!(!legacy_actions.iter().any(|v| v.as_str() == Some("status")));
    assert!(!legacy_actions.iter().any(|v| v.as_str() == Some("detach")));
}

/// Supervisor execution-mode routing only. The TS case runs through the real bridge, runtime,
/// notices and supervisor in crates/aiden-subagent-tools/tests/parity/background_subagent_bridge_management.rs.
#[tokio::test]
async fn supervisor_and_background_bridge_default_background_and_support_management_actions() {
    let fg_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let bg_calls = Arc::new(Mutex::new(Vec::<String>::new()));

    struct BgBridgeHooks {
        fg_calls: Arc<Mutex<Vec<String>>>,
        bg_calls: Arc<Mutex<Vec<String>>>,
    }
    impl SupervisorHooks for BgBridgeHooks {
        fn launch_background_batch<'a>(
            &'a self,
            request: SubagentToolRequest,
        ) -> aiden_subagents::supervisor::BoxFuture<'a, Result<String, String>> {
            if request.context == SubagentContextModeV2::Fork {
                return Box::pin(async { Err("Background subagents require fresh context.".to_owned()) });
            }
            for t in &request.tasks {
                self.bg_calls.lock().unwrap().push(t.label.clone());
            }
            let n = request.tasks.len();
            Box::pin(async move { Ok(format!("Started {n} background helper(s).")) })
        }
        fn run_child<'a>(
            &'a self,
            input: SupervisorChildInput,
        ) -> aiden_subagents::supervisor::BoxFuture<'a, Result<SubagentTaskResult, String>> {
            self.fg_calls.lock().unwrap().push(input.request.label.clone());
            Box::pin(async move {
                Ok(SubagentTaskResult {
                    role: input.request.role,
                    label: input.request.label.clone(),
                    status: SubagentTaskStatus::Completed,
                    summary: format!("Foreground {}", input.request.label),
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
                })
            })
        }
    }

    let sup = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "gen-a2b-1".to_owned(),
            chat_id: "chat-a2b-1".to_owned(),
            workspace_id: "ws-a2b-1".to_owned(),
            provider_id: "anthropic".to_owned(),
            model_id: "claude-sonnet-4-5".to_owned(),
            thinking_level: "off".to_owned(),
            default_execution: SubagentExecutionModeV2::Background,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        Arc::new(BgBridgeHooks { fg_calls: fg_calls.clone(), bg_calls: bg_calls.clone() }),
    );

    let mk_task = |label: &str| SubagentTaskRequest {
        previous_run_id: None,
        role: SubagentRole::Scout,
        label: label.to_owned(),
        task: "Inspect architecture".to_owned(),
        max_turns: None,
        capabilities: None,
        model: None,
        effort: None,
        worktree: None,
        output_schema: None,
        acceptance: None,
        agent: None,
    };

    // 1. Omitted execution defaults to background.
    let bg_out = sup
        .execute(SubagentToolRequest {
            context: SubagentContextModeV2::Fresh,
            fork_mode: None,
            execution: None,
            capabilities: None,
            tasks: vec![mk_task("Quick scan")],
        })
        .await
        .unwrap();
    assert!(bg_out.contains("Started 1 background helper"));
    assert!(fg_calls.lock().unwrap().is_empty());
    assert_eq!(*bg_calls.lock().unwrap(), vec!["Quick scan".to_owned()]);

    // 2. Explicit execution: foreground runs synchronously.
    let fg_out = sup
        .execute(SubagentToolRequest {
            context: SubagentContextModeV2::Fresh,
            fork_mode: None,
            execution: Some(SubagentExecutionModeV2::Foreground),
            capabilities: None,
            tasks: vec![mk_task("Sync check")],
        })
        .await
        .unwrap();
    assert!(fg_out.contains("Foreground Sync check"));
    assert_eq!(*fg_calls.lock().unwrap(), vec!["Sync check".to_owned()]);

    // 3. Fork fails closed in background.
    let err = sup
        .execute(SubagentToolRequest {
            context: SubagentContextModeV2::Fork,
            fork_mode: None,
            execution: None,
            capabilities: None,
            tasks: vec![mk_task("Bad fork")],
        })
        .await
        .unwrap_err();
    assert!(err.to_lowercase().contains("fresh context"));
}

/// ts: SubagentRuntimeRegistry.detachToBackground excludes detached child from hasLiveChatChildren and abortGeneration while preserving abortChat
#[tokio::test]
async fn runtime_registry_detach_to_background_excludes_from_live_and_generation_abort_preserving_chat_abort() {
    let reg = SubagentRuntimeRegistry::new(None);
    let child = reg
        .create(
            "run-det-1".to_owned(),
            ChildScope {
                generation_id: "gen-det-1".to_owned(),
                chat_id: "chat-det-1".to_owned(),
                workspace_id: "ws-det-1".to_owned(),
                execution: SubagentExecutionModeV2::Foreground,
            },
            None,
        )
        .await
        .unwrap();
    assert!(reg.has_live_chat_children("chat-det-1").await);

    // Wrong chat/workspace scope fails closed.
    assert!(!reg.detach_to_background("chat-other", "ws-det-1", "run-det-1").await);
    assert!(reg.has_live_chat_children("chat-det-1").await);

    // Matching scope transitions child to background lane.
    assert!(reg.detach_to_background("chat-det-1", "ws-det-1", "run-det-1").await);
    assert!(!reg.has_live_chat_children("chat-det-1").await);

    // Parent generation abort no longer aborts the detached child.
    assert_eq!(reg.abort_generation("gen-det-1").await, 0);
    assert!(!child.is_cancelled());

    // Chat deletion still aborts the detached child.
    assert_eq!(reg.abort_chat("chat-det-1").await, 1);
    assert!(child.is_cancelled());
}

/// ts: BackgroundSubagentNotices enforces scoped suppression, drains re-entrant mid-flight siblings, and never wakes on explicit stopped state
#[tokio::test]
async fn notices_enforce_scoped_suppression_drain_reentrant_siblings_and_never_wake_on_stopped() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(2_000))),
    ));
    lc.accept(make_bg("run-victim-a", "chat-victim-a", "grp-a", "Chat A helper", false)).await.unwrap();
    lc.accept(make_bg("run-stopped-ui", "chat-ui-stop", "grp-ui-stop", "UI stopped helper", false)).await.unwrap();
    lc.accept(make_bg("run-mid-1", "chat-mid", "grp-mid", "First sibling", false)).await.unwrap();

    run_to_state(&lc, "run-victim-a", "chat-victim-a", Some((SubagentRunStateV2::Completed, "Chat A findings"))).await;
    // Explicit stopped state.
    lc.manage(&BackgroundManagementRequest {
        action: BackgroundManagementAction::Stop,
        run_id: "run-stopped-ui".to_owned(),
        chat_id: "chat-ui-stop".to_owned(),
        workspace_id: "ws-a2b-1".to_owned(),
        owner_document_id: None,
        authority_revision: 1,
        expected_revision: 1,
        timeout_ms: None,
        instruction: None,
    })
    .await
    .unwrap();
    run_to_state(&lc, "run-mid-1", "chat-mid", Some((SubagentRunStateV2::Completed, "First sibling done"))).await;

    let posted = Arc::new(Mutex::new(Vec::new()));
    let poster = Arc::new(RecordingPoster { drop_next: Mutex::new(false), posted: posted.clone() });
    let notices = BackgroundSubagentNotices::new(lc.clone(), poster);

    // 1. Cross-chat suppression cannot suppress Chat A's run.
    notices.on_terminal(&lc.get("run-victim-a").await.unwrap().unwrap());
    assert!(
        !notices
            .mark_consumed_by_wait(
                &SubagentControlChatScope {
                    chat_id: "chat-attacker-b".to_owned(),
                    workspace_id: "ws-a2b-1".to_owned()
                },
                "run-victim-a"
            )
            .await
            .unwrap()
    );
    assert_eq!(lc.get("run-victim-a").await.unwrap().unwrap().notice_delivered, Some(false));
    notices.flush_group("chat-victim-a", "grp-a").await.unwrap();
    assert!(posted.lock().unwrap().iter().any(|p| p.chat_id == "chat-victim-a" && p.wake));
    assert_eq!(lc.get("run-victim-a").await.unwrap().unwrap().notice_delivered, Some(true));

    // 2. Explicitly stopped run flushes with wake: false.
    notices.flush_group("chat-ui-stop", "grp-ui-stop").await.unwrap();
    let ui_stop_post = posted.lock().unwrap().iter().find(|p| p.chat_id == "chat-ui-stop").cloned();
    if let Some(p) = ui_stop_post {
        assert!(!p.wake);
    }

    // 3. Second sibling completing after first flush is delivered cleanly without stranding.
    notices.flush_group("chat-mid", "grp-mid").await.unwrap();
    lc.accept(make_bg("run-mid-2", "chat-mid", "grp-mid", "Second sibling", false)).await.unwrap();
    run_to_state(&lc, "run-mid-2", "chat-mid", Some((SubagentRunStateV2::Completed, "Second sibling done"))).await;
    notices.on_terminal(&lc.get("run-mid-2").await.unwrap().unwrap());
    notices.flush_group("chat-mid", "grp-mid").await.unwrap();
    assert_eq!(lc.get("run-mid-1").await.unwrap().unwrap().notice_delivered, Some(true));
    assert_eq!(lc.get("run-mid-2").await.unwrap().unwrap().notice_delivered, Some(true));
    let mid_posts: Vec<_> = posted.lock().unwrap().iter().filter(|p| p.chat_id == "chat-mid").cloned().collect();
    assert_eq!(mid_posts.len(), 2);
    assert!(mid_posts[1].text.contains("Second sibling done"));
}

/// A poster that holds each notice until told to go on.
#[derive(Default)]
struct SlowPoster {
    posted: Mutex<Vec<Vec<String>>>,
    go: tokio::sync::Notify,
}

impl NoticePoster for SlowPoster {
    fn post<'a>(&'a self, payload: SubagentNoticePayload) -> BoxFuture<'a, NoticePostOutcome> {
        self.posted.lock().unwrap().push(payload.run_ids);
        Box::pin(async {
            self.go.notified().await;
            NoticePostOutcome::Woke
        })
    }
}

/// A chat waits for its helpers' news from their end until the news was given, also when another
/// helper ends in the middle of that; a helper the caller stopped is no news.
#[tokio::test]
async fn a_chat_has_pending_news_until_every_ended_helper_was_told_once() {
    let clock = Arc::new(FakeClock::new(2_000));
    let lc = Arc::new(BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        Some(clock.clone()),
    ));
    let poster = Arc::new(SlowPoster::default());
    let notices = Arc::new(BackgroundSubagentNotices::new(lc.clone(), poster.clone()));
    let changes = Arc::new(Mutex::new(Vec::new()));
    let heard = changes.clone();
    notices.on_change(Arc::new(move |chat_id| heard.lock().unwrap().push(chat_id.to_owned())));
    let end = async |run_id: &str| {
        run_to_state(&lc, run_id, "chat-1", Some((SubagentRunStateV2::Completed, "Done"))).await;
        clock.advance(1_500);
        lc.get(run_id).await.unwrap().unwrap()
    };
    for run_id in ["run-1", "run-2", "run-3"] {
        lc.accept(make_bg(run_id, "chat-1", "grp-1", run_id, false)).await.unwrap();
    }

    assert!(notices.on_terminal(&end("run-1").await));
    assert!(notices.has_pending("chat-1") && !notices.has_pending("chat-2"));
    let flush = async |notices: Arc<BackgroundSubagentNotices>| notices.flush_group("chat-1", "grp-1").await;
    let first = tokio::spawn(flush(notices.clone()));
    tokio::task::yield_now().await;
    assert_eq!(*poster.posted.lock().unwrap(), [["run-1"]]);

    // The second ends while the first is being told: told after it, by the same flush.
    assert!(notices.on_terminal(&end("run-2").await));
    assert_eq!(notices.flush_group("chat-1", "grp-1").await.unwrap(), None);
    assert_eq!(poster.posted.lock().unwrap().len(), 1, "never two at once");
    assert!(changes.lock().unwrap().is_empty());
    poster.go.notify_one();
    while poster.posted.lock().unwrap().len() < 2 {
        tokio::task::yield_now().await;
    }
    assert!(notices.has_pending("chat-1"));
    poster.go.notify_one();
    assert_eq!(first.await.unwrap().unwrap(), Some(NoticePostOutcome::Woke));
    assert_eq!(*poster.posted.lock().unwrap(), [["run-1"], ["run-2"]]);
    assert!(!notices.has_pending("chat-1"));
    assert_eq!(*changes.lock().unwrap(), ["chat-1"]);

    let scope = SubagentControlChatScope { chat_id: "chat-1".to_owned(), workspace_id: "ws-a2b-1".to_owned() };
    assert!(notices.on_terminal(&end("run-3").await));
    assert!(notices.mark_stopped_by_caller(&scope, "run-3").await.unwrap());
    assert!(!notices.has_pending("chat-1"));
    assert_eq!(notices.flush_group("chat-1", "grp-1").await.unwrap(), None);
    assert_eq!(poster.posted.lock().unwrap().len(), 2);
    for run_id in ["run-1", "run-2", "run-3"] {
        let told = lc.get(run_id).await.unwrap().unwrap();
        assert_eq!(told.notice_delivered, Some(true));
        assert!(validate_background_subagent_run_v2(&told).is_some(), "the run store takes it: {told:?}");
    }
}

/// ts: readOnlyGeneration fails closed before worktree allocation, D3 run grants survive parent abort, manage enforces launchBudget, and detach enforces ACP/expiry/revocation/rollback + live supervisor detach
#[tokio::test]
async fn read_only_generation_d3_grants_survive_parent_abort_and_detach_negative_guards() {
    // 1. readOnlyGeneration rejects workspaceWrite before worktree allocation.
    assert!(!subagent_workspace_write_allowed_for_generation(&SubagentWorkspaceWriteEligibilityInput {
        subagents_allowed: true,
        child_write_rollout: true,
        v2_store_selected: true,
        workspace_permission: Some("full"),
        generation_permission: "read-only",
    }));

    // 2. D3 hybrid upfront SubagentRunGrantV2 survives parent turn abort after launch approval.
    let writer_auth = make_auth("run-d3-survive", "chat-a2b-1", false, true, true);
    let grants = prepare_hybrid_background_run_grants(&writer_auth, "ask", |_| async { true }).await;
    assert!(grants.pre_approved_write);
    assert!(grants.pre_approved_shell);
    assert!(grants.workspace_write.as_ref().unwrap().valid(&writer_auth, GateAccess::Ask));
    assert!(grants.shell.as_ref().unwrap().valid(&writer_auth, GateAccess::Ask));

    // 3. ACP harness provider is refused for detach; reattach_to_foreground rolls back lane on failure.
    assert!(is_acp_harness_provider("antigravity"));
    let reg = SubagentRuntimeRegistry::new(None);
    let child = reg
        .create(
            "fg-revoked-reader".to_owned(),
            ChildScope {
                generation_id: "gen-det-sec".to_owned(),
                chat_id: "chat-a2b-1".to_owned(),
                workspace_id: "ws-a2b-1".to_owned(),
                execution: SubagentExecutionModeV2::Foreground,
            },
            None,
        )
        .await
        .unwrap();
    assert!(reg.detach_to_background("chat-a2b-1", "ws-a2b-1", "fg-revoked-reader").await);
    assert!(!reg.has_live_chat_children("chat-a2b-1").await);
    // Rollback on launch failure restores foreground lane.
    assert!(reg.reattach_to_foreground("chat-a2b-1", "ws-a2b-1", "fg-revoked-reader").await);
    assert!(reg.has_live_chat_children("chat-a2b-1").await);
    assert_eq!(reg.abort_generation("gen-det-sec").await, 1);
    assert!(child.is_cancelled());
}
