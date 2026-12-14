//! port-of: main/services/subagents/background-lifecycle-v2.test.ts

use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2, SubagentMcpScopeV2,
    SubagentMcpToolScopeV2, create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManagementAction, BackgroundManagementRequest,
    BackgroundSubagentLifecycleV2, MemoryBackgroundSubagentStore,
};
use aiden_subagents::management_v2::parse_subagent_management_request_v2;
use aiden_subagents::run_store_v2::{
    BackgroundSubagentEventKindV2, BackgroundSubagentEventV2, MAX_BACKGROUND_STEERS_V2,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};
use serde_json::json;

fn make_auth(
    context: SubagentContextModeV2,
    depth: u32,
    parent_run_id: Option<String>,
    caps: SubagentCapabilitySetV2,
    expires_at: i64,
) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-background".to_owned(),
        tree_root_id: parent_run_id.clone().unwrap_or_else(|| "run-background".to_owned()),
        run_id: "run-background".to_owned(),
        parent_run_id,
        depth,
        authority_revision: 3,
        generation_id: "generation-background".to_owned(),
        chat_id: "chat-background".to_owned(),
        workspace_id: "workspace-background".to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "1:2:background".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context,
        thinking_level: "high".to_owned(),
        capabilities: caps,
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
        expires_at,
    })
    .expect("auth")
}

fn default_caps() -> SubagentCapabilitySetV2 {
    SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: false,
        shell: false,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    }
}

fn make_snap(auth: &SubagentAuthorityV2) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: auth.run_id.clone(),
        group_id: "group-background".to_owned(),
        generation_id: auth.generation_id.clone(),
        child_id: "child-background".to_owned(),
        chat_id: auth.chat_id.clone(),
        workspace_id: auth.workspace_id.clone(),
        revision: 1,
        role: SubagentRole::Scout,
        label: "Background scout".to_owned(),
        task_preview: "Inspect later".to_owned(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: 10,
        updated_at: 10,
        finished_at: None,
        model_id: "model".to_owned(),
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
        execution: SubagentExecutionModeV2::Background,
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

fn req(action: BackgroundManagementAction, revision: u64) -> BackgroundManagementRequest {
    BackgroundManagementRequest {
        action,
        run_id: "run-background".to_owned(),
        chat_id: "chat-background".to_owned(),
        workspace_id: "workspace-background".to_owned(),
        owner_document_id: Some("1:2:background".to_owned()),
        authority_revision: 3,
        expected_revision: revision,
        timeout_ms: (action == BackgroundManagementAction::Wait).then_some(100),
        instruction: (action == BackgroundManagementAction::Steer).then(|| "Focus on the newest evidence.".to_owned()),
    }
}

/// ts: acceptance is acknowledged only after durable queued evidence
#[tokio::test]
async fn acceptance_is_acknowledged_only_after_durable_queued_evidence() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lifecycle = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    store.set_fail(true).await;
    assert!(
        lifecycle
            .accept(AcceptBackgroundRunInput {
                authority: auth.clone(),
                snapshot: make_snap(&auth),
                task: "Inspect later".to_owned(),
                group_id: None,
                resumed_from_run_id: None,
            })
            .await
            .is_err()
    );
    store.set_fail(false).await;
    let receipt = lifecycle
        .accept(AcceptBackgroundRunInput {
            authority: auth.clone(),
            snapshot: make_snap(&auth),
            task: "Inspect later".to_owned(),
            group_id: None,
            resumed_from_run_id: None,
        })
        .await
        .unwrap();
    assert!(receipt.accepted);
    assert_eq!(receipt.run_id, "run-background");
    assert_eq!(receipt.revision, 1);
    assert_eq!(receipt.state, SubagentRunStateV2::Queued);
    let saved = store.snapshot_record("run-background").await.unwrap();
    assert_eq!(saved.events[0].kind, BackgroundSubagentEventKindV2::Accepted);
}

