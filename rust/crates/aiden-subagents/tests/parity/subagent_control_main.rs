//! port-of: main/services/subagents/subagent-control-main.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_subagents::control_v2::{
    PreparedRetryRun, SubagentControlChatScope, SubagentControlDocumentScope, SubagentControlHooks,
    SubagentControlMainV2, SubagentControlRegistration, SubagentControlResultV2, TrackedSubagentRunInfo,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};
use serde_json::json;

fn make_snapshot(run_id: &str, state: SubagentRunStateV2, revision: u64) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: "group-one".to_owned(),
        generation_id: "generation-one".to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        revision,
        role: SubagentRole::Reviewer,
        label: "Review".to_owned(),
        task_preview: "Review the owner boundary.".to_owned(),
        state,
        activity: Some("Running".to_owned()),
        started_at: 100,
        updated_at: 100,
        finished_at: state.is_terminal().then_some(200),
        model_id: "model-one".to_owned(),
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
        depth: 1,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 3,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

fn scope() -> SubagentControlDocumentScope {
    SubagentControlDocumentScope {
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        owner_document_id: "document-one".to_owned(),
    }
}

/// ts: main resolves the registered authority revision behind an exact document scope
#[tokio::test]
async fn main_resolves_registered_authority_revision_behind_exact_document_scope() {
    let controls = SubagentControlMainV2::new(None, None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();

    let status = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "status", "runId": "run-one" }))
        .await
        .unwrap();
    assert!(matches!(status, SubagentControlResultV2::Status { ref snapshot } if snapshot.authority_revision == 3));

    for bad in [
        SubagentControlDocumentScope { chat_id: "chat-two".to_owned(), ..scope() },
        SubagentControlDocumentScope { workspace_id: "workspace-two".to_owned(), ..scope() },
        SubagentControlDocumentScope { owner_document_id: "document-two".to_owned(), ..scope() },
    ] {
        let err = controls
            .execute_for_document(&bad, &json!({ "version": 2, "action": "status", "runId": "run-one" }))
            .await
            .unwrap_err();
        assert!(err.contains("authority does not match"), "unexpected err: {err}");
    }
}

/// ts: preflight registration makes stop reach the exact runtime hook
#[tokio::test]
async fn preflight_registration_makes_stop_reach_exact_runtime_hook() {
    let stopped = Arc::new(AtomicUsize::new(0));
    let s1 = stopped.clone();
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                stop: Arc::new(move || {
                    s1.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                }),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    let res = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "stop", "runId": "run-one" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Stop { changed, snapshot } = res else {
        panic!("expected stop");
    };
    assert!(changed);
    assert_eq!(snapshot.state, SubagentRunStateV2::Stopped);
    assert_eq!(stopped.load(Ordering::Acquire), 1);

    let after_stop = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "status", "runId": "run-one" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Status { snapshot } = after_stop else {
        panic!("expected status");
    };
    assert_eq!(snapshot.state, SubagentRunStateV2::Stopped);
}

/// ts: control drains queued projector persistence before deriving a stop revision
#[tokio::test]
async fn control_drains_queued_projector_persistence_before_deriving_stop_revision() {
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let o1 = order.clone();
    let o2 = order.clone();
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                settle: Some(Arc::new(move || {
                    let o = o1.clone();
                    Box::pin(async move {
                        o.lock().unwrap().push("settle");
                        Ok(())
                    })
                })),
                stop: Arc::new(move || {
                    o2.lock().unwrap().push("stop");
                    Ok(())
                }),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "stop", "runId": "run-one" }))
        .await
        .unwrap();
    assert_eq!(&order.lock().unwrap()[..2], &["settle", "stop"]);
}

/// ts: stop rebases over non-durable live telemetry before acknowledgement
#[tokio::test]
async fn stop_rebases_over_non_durable_live_telemetry_before_acknowledgement() {
    let published = Arc::new(Mutex::new(Vec::<SubagentRunSnapshotV2>::new()));
    let mut live = make_snapshot("run-one", SubagentRunStateV2::Running, 3);
    live.activity = Some("Reviewing workspace context".to_owned());
    live.updated_at = 175;
    live.turns = 2;
    live.tools = 1;
    live.tokens = 40;

    let p1 = published.clone();
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                current_snapshot: Some(Arc::new(move || Some(live.clone()))),
                on_snapshot: Some(Arc::new(move |snap| {
                    p1.lock().unwrap().push(snap);
                })),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    let res = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "stop", "runId": "run-one" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Stop { snapshot, .. } = res else {
        panic!("expected stop");
    };
    assert_eq!(snapshot.revision, 4);
    assert_eq!(snapshot.turns, 2);
    assert_eq!(snapshot.tools, 1);
    assert_eq!(snapshot.tokens, 40);
    assert_eq!(published.lock().unwrap().last().map(|s| s.state), Some(SubagentRunStateV2::Stopped));
}

