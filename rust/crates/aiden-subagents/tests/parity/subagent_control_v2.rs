//! port-of: main/services/subagents/subagent-control-v2.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::FakeClock;
use aiden_subagents::control_v2::{
    MAX_SUBAGENT_CONTROL_STEERING_PER_RUN, MAX_SUBAGENT_CONTROL_WAITERS_PER_RUN, PreparedRetryRun,
    RetryPreparationHandler, SubagentControlDocumentScope, SubagentControlHooks, SubagentControlRegistration,
    SubagentControlRegistryV2, SubagentControlResultV2,
};
use aiden_subagents::management_v2::{SubagentManagementRequestV2, parse_subagent_management_request_v2};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentProjectionNoticeKind, SubagentRole, SubagentRunSnapshotV2,
    SubagentRunStateV2,
};
use serde_json::json;
use tokio::sync::oneshot;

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
        task_preview: "Review the cancellation path.".to_owned(),
        state,
        activity: (!state.is_terminal()).then(|| "Reviewing workspace context".to_owned()),
        started_at: 100,
        updated_at: if state.is_terminal() { 200 } else { 100 },
        finished_at: state.is_terminal().then_some(200),
        model_id: "model-one".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: Some(Vec::new()),
        projection_notices: None,
        latest_text: None,
        terminal_markdown: state
            .is_terminal()
            .then(|| if state == SubagentRunStateV2::Completed { "Done.".to_owned() } else { "No result.".to_owned() }),
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 7,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

fn reg_default(snap: SubagentRunSnapshotV2) -> SubagentControlRegistration {
    SubagentControlRegistration {
        snapshot: snap,
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks::default(),
    }
}