/// ts: Slice A2a denies fork, depth>1, parentRunId, and delegation on background while admitting depth-1 fresh write/shell/web/mcp
#[tokio::test]
async fn slice_a2a_denies_fork_depth_gt_1_parent_run_id_and_delegation_while_admitting_depth_1_fresh() {
    for bad in [
        make_auth(SubagentContextModeV2::Fork, 1, None, default_caps(), 99_000_000_000_000),
        make_auth(SubagentContextModeV2::Fresh, 2, Some("parent-run".to_owned()), default_caps(), 99_000_000_000_000),
        make_auth(
            SubagentContextModeV2::Fresh,
            1,
            None,
            SubagentCapabilitySetV2 { delegation: true, ..default_caps() },
            99_000_000_000_000,
        ),
    ] {
        let lc = BackgroundSubagentLifecycleV2::new(
            Arc::new(MemoryBackgroundSubagentStore::new()),
            BackgroundLifecycleHooks::default(),
            Some(Arc::new(FakeClock::new(20))),
        );
        assert!(
            lc.accept(AcceptBackgroundRunInput {
                authority: bad.clone(),
                snapshot: make_snap(&bad),
                task: "No".to_owned(),
                group_id: None,
                resumed_from_run_id: None,
            })
            .await
            .is_err()
        );
    }

    for caps in [
        SubagentCapabilitySetV2 { workspace_write: true, ..default_caps() },
        SubagentCapabilitySetV2 { shell: true, ..default_caps() },
        SubagentCapabilitySetV2 { web: true, ..default_caps() },
        SubagentCapabilitySetV2 {
            mcp: vec![SubagentMcpScopeV2 {
                server_id: "srv".to_owned(),
                connection_fingerprint: "e".repeat(64),
                tools: vec![SubagentMcpToolScopeV2::Read { tool_name: "read".to_owned(), schema_hash: "f".repeat(64) }],
            }],
            ..default_caps()
        },
    ] {
        let good = make_auth(SubagentContextModeV2::Fresh, 1, None, caps, 99_000_000_000_000);
        let lc = BackgroundSubagentLifecycleV2::new(
            Arc::new(MemoryBackgroundSubagentStore::new()),
            BackgroundLifecycleHooks::default(),
            Some(Arc::new(FakeClock::new(20))),
        );
        assert!(
            lc.accept(AcceptBackgroundRunInput {
                authority: good.clone(),
                snapshot: make_snap(&good),
                task: "Depth-1 background".to_owned(),
                group_id: None,
                resumed_from_run_id: None,
            })
            .await
            .unwrap()
            .accepted
        );
    }
}

/// ts: strict management parsing rejects unknown fields and stale owner bindings
#[tokio::test]
async fn strict_management_parsing_rejects_unknown_fields_and_stale_owner_bindings() {
    assert!(
        parse_subagent_management_request_v2(&json!({
            "version": 2,
            "action": "status",
            "runId": "run-background",
            "retry": true
        }))
        .is_err()
    );
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    lc.accept(AcceptBackgroundRunInput {
        authority: auth.clone(),
        snapshot: make_snap(&auth),
        task: "Inspect later".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();

    let mut bad_chat = req(BackgroundManagementAction::Status, 1);
    bad_chat.chat_id = "chat-other".to_owned();
    assert!(lc.manage(&bad_chat).await.is_err());

    let mut bad_ws = req(BackgroundManagementAction::Status, 1);
    bad_ws.workspace_id = "workspace-other".to_owned();
    assert!(lc.manage(&bad_ws).await.is_err());

    let mut bad_doc = req(BackgroundManagementAction::Status, 1);
    bad_doc.owner_document_id = Some("other".to_owned());
    assert!(lc.manage(&bad_doc).await.is_err());

    let mut bad_auth_rev = req(BackgroundManagementAction::Status, 1);
    bad_auth_rev.authority_revision = 4;
    assert!(lc.manage(&bad_auth_rev).await.is_err());

    let bad_rev = req(BackgroundManagementAction::Status, 2);
    assert!(lc.manage(&bad_rev).await.is_err());
}

/// ts: state machine permits needs-attention recovery and terminal unknown but rejects skips
#[tokio::test]
async fn state_machine_permits_needs_attention_recovery_and_terminal_unknown_but_rejects_skips() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(25))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    lc.accept(AcceptBackgroundRunInput {
        authority: auth.clone(),
        snapshot: make_snap(&auth),
        task: "Inspect later".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();

    // Cannot skip queued -> running directly.
    assert!(
        lc.transition(&req(BackgroundManagementAction::Status, 1), SubagentRunStateV2::Running, "Running")
            .await
            .is_err()
    );
    let r = lc
        .transition(&req(BackgroundManagementAction::Status, 1), SubagentRunStateV2::Starting, "Starting")
        .await
        .unwrap();
    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Running",
        )
        .await
        .unwrap();
    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::NeedsAttention,
            "Should I overwrite\nthe existing migration?",
        )
        .await
        .unwrap();
    assert_eq!(r.snapshot.activity.as_deref(), Some("Should I overwrite the existing migration?"));

    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Resumed",
        )
        .await
        .unwrap();
    let long_prompt = format!("Approve {}", "a very long pending approval request ".repeat(20));
    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::NeedsAttention,
            &long_prompt,
        )
        .await
        .unwrap();
    assert!(r.snapshot.activity.as_deref().unwrap().chars().count() <= 160);

    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Resumed",
        )
        .await
        .unwrap();
    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::NeedsAttention,
            "   ",
        )
        .await
        .unwrap();
    assert_eq!(r.snapshot.activity.as_deref(), Some("Needs attention."));

    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Resumed",
        )
        .await
        .unwrap();
    let unknown = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Unknown,
            "Outcome could not be proven.",
        )
        .await
        .unwrap();
    assert_eq!(unknown.snapshot.state, SubagentRunStateV2::Unknown);
    assert!(unknown.snapshot.finished_at.is_some());
}