/// ts: stop is not acknowledged before canonical publication settles
#[tokio::test]
async fn stop_is_not_acknowledged_before_canonical_publication_settles() {
    let settle_ok = Arc::new(AtomicBool::new(true));
    let s_flag = settle_ok.clone();
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                settle: Some(Arc::new(move || {
                    let ok = s_flag.load(Ordering::Acquire);
                    Box::pin(async move {
                        if !ok {
                            return Err("canonical publication failed".to_owned());
                        }
                        Ok(())
                    })
                })),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    settle_ok.store(false, Ordering::Release);
    let err1 = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "stop", "runId": "run-one" }))
        .await
        .unwrap_err();
    assert!(err1.contains("canonical publication failed"));
    let err2 = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "status", "runId": "run-one" }))
        .await
        .unwrap_err();
    assert!(err2.contains("canonical publication failed"));
}

/// ts: projector updates reuse private registration authority
#[tokio::test]
async fn projector_updates_reuse_private_registration_authority() {
    let controls = SubagentControlMainV2::new(None, None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();

    let mut next = make_snapshot("run-one", SubagentRunStateV2::Running, 2);
    next.activity = Some("Reviewing workspace context".to_owned());
    next.updated_at = 150;
    let updated = controls.update("run-one", next).await.unwrap();
    assert_eq!(updated.state, SubagentRunStateV2::Running);

    let err =
        controls.update("run-unknown", make_snapshot("run-unknown", SubagentRunStateV2::Running, 1)).await.unwrap_err();
    assert!(err.contains("registration is unavailable"), "unexpected err: {err}");
}

/// ts: trusted chat-scoped stop reaches the owning run without exposing its document
#[tokio::test]
async fn trusted_chat_scoped_stop_reaches_owning_run_without_exposing_document() {
    let stopped = Arc::new(AtomicUsize::new(0));
    let s1 = stopped.clone();
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                stop: Arc::new(move || {
                    s1.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                }),
                ..Default::default()
            },
        })
        .await
        .unwrap();

    let chat_scope =
        SubagentControlChatScope { chat_id: "chat-one".to_owned(), workspace_id: "workspace-one".to_owned() };
    assert!(
        controls
            .stop_for_chat(
                &SubagentControlChatScope { chat_id: "chat-two".to_owned(), ..chat_scope.clone() },
                "run-one",
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        controls
            .stop_for_chat(
                &SubagentControlChatScope { workspace_id: "workspace-two".to_owned(), ..chat_scope.clone() },
                "run-one",
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(controls.stop_for_chat(&chat_scope, "run-unknown").await.unwrap().is_none());
    assert_eq!(stopped.load(Ordering::Acquire), 0);

    let (changed, snap) = controls.stop_for_chat(&chat_scope, "run-one").await.unwrap().unwrap();
    assert!(changed);
    assert_eq!(snap.state, SubagentRunStateV2::Stopped);
    assert_eq!(stopped.load(Ordering::Acquire), 1);

    // Repeating the stop is idempotent: the terminal run is reported unchanged.
    let (changed2, snap2) = controls.stop_for_chat(&chat_scope, "run-one").await.unwrap().unwrap();
    assert!(!changed2);
    assert_eq!(snap2.state, SubagentRunStateV2::Stopped);
    assert_eq!(stopped.load(Ordering::Acquire), 1);
}

/// ts: a tracked run reports where it belongs, and that it finished, without its document
#[tokio::test]
async fn tracked_run_reports_where_it_belongs_and_that_it_finished_without_document() {
    let controls = SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), None);
    assert_eq!(controls.tracked_run("run-one").await, None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();
    assert_eq!(
        controls.tracked_run("run-one").await,
        Some(TrackedSubagentRunInfo {
            chat_id: "chat-one".to_owned(),
            workspace_id: "workspace-one".to_owned(),
            generation_id: "generation-one".to_owned(),
            terminal: false,
            execution: SubagentExecutionModeV2::Foreground,
        })
    );

    controls
        .stop_for_chat(
            &SubagentControlChatScope { chat_id: "chat-one".to_owned(), workspace_id: "workspace-one".to_owned() },
            "run-one",
        )
        .await
        .unwrap();
    assert_eq!(controls.tracked_run("run-one").await.map(|t| t.terminal), Some(true));
    assert_eq!(controls.tracked_run("run-unknown").await, None);
}

/// ts: main unregisters an exact unlaunched preparation and hides its state
#[tokio::test]
async fn main_unregisters_exact_unlaunched_preparation_and_hides_state() {
    let controls = SubagentControlMainV2::new(None, None);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Queued, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();
    assert_eq!(controls.state_for_run("run-one", "document-one").await, Some(SubagentRunStateV2::Queued));
    assert!(!controls.unregister_prepared("run-one", "document-two").await);
    assert!(controls.unregister_prepared("run-one", "document-one").await);
    assert_eq!(controls.state_for_run("run-one", "document-one").await, None);
    assert_eq!(controls.len().await, 0);
}

/// ts: retry preparation is installed once and fresh registration precedes start
#[tokio::test]
async fn retry_preparation_installed_once_and_fresh_registration_precedes_start() {
    let mut terminal = make_snapshot("run-one", SubagentRunStateV2::Completed, 2);
    terminal.updated_at = 200;
    terminal.finished_at = Some(200);
    terminal.terminal_markdown = Some("Done.".to_owned());

    let started = Arc::new(AtomicUsize::new(0));
    let st = started.clone();
    let controls =
        SubagentControlMainV2::new(Some(Arc::new(FakeClock::new(200))), Some(Arc::new(|| "retry-id".to_owned())));
    controls
        .register(SubagentControlRegistration {
            snapshot: terminal,
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks::default(),
        })
        .await
        .unwrap();

    controls
        .install_retry_preparation(Arc::new(move |req| {
            let st = st.clone();
            Box::pin(async move {
                let mut next = make_snapshot(&req.run_id, SubagentRunStateV2::Queued, 1);
                next.child_id = req.child_id;
                next.group_id = req.group_id;
                next.retry_of_run_id = Some(req.retry_of_run_id);
                next.started_at = 300;
                next.updated_at = 300;
                next.finished_at = None;
                next.terminal_markdown = None;
                Ok(PreparedRetryRun {
                    registration: SubagentControlRegistration {
                        snapshot: next,
                        owner_document_id: req.scope.owner_document_id,
                        hooks: SubagentControlHooks::default(),
                    },
                    start: Box::new(move || {
                        st.fetch_add(1, Ordering::AcqRel);
                    }),
                })
            })
        }))
        .await
        .unwrap();

    let dup_err =
        controls.install_retry_preparation(Arc::new(|_| Box::pin(async { Err("dup".to_owned()) }))).await.unwrap_err();
    assert!(dup_err.contains("already installed"), "unexpected err: {dup_err}");

    let retry = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "retry", "runId": "run-one" }))
        .await
        .unwrap();
    let SubagentControlResultV2::Retry { snapshot } = retry else {
        panic!("expected retry");
    };
    assert_eq!(started.load(Ordering::Acquire), 1);
    assert_eq!(snapshot.retry_of_run_id.as_deref(), Some("run-one"));

    let retried_status = controls
        .execute_for_document(&scope(), &json!({ "version": 2, "action": "status", "runId": snapshot.run_id }))
        .await
        .unwrap();
    let SubagentControlResultV2::Status { snapshot: st_snap } = retried_status else {
        panic!("expected status");
    };
    assert_eq!(st_snap.run_id, snapshot.run_id);
    controls.remove_retry_preparation().await;
}