/// ts: every management action requires exact chat, workspace, document, and authority revision
#[tokio::test]
async fn every_management_action_requires_exact_chat_workspace_document_and_authority_revision() {
    let reg = SubagentControlRegistryV2::new(None);
    reg.register(reg_default(make_snapshot("run-one", SubagentRunStateV2::Running, 1))).await.unwrap();

    let status_req = SubagentManagementRequestV2::Status { version: 2, run_id: "run-one".to_owned() };
    let wait_req = SubagentManagementRequestV2::Wait { version: 2, run_id: "run-one".to_owned(), timeout_ms: 0 };

    let mismatches = [
        ("document-one", "chat-two", "workspace-one", 7),
        ("document-one", "chat-one", "workspace-two", 7),
        ("document-two", "chat-one", "workspace-one", 7),
        ("document-one", "chat-one", "workspace-one", 8),
    ];
    for (doc, chat, ws, rev) in mismatches {
        let e1 = reg.execute(&status_req, doc, chat, ws, rev).await.unwrap_err();
        assert!(e1.contains("authority does not match"), "got: {e1}");
        let e2 = reg.execute(&wait_req, doc, chat, ws, rev).await.unwrap_err();
        assert!(e2.contains("authority does not match"), "got: {e2}");
    }
    let ok = reg.execute(&status_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap();
    assert!(matches!(ok, SubagentControlResultV2::Status { ref snapshot } if snapshot.run_id == "run-one"));
}

/// ts: stop is exact, one-shot, approval-fencing, and immune to late terminal overwrite
#[tokio::test]
async fn stop_is_exact_one_shot_approval_fencing_and_immune_to_late_terminal_overwrite() {
    let stops = Arc::new(AtomicUsize::new(0));
    let revocations = Arc::new(AtomicUsize::new(0));
    let published = Arc::new(Mutex::new(Vec::<SubagentRunSnapshotV2>::new()));
    let s1 = Arc::clone(&stops);
    let r1 = Arc::clone(&revocations);
    let p1 = Arc::clone(&published);

    let reg = SubagentControlRegistryV2::new(Some(Arc::new(FakeClock::new(250))));
    reg.register(SubagentControlRegistration {
        snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            stop: Arc::new(move || {
                s1.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }),
            revoke_approvals: Arc::new(move || {
                r1.fetch_add(1, Ordering::AcqRel);
            }),
            on_snapshot: Some(Arc::new(move |snap| {
                p1.lock().unwrap().push(snap);
            })),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let stop_req = SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() };
    let first = reg.execute(&stop_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap();
    let SubagentControlResultV2::Stop { changed, snapshot } = first else { panic!("expected stop") };
    assert!(changed);
    assert_eq!(snapshot.state, SubagentRunStateV2::Stopped);
    assert_eq!(snapshot.revision, 2);
    assert_eq!(snapshot.finished_at, Some(250));
    assert_eq!(stops.load(Ordering::Acquire), 1);
    assert!(revocations.load(Ordering::Acquire) >= 1);
    assert_eq!(published.lock().unwrap().last().map(|s| s.state), Some(SubagentRunStateV2::Stopped));

    let repeated = reg.execute(&stop_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap();
    assert!(matches!(repeated, SubagentControlResultV2::Stop { changed: false, .. }));
    assert_eq!(stops.load(Ordering::Acquire), 1);

    let late_err = reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Completed, 2)).await.unwrap_err();
    assert!(late_err.contains("lifecycle cannot move backward"), "got: {late_err}");
    assert_eq!(reg.state_for_run("run-one", "document-one").await, Some(SubagentRunStateV2::Stopped));
}

/// ts: a natural terminal transition wins a later stop without being rewritten
#[tokio::test]
async fn natural_terminal_transition_wins_later_stop_without_being_rewritten() {
    let stops = Arc::new(AtomicUsize::new(0));
    let s1 = Arc::clone(&stops);
    let reg = SubagentControlRegistryV2::new(None);
    reg.register(SubagentControlRegistration {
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
    reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Completed, 2)).await.unwrap();

    let stop_req = SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() };
    let stopped = reg.execute(&stop_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap();
    let SubagentControlResultV2::Stop { changed, snapshot } = stopped else { panic!("expected stop") };
    assert!(!changed);
    assert_eq!(snapshot.state, SubagentRunStateV2::Completed);
    assert_eq!(stops.load(Ordering::Acquire), 0);

    let mut again = make_snapshot("run-one", SubagentRunStateV2::Completed, 3);
    again.updated_at = 300;
    again.finished_at = Some(300);
    let err = reg.update("run-one", again).await.unwrap_err();
    assert!(err.contains("lifecycle cannot move backward"));
}

/// ts: control updates preserve task provenance and only add report facts at terminal
#[tokio::test]
async fn control_updates_preserve_task_provenance_and_only_add_report_facts_at_terminal() {
    let reg = SubagentControlRegistryV2::new(None);
    let mut running = make_snapshot("run-one", SubagentRunStateV2::Running, 1);
    running.projection_notices = Some(vec![SubagentProjectionNoticeKind::TaskTruncated]);
    reg.register(reg_default(running)).await.unwrap();

    // Dropping task_truncated fails closed.
    let mut dropped = make_snapshot("run-one", SubagentRunStateV2::Running, 2);
    dropped.updated_at = 150;
    let err1 = reg.update("run-one", dropped).await.unwrap_err();
    assert!(err1.contains("lifecycle cannot move backward"));

    // Adding display_filtered while non-terminal fails closed.
    let mut early_report_fact = make_snapshot("run-one", SubagentRunStateV2::Running, 2);
    early_report_fact.updated_at = 150;
    early_report_fact.projection_notices =
        Some(vec![SubagentProjectionNoticeKind::TaskTruncated, SubagentProjectionNoticeKind::DisplayFiltered]);
    let err2 = reg.update("run-one", early_report_fact).await.unwrap_err();
    assert!(err2.contains("lifecycle cannot move backward"));

    // Terminal update may keep task_truncated and add report_truncated + display_filtered.
    let mut completed = make_snapshot("run-one", SubagentRunStateV2::Completed, 2);
    completed.projection_notices = Some(vec![
        SubagentProjectionNoticeKind::TaskTruncated,
        SubagentProjectionNoticeKind::ReportTruncated,
        SubagentProjectionNoticeKind::DisplayFiltered,
    ]);
    completed.terminal_markdown = Some("Done.\n\n... [report truncated]".to_owned());
    let expected_notices = completed.projection_notices.clone();
    reg.update("run-one", completed).await.unwrap();

    let status = reg
        .execute(
            &SubagentManagementRequestV2::Status { version: 2, run_id: "run-one".to_owned() },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap();
    let SubagentControlResultV2::Status { snapshot } = status else { panic!("expected status") };
    assert_eq!(snapshot.projection_notices, expected_notices);
}

/// ts: mandatory hook failures prevent false terminal acknowledgement
#[tokio::test]
async fn mandatory_hook_failures_prevent_false_terminal_acknowledgement() {
    let approval_failure = SubagentControlRegistryV2::new(Some(Arc::new(FakeClock::new(250))));
    approval_failure
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                revoke_approvals_fallible: Some(Arc::new(|| Err("approval ledger unavailable".to_owned()))),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let stop_req = SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() };
    let err1 = approval_failure.execute(&stop_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap_err();
    assert!(err1.contains("approval ledger"));
    assert_eq!(approval_failure.state_for_run("run-one", "document-one").await, Some(SubagentRunStateV2::Running));

    let revocations = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&revocations);
    let runtime_failure = SubagentControlRegistryV2::new(Some(Arc::new(FakeClock::new(250))));
    runtime_failure
        .register(SubagentControlRegistration {
            snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                revoke_approvals: Arc::new(move || {
                    r1.fetch_add(1, Ordering::AcqRel);
                }),
                stop: Arc::new(|| Err("runtime stop callback failed".to_owned())),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let err2 = runtime_failure.execute(&stop_req, "document-one", "chat-one", "workspace-one", 7).await.unwrap_err();
    assert!(err2.contains("runtime stop"));
    assert_eq!(runtime_failure.state_for_run("run-one", "document-one").await, Some(SubagentRunStateV2::Running));
    assert_eq!(revocations.load(Ordering::Acquire), 1);
}

/// ts: waits are bounded, return timeout snapshots, and all terminal waiters settle
#[tokio::test]
async fn waits_are_bounded_return_timeout_snapshots_and_all_terminal_waiters_settle() {
    let reg = Arc::new(SubagentControlRegistryV2::new(None));
    reg.register(reg_default(make_snapshot("run-one", SubagentRunStateV2::Running, 1))).await.unwrap();

    let immediate = reg
        .execute(
            &SubagentManagementRequestV2::Wait { version: 2, run_id: "run-one".to_owned(), timeout_ms: 0 },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap();
    assert!(matches!(
        immediate,
        SubagentControlResultV2::Wait { settled: false, ref snapshot } if snapshot.state == SubagentRunStateV2::Running
    ));

    let mut handles = Vec::new();
    for _ in 0..MAX_SUBAGENT_CONTROL_WAITERS_PER_RUN {
        let r = Arc::clone(&reg);
        handles.push(tokio::spawn(async move {
            r.execute(
                &SubagentManagementRequestV2::Wait { version: 2, run_id: "run-one".to_owned(), timeout_ms: 30_000 },
                "document-one",
                "chat-one",
                "workspace-one",
                7,
            )
            .await
        }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;

    let overflow_err = reg
        .execute(
            &SubagentManagementRequestV2::Wait { version: 2, run_id: "run-one".to_owned(), timeout_ms: 30_000 },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap_err();
    assert!(overflow_err.contains("Too many waits"), "got: {overflow_err}");

    reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Completed, 2)).await.unwrap();
    for h in handles {
        let res = h.await.unwrap().unwrap();
        assert!(matches!(
            res,
            SubagentControlResultV2::Wait { settled: true, ref snapshot } if snapshot.state == SubagentRunStateV2::Completed
        ));
    }

    let after = reg
        .execute(
            &SubagentManagementRequestV2::Wait { version: 2, run_id: "run-one".to_owned(), timeout_ms: 30_000 },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap();
    assert!(matches!(after, SubagentControlResultV2::Wait { settled: true, .. }));
}

/// ts: steering is serial, bounded, abort-aware, and closes at terminal state
#[tokio::test]
async fn steering_is_serial_bounded_abort_aware_and_closes_at_terminal_state() {
    let accepted = Arc::new(Mutex::new(Vec::<String>::new()));
    let releases = Arc::new(Mutex::new(Vec::<oneshot::Sender<()>>::new()));
    let acc_c = Arc::clone(&accepted);
    let rel_c = Arc::clone(&releases);

    let reg = Arc::new(SubagentControlRegistryV2::new(None));
    reg.register(SubagentControlRegistration {
        snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            steer: Some(Arc::new(move |instr| {
                let acc = Arc::clone(&acc_c);
                let rel = Arc::clone(&rel_c);
                Box::pin(async move {
                    let (tx, rx) = oneshot::channel();
                    acc.lock().unwrap().push(instr);
                    rel.lock().unwrap().push(tx);
                    let _ = rx.await;
                    Ok(())
                })
            })),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let mut pending = Vec::new();
    for i in 0..MAX_SUBAGENT_CONTROL_STEERING_PER_RUN {
        let r = Arc::clone(&reg);
        let h = tokio::spawn(async move {
            r.execute(
                &SubagentManagementRequestV2::Steer {
                    version: 2,
                    run_id: "run-one".to_owned(),
                    instruction: format!("instruction-{i}"),
                },
                "document-one",
                "chat-one",
                "workspace-one",
                7,
            )
            .await
        });
        pending.push(h);
        // Yield briefly so each task enqueues in order.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }

    let overflow_err = reg
        .execute(
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-one".to_owned(),
                instruction: "one-too-many".to_owned(),
            },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap_err();
    assert!(overflow_err.contains("steering queue is full"), "got: {overflow_err}");
    assert_eq!(*accepted.lock().unwrap(), vec!["instruction-0"]);

    let first_tx = releases.lock().unwrap().remove(0);
    let _ = first_tx.send(());
    pending.remove(0).await.unwrap().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(*accepted.lock().unwrap(), vec!["instruction-0", "instruction-1"]);

    reg.execute(
        &SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() },
        "document-one",
        "chat-one",
        "workspace-one",
        7,
    )
    .await
    .unwrap();
    for h in pending {
        assert!(h.await.unwrap().is_err());
    }
    let late_err = reg
        .execute(
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-one".to_owned(),
                instruction: "late".to_owned(),
            },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap_err();
    assert!(late_err.contains("terminal"), "got: {late_err}");
}

/// rust-only: what may wait for one helper is main's (main/services/subagents/subagent-control-v2.ts:17-19),
/// and the instruction being delivered still counts
#[tokio::test]
async fn the_text_waiting_to_steer_a_helper_has_main_s_limit() {
    assert_eq!((MAX_SUBAGENT_CONTROL_WAITERS_PER_RUN, MAX_SUBAGENT_CONTROL_STEERING_PER_RUN), (32, 8));
    let reg = Arc::new(SubagentControlRegistryV2::new(None));
    let steer =
        SubagentControlHooks { steer: Some(Arc::new(|_| Box::pin(std::future::pending()))), ..Default::default() };
    let snapshot = make_snapshot("run-one", SubagentRunStateV2::Running, 1);
    let registration =
        SubagentControlRegistration { snapshot, owner_document_id: "document-one".to_owned(), hooks: steer };
    reg.register(registration).await.unwrap();
    let send = |chars: usize| {
        let reg = Arc::clone(&reg);
        let request = SubagentManagementRequestV2::Steer {
            version: 2,
            run_id: "run-one".to_owned(),
            instruction: "\u{1F600}".repeat(chars / 2),
        };
        async move { reg.execute(&request, "document-one", "chat-one", "workspace-one", 7).await }
    };
    let waiting: Vec<_> = (0..4).map(|_| tokio::spawn(send(8_000))).collect();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(waiting.iter().all(|steer| !steer.is_finished()), "32,000 characters may wait");
    let full = send(2).await.unwrap_err();
    assert!(full.contains("steering queue is full"), "got: {full}");
}

/// ts: stop settles an active steering request even when an integration ignores abort
#[tokio::test]
async fn stop_settles_active_steering_request_even_when_integration_ignores_abort() {
    let reg = Arc::new(SubagentControlRegistryV2::new(None));
    reg.register(SubagentControlRegistration {
        snapshot: make_snapshot("run-one", SubagentRunStateV2::Running, 1),
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            steer: Some(Arc::new(|_| Box::pin(std::future::pending()))),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let r = Arc::clone(&reg);
    let steering = tokio::spawn(async move {
        r.execute(
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-one".to_owned(),
                instruction: "Check one more thing.".to_owned(),
            },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    reg.execute(
        &SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() },
        "document-one",
        "chat-one",
        "workspace-one",
        7,
    )
    .await
    .unwrap();
    let err = steering.await.unwrap().unwrap_err();
    assert!(err.contains("stopped by its owner") || err.contains("ended before steering"), "got: {err}");
}

/// ts: retry mints fresh identities, links the source, clears runtime state, and starts only after registration
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_mints_fresh_identities_links_source_clears_runtime_state_and_starts_after_registration() {
    let uuid_calls = Arc::new(AtomicUsize::new(0));
    let source_revocations = Arc::new(AtomicUsize::new(0));
    let started_registered = Arc::new(AtomicBool::new(false));
    let requested_run_id = Arc::new(Mutex::new(String::new()));

    let reg = Arc::new(SubagentControlRegistryV2::new(None));
    let sr = Arc::clone(&source_revocations);
    reg.register(SubagentControlRegistration {
        snapshot: make_snapshot("run-one", SubagentRunStateV2::Completed, 2),
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            revoke_approvals: Arc::new(move || {
                sr.fetch_add(1, Ordering::AcqRel);
            }),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let req_rid_c = Arc::clone(&requested_run_id);
    let st_reg_c = Arc::clone(&started_registered);
    let reg_c = Arc::clone(&reg);
    let handler: RetryPreparationHandler = Arc::new(move |req| {
        let req_rid = Arc::clone(&req_rid_c);
        let st_reg = Arc::clone(&st_reg_c);
        let reg_inner = Arc::clone(&reg_c);
        Box::pin(async move {
            *req_rid.lock().unwrap() = req.run_id.clone();
            let mut retry = make_snapshot(&req.run_id, SubagentRunStateV2::Queued, 1);
            retry.child_id = req.child_id;
            retry.group_id = req.group_id;
            retry.retry_of_run_id = Some(req.retry_of_run_id);
            retry.activity = Some("Waiting for an execution slot".to_owned());
            retry.started_at = 300;
            retry.updated_at = 300;
            retry.finished_at = None;
            retry.terminal_markdown = None;
            let new_rid = retry.run_id.clone();
            Ok(PreparedRetryRun {
                registration: reg_default(retry),
                start: Box::new(move || {
                    // Registration already inserted before start() runs.
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let registered = tokio::task::block_in_place(|| {
                            handle.block_on(reg_inner.state_for_run(&new_rid, "document-one"))
                        });
                        st_reg.store(registered == Some(SubagentRunStateV2::Queued), Ordering::Release);
                    }
                }),
            })
        })
    });

    let scope = SubagentControlDocumentScope {
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        owner_document_id: "document-one".to_owned(),
    };
    let uc = Arc::clone(&uuid_calls);
    let (source_snap, retry_snap) = reg
        .retry_with_handler(
            &scope,
            7,
            "run-one",
            // The first id reads as hidden text, so no record may have it.
            &move || match uc.fetch_add(1, Ordering::AcqRel) {
                0 => "c5d02fbc-9895-4b00-8411-000000000000".to_owned(),
                n => format!("00000000-0000-4000-8000-{n:012}"),
            },
            &handler,
        )
        .await
        .unwrap();
    assert_eq!(retry_snap.run_id, *requested_run_id.lock().unwrap());
    assert_eq!(retry_snap.run_id, "run-00000000-0000-4000-8000-000000000001");
    assert_ne!(retry_snap.run_id, source_snap.run_id);
    assert_ne!(retry_snap.child_id, source_snap.child_id);
    assert_eq!(retry_snap.retry_of_run_id.as_deref(), Some("run-one"));
    assert_eq!(retry_snap.state, SubagentRunStateV2::Queued);
    assert_eq!(retry_snap.revision, 1);
    assert!(source_revocations.load(Ordering::Acquire) >= 1);
    assert!(started_registered.load(Ordering::Acquire));
}

/// ts: retry rejects active sources and invalid preparations before launch
#[tokio::test]
async fn retry_rejects_active_sources_and_invalid_preparations_before_launch() {
    let starts = Arc::new(AtomicUsize::new(0));
    let reg = SubagentControlRegistryV2::new(None);
    reg.register(reg_default(make_snapshot("run-one", SubagentRunStateV2::Running, 1))).await.unwrap();

    let st_c = Arc::clone(&starts);
    let bad_handler: RetryPreparationHandler = Arc::new(move |req| {
        let st = Arc::clone(&st_c);
        Box::pin(async move {
            let mut bad = make_snapshot(&req.run_id, SubagentRunStateV2::Queued, 1);
            bad.child_id = req.child_id;
            bad.group_id = req.group_id;
            bad.retry_of_run_id = Some("wrong-source".to_owned());
            Ok(PreparedRetryRun {
                registration: reg_default(bad),
                start: Box::new(move || {
                    st.fetch_add(1, Ordering::AcqRel);
                }),
            })
        })
    });
    let scope = SubagentControlDocumentScope {
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        owner_document_id: "document-one".to_owned(),
    };

    let err_active =
        reg.retry_with_handler(&scope, 7, "run-one", &|| "0001".to_owned(), &bad_handler).await.unwrap_err();
    assert!(err_active.contains("Only a terminal"), "got: {err_active}");

    reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Completed, 2)).await.unwrap();
    let err_lineage =
        reg.retry_with_handler(&scope, 7, "run-one", &|| "0001".to_owned(), &bad_handler).await.unwrap_err();
    assert!(err_lineage.contains("bound lineage") || err_lineage.contains("runtime state"), "got: {err_lineage}");
    assert_eq!(starts.load(Ordering::Acquire), 0);
    assert_eq!(reg.len().await, 1);
}

/// ts: execute uses the strict management parser and returns action-tagged results
#[tokio::test]
async fn execute_uses_strict_management_parser_and_returns_action_tagged_results() {
    let reg = SubagentControlRegistryV2::new(None);
    reg.register(reg_default(make_snapshot("run-one", SubagentRunStateV2::Running, 1))).await.unwrap();

    let parsed = parse_subagent_management_request_v2(&json!({
        "version": 2,
        "action": "status",
        "runId": "run-one"
    }))
    .unwrap();
    let status = reg.execute(&parsed, "document-one", "chat-one", "workspace-one", 7).await.unwrap();
    assert!(matches!(status, SubagentControlResultV2::Status { .. }));

    let bad_err = parse_subagent_management_request_v2(&json!({
        "version": 2,
        "action": "status",
        "runId": "run-one",
        "extra": true
    }))
    .unwrap_err();
    assert!(
        bad_err.contains("field") || bad_err.contains("unknown") || bad_err.contains("Unexpected"),
        "got: {bad_err}"
    );
}

/// ts: terminal records are evicted oldest-first before they can exhaust capacity
#[tokio::test]
async fn terminal_records_are_evicted_oldest_first_before_exhausting_capacity() {
    let reg = SubagentControlRegistryV2::with_max_records(None, Some(2));
    let mut old = make_snapshot("run-old", SubagentRunStateV2::Completed, 2);
    old.updated_at = 100;
    old.finished_at = Some(100);
    let mut newer = make_snapshot("run-new", SubagentRunStateV2::Completed, 2);
    newer.updated_at = 200;
    newer.finished_at = Some(200);
    let live = make_snapshot("run-live", SubagentRunStateV2::Running, 1);

    reg.register(reg_default(old)).await.unwrap();
    reg.register(reg_default(newer)).await.unwrap();
    reg.register(reg_default(live)).await.unwrap();

    assert_eq!(reg.len().await, 2);
    let evicted_err = reg
        .execute(
            &SubagentManagementRequestV2::Status { version: 2, run_id: "run-old".to_owned() },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap_err();
    assert!(evicted_err.contains("authority does not match"));
    let live_res = reg
        .execute(
            &SubagentManagementRequestV2::Status { version: 2, run_id: "run-live".to_owned() },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap();
    assert!(matches!(
        live_res,
        SubagentControlResultV2::Status { ref snapshot } if snapshot.state == SubagentRunStateV2::Running
    ));
}

/// ts: failed terminal admission preserves every accepted record at capacity
#[tokio::test]
async fn failed_terminal_admission_preserves_every_accepted_record_at_capacity() {
    let reg = SubagentControlRegistryV2::with_max_records(None, Some(2));
    let mut old = make_snapshot("run-old", SubagentRunStateV2::Completed, 2);
    old.updated_at = 100;
    let mut newer = make_snapshot("run-new", SubagentRunStateV2::Completed, 2);
    newer.updated_at = 200;
    reg.register(reg_default(old)).await.unwrap();
    reg.register(reg_default(newer)).await.unwrap();

    let mut rejected = make_snapshot("run-rejected", SubagentRunStateV2::Completed, 2);
    rejected.updated_at = 300;
    rejected.finished_at = Some(300);
    let err = reg
        .register(SubagentControlRegistration {
            snapshot: rejected,
            owner_document_id: "document-one".to_owned(),
            hooks: SubagentControlHooks {
                revoke_approvals_fallible: Some(Arc::new(|| Err("Approval ledger unavailable.".to_owned()))),
                ..Default::default()
            },
        })
        .await
        .unwrap_err();
    assert!(err.contains("ledger unavailable"));
    assert_eq!(reg.len().await, 2);
    assert_eq!(reg.state_for_run("run-old", "document-one").await, Some(SubagentRunStateV2::Completed));
    assert_eq!(reg.state_for_run("run-new", "document-one").await, Some(SubagentRunStateV2::Completed));
    assert_eq!(reg.state_for_run("run-rejected", "document-one").await, None);
}

/// ts: only a pristine queued preparation can be unregistered before launch
#[tokio::test]
async fn only_pristine_queued_preparation_can_be_unregistered_before_launch() {
    let reg = SubagentControlRegistryV2::new(None);
    let revoked = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&revoked);
    let mut queued = make_snapshot("run-one", SubagentRunStateV2::Queued, 1);
    queued.activity = Some("Waiting for an execution slot".to_owned());
    reg.register(SubagentControlRegistration {
        snapshot: queued,
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            revoke_approvals: Arc::new(move || {
                r1.fetch_add(1, Ordering::AcqRel);
            }),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    assert!(reg.try_unregister_prepared("run-one", "document-one").await.unwrap());
    assert_eq!(revoked.load(Ordering::Acquire), 1);
    assert!(
        reg.execute(
            &SubagentManagementRequestV2::Status { version: 2, run_id: "run-one".to_owned() },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .is_err()
    );

    let mut started_q = make_snapshot("run-started", SubagentRunStateV2::Queued, 1);
    started_q.activity = Some("Waiting for an execution slot".to_owned());
    reg.register(reg_default(started_q)).await.unwrap();
    let mut starting = make_snapshot("run-started", SubagentRunStateV2::Starting, 2);
    starting.activity = Some("Starting a fresh child agent".to_owned());
    starting.updated_at = 200;
    reg.update("run-started", starting).await.unwrap();

    let err = reg.try_unregister_prepared("run-started", "document-one").await.unwrap_err();
    assert!(err.contains("unlaunched queued"), "got: {err}");
}

/// ts: update rejects direct stopped transitions and treats unknown as terminal
#[tokio::test]
async fn update_rejects_direct_stopped_transitions_and_treats_unknown_as_terminal() {
    let revocations = Arc::new(AtomicUsize::new(0));
    let stops = Arc::new(AtomicUsize::new(0));
    let r1 = Arc::clone(&revocations);
    let s1 = Arc::clone(&stops);
    let reg = SubagentControlRegistryV2::new(None);
    let mut queued = make_snapshot("run-one", SubagentRunStateV2::Queued, 1);
    queued.activity = Some("Waiting for an execution slot".to_owned());
    reg.register(SubagentControlRegistration {
        snapshot: queued,
        owner_document_id: "document-one".to_owned(),
        hooks: SubagentControlHooks {
            revoke_approvals: Arc::new(move || {
                r1.fetch_add(1, Ordering::AcqRel);
            }),
            stop: Arc::new(move || {
                s1.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    // Direct stopped transition rejected.
    let err_stop = reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Stopped, 2)).await.unwrap_err();
    assert!(err_stop.contains("lifecycle cannot move backward"));
    assert_eq!(reg.state_for_run("run-one", "document-one").await, Some(SubagentRunStateV2::Queued));
    assert_eq!(revocations.load(Ordering::Acquire), 0);

    // Transitioning to unknown closes the control record as terminal.
    let mut unk = make_snapshot("run-one", SubagentRunStateV2::Unknown, 2);
    unk.terminal_markdown = Some("Outcome unknown.".to_owned());
    reg.update("run-one", unk).await.unwrap();
    assert_eq!(revocations.load(Ordering::Acquire), 1);

    let stop_res = reg
        .execute(
            &SubagentManagementRequestV2::Stop { version: 2, run_id: "run-one".to_owned() },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap();
    assert!(matches!(stop_res, SubagentControlResultV2::Stop { changed: false, .. }));
    assert_eq!(stops.load(Ordering::Acquire), 0);

    let steer_err = reg
        .execute(
            &SubagentManagementRequestV2::Steer {
                version: 2,
                run_id: "run-one".to_owned(),
                instruction: "late".to_owned(),
            },
            "document-one",
            "chat-one",
            "workspace-one",
            7,
        )
        .await
        .unwrap_err();
    assert!(steer_err.contains("terminal"));

    let late_completed =
        reg.update("run-one", make_snapshot("run-one", SubagentRunStateV2::Completed, 3)).await.unwrap_err();
    assert!(late_completed.contains("lifecycle cannot move backward"));
}