/// ts: wait and steer are durable, bounded, and state constrained
#[tokio::test]
async fn wait_and_steer_are_durable_bounded_and_state_constrained() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(25))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    lc.accept(AcceptBackgroundRunInput {
        authority: auth.clone(),
        snapshot: make_snap(&auth),
        task: "Inspect later".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();

    // Cannot steer while queued.
    assert!(lc.manage(&req(BackgroundManagementAction::Steer, 1)).await.is_err());

    let r = lc
        .transition(&req(BackgroundManagementAction::Status, 1), SubagentRunStateV2::Starting, "Starting")
        .await
        .unwrap();
    let mut r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Running",
        )
        .await
        .unwrap();
    r = lc.manage(&req(BackgroundManagementAction::Wait, r.snapshot.revision)).await.unwrap();
    assert_eq!(r.wait_count, 1);
    assert_eq!(r.waited_ms, 100);

    for _ in 0..MAX_BACKGROUND_STEERS_V2 {
        r = lc.manage(&req(BackgroundManagementAction::Steer, r.snapshot.revision)).await.unwrap();
    }
    assert!(lc.manage(&req(BackgroundManagementAction::Steer, r.snapshot.revision)).await.is_err());
}

/// ts: startup, deletion, revocation, shutdown, and explicit stop durably terminalize active work
#[tokio::test]
async fn startup_deletion_revocation_shutdown_and_explicit_stop_durably_terminalize_active_work() {
    for mode in ["startup", "chat", "workspace", "shutdown", "stop"] {
        let store = Arc::new(MemoryBackgroundSubagentStore::new());
        let stopped = Arc::new(Mutex::new(Vec::<String>::new()));
        let s1 = stopped.clone();
        let lc = BackgroundSubagentLifecycleV2::new(
            store.clone(),
            BackgroundLifecycleHooks {
                stop: Some(Arc::new(move |_, reason| {
                    s1.lock().unwrap().push(reason.to_owned());
                    Ok(())
                })),
                steer: None,
            },
            Some(Arc::new(FakeClock::new(20))),
        );
        let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
        lc.accept(AcceptBackgroundRunInput {
            authority: auth.clone(),
            snapshot: make_snap(&auth),
            task: "Inspect later".to_owned(),
            group_id: None,
            resumed_from_run_id: None,
        })
        .await
        .unwrap();
        match mode {
            "startup" => {
                lc.reconcile_startup().await.unwrap();
            }
            "chat" => {
                lc.chat_deleted("chat-background").await.unwrap();
            }
            "workspace" => {
                lc.workspace_revoked("workspace-background").await.unwrap();
            }
            "shutdown" => {
                lc.shutdown().await.unwrap();
            }
            "stop" => {
                lc.manage(&req(BackgroundManagementAction::Stop, 1)).await.unwrap();
            }
            _ => unreachable!(),
        }
        let saved = store.snapshot_record("run-background").await.unwrap();
        let expected = if mode == "startup" || mode == "shutdown" {
            SubagentRunStateV2::Interrupted
        } else {
            SubagentRunStateV2::Stopped
        };
        assert_eq!(saved.snapshot.state, expected);
        assert_eq!(stopped.lock().unwrap().len(), 1);
    }
}