/// Quitting: the plane's handlers hold the host that holds the plane, so it lets go of them.
#[tokio::test]
async fn detaching_the_host_frees_every_installed_handler() {
    let controls = SubagentControlMainV2::new(None, None);
    let host = Arc::new(());
    let held = Arc::clone(&host);
    controls
        .install_retry_preparation(Arc::new(move |_request| {
            let _held = &held;
            Box::pin(async { Err("not used".to_owned()) })
        }))
        .await
        .unwrap();
    let held = Arc::clone(&host);
    controls
        .install_foreground_worktree_discard(Arc::new(move |_run_id, _force| {
            let _held = &held;
            Box::pin(async { Err("not used".to_owned()) })
        }))
        .await;
    let held = Arc::clone(&host);
    controls.register_detach_handler(
        "chat-one",
        "workspace-one",
        Arc::new(move |_run_id| {
            let _held = &held;
            Box::pin(async { Err("not used".to_owned()) })
        }),
    );
    let held = Arc::clone(&host);
    controls
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                revoke_approvals: Arc::new(move || {
                    let _held = &held;
                }),
                ..SubagentControlHooks::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(Arc::strong_count(&host), 5);

    controls.detach_host();
    assert_eq!(Arc::strong_count(&host), 1, "nothing the plane installed still holds the host");
}