/// ts: CAS rejects stale concurrent management before hooks and hook failure becomes unknown
#[tokio::test]
async fn cas_rejects_stale_concurrent_management_before_hooks_and_hook_failure_becomes_unknown() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let steers = Arc::new(Mutex::new(0usize));
    let st = steers.clone();
    let lc = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks {
            stop: None,
            steer: Some(Arc::new(move |_, _| {
                *st.lock().unwrap() += 1;
                Err("hook failed".to_owned())
            })),
        },
        Some(Arc::new(FakeClock::new(20))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    lc.accept(AcceptBackgroundRunInput {
        authority: auth.clone(),
        snapshot: make_snap(&auth),
        task: "Inspect".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();
    let r = lc
        .transition(&req(BackgroundManagementAction::Status, 1), SubagentRunStateV2::Starting, "Starting")
        .await
        .unwrap();
    let r = lc
        .transition(
            &req(BackgroundManagementAction::Status, r.snapshot.revision),
            SubagentRunStateV2::Running,
            "Running",
        )
        .await
        .unwrap();
    store.set_reject_cas(true).await;
    assert!(lc.manage(&req(BackgroundManagementAction::Steer, r.snapshot.revision)).await.is_err());
    assert_eq!(*steers.lock().unwrap(), 0, "hook cannot run before durable CAS");
    store.set_reject_cas(false).await;
    let after = lc.manage(&req(BackgroundManagementAction::Steer, r.snapshot.revision)).await.unwrap();
    assert_eq!(*steers.lock().unwrap(), 1);
    assert_eq!(after.snapshot.state, SubagentRunStateV2::Unknown);
}

/// ts: required stop remains durable when the bounded event ledger is full
#[tokio::test]
async fn required_stop_remains_durable_when_bounded_event_ledger_is_full() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    let auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    lc.accept(AcceptBackgroundRunInput {
        authority: auth.clone(),
        snapshot: make_snap(&auth),
        task: "Inspect later".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();
    let mut stored = store.snapshot_record("run-background").await.unwrap();
    stored.events = (1..=128u32)
        .map(|i| BackgroundSubagentEventV2 {
            sequence: i,
            at: i64::from(i),
            kind: BackgroundSubagentEventKindV2::Wait,
            state: SubagentRunStateV2::Queued,
        })
        .collect();
    store.overwrite_raw(stored).await;
    let stopped = lc.manage(&req(BackgroundManagementAction::Stop, 1)).await.unwrap();
    assert_eq!(stopped.snapshot.state, SubagentRunStateV2::Stopped);
    assert_eq!(stopped.events.len(), 128);
    assert_eq!(stopped.events.last().map(|e| e.state), Some(SubagentRunStateV2::Stopped));
}

/// ts: acceptance rejects expiry and parent lineage while sanitizing durable visible text
#[tokio::test]
async fn acceptance_rejects_expiry_and_parent_lineage_while_sanitizing_durable_visible_text() {
    let expired = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 19);
    let lc_exp = BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    assert!(
        lc_exp
            .accept(AcceptBackgroundRunInput {
                authority: expired.clone(),
                snapshot: make_snap(&expired),
                task: "Expired".to_owned(),
                group_id: None,
                resumed_from_run_id: None,
            })
            .await
            .is_err()
    );

    let ok_auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 99_000_000_000_000);
    let mut bad_lineage = make_snap(&ok_auth);
    bad_lineage.depth = 2;
    bad_lineage.parent_run_id = Some("run-parent".to_owned());
    let lc_lin = BackgroundSubagentLifecycleV2::new(
        Arc::new(MemoryBackgroundSubagentStore::new()),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    assert!(
        lc_lin
            .accept(AcceptBackgroundRunInput {
                authority: ok_auth.clone(),
                snapshot: bad_lineage,
                task: "Wrong lineage".to_owned(),
                group_id: None,
                resumed_from_run_id: None,
            })
            .await
            .is_err()
    );

    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store.clone(),
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(20))),
    );
    let mut snap_bidi = make_snap(&ok_auth);
    snap_bidi.label = "Safe\u{202E}name".to_owned();
    snap_bidi.activity = Some("Queued\0control".to_owned());
    lc.accept(AcceptBackgroundRunInput {
        authority: ok_auth,
        snapshot: snap_bidi,
        task: "Task\u{202E}with bidi".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();
    let serialized = serde_json::to_string(&store.snapshot_record("run-background").await.unwrap()).unwrap();
    assert!(!serialized.contains('\u{202E}'));
    assert!(!serialized.contains('\0'));
}

/// ts: expiry blocks fresh execution transitions but never owner stop
#[tokio::test]
async fn expiry_blocks_fresh_execution_transitions_but_never_owner_stop() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let clock = Arc::new(FakeClock::new(20));
    let lc = BackgroundSubagentLifecycleV2::new(store, BackgroundLifecycleHooks::default(), Some(clock.clone()));
    let exp_auth = make_auth(SubagentContextModeV2::Fresh, 1, None, default_caps(), 21);
    lc.accept(AcceptBackgroundRunInput {
        authority: exp_auth.clone(),
        snapshot: make_snap(&exp_auth),
        task: "Expire safely".to_owned(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();
    clock.advance(5);
    assert!(
        lc.transition(&req(BackgroundManagementAction::Status, 1), SubagentRunStateV2::Starting, "Starting")
            .await
            .is_err()
    );
    let stopped = lc.manage(&req(BackgroundManagementAction::Stop, 1)).await.unwrap();
    assert_eq!(stopped.snapshot.state, SubagentRunStateV2::Stopped);
}
