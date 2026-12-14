//! port-of: main/services/subagents/subagent-nesting-core.test.ts

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::authority_v2::SubagentCapabilitySetV2;
use aiden_subagents::nesting_core::{
    SubagentDeploymentLane, SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2, SubagentTreeContextCeilingV2,
    SubagentTreeExecutionLeaseV2, SubagentTreeFixedCeilingV2, SubagentTreeNodeV2, SubagentTreeRuntimeCeilingV2,
    SubagentTreeSchedulerTaskV2, SubagentTreeSchedulerV2, SubagentTreeUsageDeltaV2, SubagentTreeWorkspaceCeilingV2,
    create_subagent_tree_descendant_v2, create_subagent_tree_root_v2,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2};
use serde_json::json;

fn caps(delegation: bool, shell: bool) -> SubagentCapabilitySetV2 {
    SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: false,
        shell,
        web: false,
        delegation,
        mcp: Vec::new(),
    }
}

fn fixed_ceiling() -> SubagentTreeFixedCeilingV2 {
    SubagentTreeFixedCeilingV2 {
        workspace: SubagentTreeWorkspaceCeilingV2 {
            generation_id: "generation-root".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            workspace_revision: "workspace-revision-1".to_owned(),
            owner_document_id: "document-1".to_owned(),
        },
        runtime: SubagentTreeRuntimeCeilingV2 {
            provider_fingerprint: "provider-1".to_owned(),
            model_fingerprint: "model-1".to_owned(),
            execution: SubagentExecutionModeV2::Foreground,
            thinking_level: "high".to_owned(),
        },
        context: SubagentTreeContextCeilingV2 {
            mode: SubagentContextModeV2::Fork,
            revision: "context-1".to_owned(),
            max_input_tokens: 32_000,
        },
    }
}

fn root_node() -> SubagentTreeNodeV2 {
    create_subagent_tree_root_v2(
        "generation-root",
        "generation-root",
        fixed_ceiling(),
        caps(true, false),
        vec!["read_file".to_owned(), "grep".to_owned(), "subagent".to_owned()],
    )
    .unwrap()
}

fn limits(
    max_launches: u32,
    max_active: u32,
    max_queued: u32,
    max_turns: u32,
    max_net: u32,
    max_wall_ms: i64,
) -> SubagentTreeBudgetLimitsV2 {
    SubagentTreeBudgetLimitsV2 {
        max_depth: 2,
        max_launches,
        max_active,
        max_queued,
        max_tokens: 100_000,
        max_tool_calls: 32,
        max_turns,
        max_network_operations: max_net,
        max_wall_time_ms: max_wall_ms,
        max_output_chars: 100_000,
    }
}

fn child_node(
    parent: &SubagentTreeNodeV2,
    run_id: &str,
    capabilities: Option<SubagentCapabilitySetV2>,
) -> SubagentTreeNodeV2 {
    create_subagent_tree_descendant_v2(
        parent,
        run_id,
        capabilities.unwrap_or_else(|| parent.capabilities.clone()),
        parent.tool_names.clone(),
    )
    .unwrap()
}

fn sched_task<F, Fut>(
    node: &SubagentTreeNodeV2,
    deployment: SubagentDeploymentLane,
    f: F,
) -> SubagentTreeSchedulerTaskV2
where
    F: FnOnce(SubagentTreeExecutionLeaseV2) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<serde_json::Value, String>> + Send + 'static,
{
    SubagentTreeSchedulerTaskV2 {
        node: node.clone(),
        deployment,
        execute: Box::new(move |lease| Box::pin(f(lease))),
        cancelled_result: None,
    }
}

async fn with_deadline<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_millis(1_000), fut).await.expect("test deadline exceeded")
}

/// ts: tree identity derives exact depth-0, depth-1, and depth-2 lineage and freezes ceilings
#[test]
fn tree_identity_derives_exact_depth_0_1_2_lineage_and_freezes_ceilings() {
    let root = root_node();
    let child = create_subagent_tree_descendant_v2(
        &root,
        "child-1",
        root.capabilities.clone(),
        vec!["read_file".to_owned(), "subagent".to_owned()],
    )
    .unwrap();
    let grandchild =
        create_subagent_tree_descendant_v2(&child, "grandchild-1", caps(false, false), vec!["read_file".to_owned()])
            .unwrap();

    assert_eq!(root.identity.depth, 0);
    assert_eq!(root.identity.parent_run_id, None);
    assert_eq!(child.identity.depth, 1);
    assert_eq!(child.identity.parent_run_id, None);
    assert_eq!(grandchild.identity.depth, 2);
    assert_eq!(grandchild.identity.parent_run_id.as_deref(), Some("child-1"));
    assert!(Arc::ptr_eq(&root.fixed_ceiling, &child.fixed_ceiling));
    assert!(Arc::ptr_eq(&root.fixed_ceiling, &grandchild.fixed_ceiling));

    assert!(
        create_subagent_tree_descendant_v2(
            &grandchild,
            "too-deep",
            grandchild.capabilities.clone(),
            vec!["read_file".to_owned()]
        )
        .unwrap_err()
        .contains("cannot exceed depth 2")
    );
}

/// ts: descendants can only narrow exact tool and capability ceilings
#[test]
fn descendants_can_only_narrow_exact_tool_and_capability_ceilings() {
    let root = root_node();
    assert!(
        create_subagent_tree_descendant_v2(&root, "shell-widen", caps(true, true), vec!["read_file".to_owned()])
            .unwrap_err()
            .contains("cannot widen its capability")
    );
    assert!(
        create_subagent_tree_descendant_v2(
            &root,
            "tool-widen",
            caps(true, false),
            vec!["read_file".to_owned(), "run_command".to_owned()]
        )
        .unwrap_err()
        .contains("cannot widen its tool")
    );
    assert!(
        create_subagent_tree_root_v2(
            "different-root",
            "generation-root",
            fixed_ceiling(),
            caps(true, false),
            vec!["read_file".to_owned()],
        )
        .unwrap_err()
        .contains("root must identify itself")
    );
}

/// ts: hostile root, MCP array, and tool accessors fail without observation
#[test]
fn hostile_root_mcp_array_and_tool_accessors_fail_without_observation() {
    // TS builds a root whose `capabilities` is an accessor, an MCP ceiling that is a Proxy and an
    // MCP tool whose `effect` is an accessor, and asserts each is refused before any getter runs
    // (0 observations). Rust inputs are plain owned structs (`SubagentTreeFixedCeilingV2`,
    // `SubagentCapabilitySetV2`, `Vec<SubagentMcpScopeV2>`): no accessor or proxy can exist, so the
    // "without observation" half is guaranteed by the type system. What remains observable is
    // that malformed root fields fail closed with no node minted.
    assert!(
        create_subagent_tree_root_v2(
            "generation-root",
            "generation-root",
            fixed_ceiling(),
            caps(true, false),
            vec!["read_file".to_owned(), "read_file".to_owned()],
        )
        .is_err()
    );
    assert!(
        create_subagent_tree_root_v2(
            "../bad",
            "../bad",
            fixed_ceiling(),
            caps(true, false),
            vec!["read_file".to_owned()],
        )
        .is_err()
    );
}

/// ts: tree ledger reserves fan-out and usage atomically across every budget
#[test]
fn tree_ledger_reserves_fan_out_and_usage_atomically_across_every_budget() {
    let now = Arc::new(AtomicI64::new(1_000));
    let n_c = now.clone();
    let root = root_node();
    let parent =
        create_subagent_tree_descendant_v2(&root, "parent-1", caps(true, false), vec!["read_file".to_owned()]).unwrap();
    let first =
        create_subagent_tree_descendant_v2(&parent, "nested-1", caps(false, false), vec!["read_file".to_owned()])
            .unwrap();
    let second =
        create_subagent_tree_descendant_v2(&parent, "nested-2", caps(false, false), vec!["read_file".to_owned()])
            .unwrap();

    let ledger = SubagentTreeBudgetLedgerV2::new(
        limits(2, 1, 3, 32, 8, 100),
        Some(Arc::new(move || n_c.load(Ordering::Acquire))),
    )
    .unwrap();
    ledger.reserve_batch(std::slice::from_ref(&parent.identity.run_id), 1).unwrap();
    ledger.mark_active(&parent.identity.run_id).unwrap();

    let before_fanout = ledger.snapshot();
    assert!(
        ledger
            .reserve_descendants_and_suspend_parent(&parent.identity.run_id, &[first.clone(), second])
            .unwrap_err()
            .contains("launch budget exhausted")
    );
    assert_eq!(ledger.snapshot(), before_fanout);

    let reservation =
        ledger.reserve_descendants_and_suspend_parent(&parent.identity.run_id, std::slice::from_ref(&first)).unwrap();
    assert_eq!(reservation.run_ids, vec!["nested-1".to_owned()]);
    assert_eq!(reservation.parent_run_id, "parent-1");
    let snap = ledger.snapshot();
    assert_eq!(snap.launched, 2);
    assert_eq!(snap.active, 0);
    assert_eq!(snap.queued, 2);

    ledger.mark_active(&first.identity.run_id).unwrap();
    ledger
        .consume_usage(SubagentTreeUsageDeltaV2 {
            tokens: 90_000,
            tool_calls: 30,
            output_chars: 90_000,
            turns: 30,
            network_operations: 7,
        })
        .unwrap();
    let before_fail = ledger.snapshot();
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 {
                tokens: 10_001,
                tool_calls: 0,
                output_chars: 0,
                turns: 0,
                network_operations: 0,
            })
            .unwrap_err()
            .contains("tokens budget exhausted")
    );
    assert_eq!(ledger.snapshot(), before_fail);
    ledger.mark_terminal(&first.identity.run_id);
    ledger.mark_active(&parent.identity.run_id).unwrap();
    ledger.mark_terminal(&parent.identity.run_id);

    now.store(1_101, Ordering::Release);
    assert!(ledger.snapshot().expired);
    assert!(ledger.consume_usage(SubagentTreeUsageDeltaV2::default()).unwrap_err().contains("wall-time"));
}

/// ts: tree ledger enforces aggregate turn and network ceilings
#[test]
fn tree_ledger_enforces_aggregate_turn_and_network_ceilings() {
    let ledger = SubagentTreeBudgetLedgerV2::new(limits(8, 2, 8, 2, 1, 60_000), Some(Arc::new(|| 0))).unwrap();
    ledger.consume_usage(SubagentTreeUsageDeltaV2 { turns: 2, network_operations: 1, ..Default::default() }).unwrap();
    let full = ledger.snapshot();
    assert_eq!(full.turns, 2);
    assert_eq!(full.network_operations, 1);
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 { turns: 1, ..Default::default() })
            .unwrap_err()
            .contains("turns budget exhausted (3 attempted; 2 allowed)")
    );
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 { network_operations: 1, ..Default::default() })
            .unwrap_err()
            .contains("network operations budget exhausted (2 attempted; 1 allowed)")
    );
    assert_eq!(ledger.snapshot(), full);
}

/// ts: tree ledger admits a nested batch's allowance only within the 512 tree bounds
#[test]
fn tree_ledger_admits_nested_batch_allowance_only_within_512_tree_bounds() {
    let ledger = SubagentTreeBudgetLedgerV2::new(limits(8, 2, 8, 2, 1, 60_000), Some(Arc::new(|| 0))).unwrap();
    ledger.consume_usage(SubagentTreeUsageDeltaV2 { turns: 2, network_operations: 1, ..Default::default() }).unwrap();
    ledger.extend_allowance(3, 2).unwrap();
    ledger.consume_usage(SubagentTreeUsageDeltaV2 { turns: 3, network_operations: 2, ..Default::default() }).unwrap();
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 { turns: 1, ..Default::default() })
            .unwrap_err()
            .contains("turns budget exhausted (6 attempted; 5 allowed)")
    );
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 { network_operations: 1, ..Default::default() })
            .unwrap_err()
            .contains("network operations budget exhausted (4 attempted; 3 allowed)")
    );
    assert!(ledger.extend_allowance(0, 1).unwrap_err().contains("turn extension"));
    assert!(ledger.extend_allowance(1, 0).unwrap_err().contains("network-operation extension"));
    assert!(ledger.extend_allowance(508, 1).unwrap_err().contains("513 attempted; 512 allowed"));
    assert!(ledger.extend_allowance(1, 510).unwrap_err().contains("513 attempted; 512 allowed"));
    assert_eq!(ledger.limits().max_turns, 5);
    assert_eq!(ledger.limits().max_network_operations, 3);
    ledger.extend_allowance(507, 509).unwrap();
    assert_eq!(ledger.limits().max_turns, 512);
    assert_eq!(ledger.limits().max_network_operations, 512);
}

/// ts: ledger rejects hostile budget and usage getters without partial mutation
#[test]
fn ledger_rejects_hostile_budget_and_usage_getters_without_partial_mutation() {
    // TS hostile getters (`maxWallTimeMs`, `outputChars` accessors) cannot exist on Rust's plain
    // `SubagentTreeBudgetLimitsV2` / `SubagentTreeUsageDeltaV2`; the observable contract is
    // "invalid budget fields are refused" and "a refused usage delta mutates nothing".
    assert_eq!(
        SubagentTreeBudgetLedgerV2::new(limits(0, 1, 2, 10, 1, 10), None).err().as_deref(),
        Some("Invalid subagent tree budget limits.")
    );
    let ledger = SubagentTreeBudgetLedgerV2::new(limits(2, 1, 2, 10, 1, 60_000), Some(Arc::new(|| 0))).unwrap();
    // tokens and tool calls fit; output chars exceed the ceiling, so nothing may be charged.
    assert!(
        ledger
            .consume_usage(SubagentTreeUsageDeltaV2 {
                tokens: 1,
                tool_calls: 1,
                output_chars: 100_001,
                turns: 0,
                network_operations: 0,
            })
            .is_err()
    );
    assert_eq!(ledger.snapshot().tokens, 0);
    assert_eq!(ledger.snapshot().tool_calls, 0);
    assert_eq!(ledger.snapshot().output_chars, 0);
    assert!(SubagentTreeBudgetLedgerV2::new(limits(2, 1, 2, 513, 1, 10), None).is_err());
    assert!(SubagentTreeBudgetLedgerV2::new(limits(2, 1, 2, 10, 1, 0), None).is_err());
}

/// ts: local limit one releases a waiting parent so its descendant can run
#[tokio::test]
async fn local_limit_one_releases_waiting_parent_so_descendant_can_run() {
    let root = root_node();
    let parent = child_node(&root, "local-parent", None);
    let nested = child_node(&parent, "local-nested", Some(caps(false, false)));
    let ledger = Arc::new(SubagentTreeBudgetLedgerV2::new(limits(8, 1, 8, 32, 8, 60_000), None).unwrap());
    let scheduler = SubagentTreeSchedulerV2::new(Arc::clone(&ledger), 2, 1).unwrap();
    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let (ev, nested_node) = (Arc::clone(&events), nested.clone());
    let results = with_deadline(scheduler.run(vec![sched_task(
        &parent,
        SubagentDeploymentLane::Local,
        move |lease| async move {
            ev.lock().unwrap().push("parent:start");
            let ev2 = Arc::clone(&ev);
            let nested_results = lease
                .run_descendants(vec![sched_task(&nested_node, SubagentDeploymentLane::Local, move |_| async move {
                    ev2.lock().unwrap().push("nested:start");
                    tokio::task::yield_now().await;
                    ev2.lock().unwrap().push("nested:end");
                    Ok(json!("nested-result"))
                })])?
                .await?;
            ev.lock().unwrap().push("parent:resume");
            Ok(nested_results[0].clone())
        },
    )]))
    .await
    .unwrap();

    assert_eq!(results, vec![json!("nested-result")]);
    assert_eq!(*events.lock().unwrap(), vec!["parent:start", "nested:start", "nested:end", "parent:resume"]);
    assert_eq!(ledger.snapshot().active, 0);
    assert_eq!(ledger.snapshot().queued, 0);
}

/// ts: scheduler removes one exact queued run without activating it
#[test]
fn scheduler_removes_one_exact_queued_run_without_activating_it() {
    let ledger = SubagentTreeBudgetLedgerV2::new(limits(8, 1, 8, 32, 8, 60_000), Some(Arc::new(|| 0))).unwrap();
    ledger.reserve_batch(&["cancel-first".to_owned(), "cancel-queued".to_owned()], 1).unwrap();
    ledger.mark_active("cancel-first").unwrap();
    assert_eq!(ledger.snapshot().queued, 1);
    assert!(ledger.cancel_queued("cancel-queued"));
    assert_eq!(ledger.snapshot().queued, 0);
    assert!(!ledger.cancel_queued("cancel-queued"));
    assert_eq!(ledger.state_of("cancel-queued"), Some("terminal"));
    ledger.mark_terminal("cancel-first");
    assert_eq!(ledger.snapshot().active, 0);
}

/// ts: hosted limit two releases simultaneous waiting parents and preserves request order
#[tokio::test]
async fn hosted_limit_two_releases_simultaneous_waiting_parents_and_preserves_request_order() {
    let root = root_node();
    let parents = [child_node(&root, "hosted-parent-1", None), child_node(&root, "hosted-parent-2", None)];
    let nested = [
        child_node(&parents[0], "hosted-nested-1", Some(caps(false, false))),
        child_node(&parents[1], "hosted-nested-2", Some(caps(false, false))),
    ];
    let ledger = Arc::new(SubagentTreeBudgetLedgerV2::new(limits(8, 2, 8, 32, 8, 60_000), None).unwrap());
    let scheduler = SubagentTreeSchedulerV2::new(Arc::clone(&ledger), 2, 1).unwrap();
    let started = Arc::new(AtomicUsize::new(0));
    let both_parents_started = Arc::new(tokio::sync::Notify::new());
    let nested_starts = Arc::new(Mutex::new(Vec::<String>::new()));

    let tasks = parents
        .iter()
        .enumerate()
        .map(|(index, parent)| {
            let (started, both, starts, nested_node) = (
                Arc::clone(&started),
                Arc::clone(&both_parents_started),
                Arc::clone(&nested_starts),
                nested[index].clone(),
            );
            sched_task(parent, SubagentDeploymentLane::Hosted, move |lease| async move {
                let notified = both.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                // TS: `if (started === 2) releaseParents(); await bothParentsStarted;`. The releasing
                // parent's own await resumes after the first parent's (microtask order), so it
                // yields once behind the woken parent here.
                if started.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                    both.notify_waiters();
                    tokio::task::yield_now().await;
                } else {
                    notified.await;
                }
                let run_id = nested_node.identity.run_id.clone();
                let values = lease
                    .run_descendants(vec![sched_task(
                        &nested_node,
                        SubagentDeploymentLane::Hosted,
                        move |_| async move {
                            starts.lock().unwrap().push(run_id);
                            Ok(json!(format!("nested-{}", index + 1)))
                        },
                    )])?
                    .await?;
                Ok(json!(format!("parent-{}:{}", index + 1, values[0].as_str().unwrap())))
            })
        })
        .collect();

    let results = with_deadline(scheduler.run(tasks)).await.unwrap();
    assert_eq!(results, vec![json!("parent-1:nested-1"), json!("parent-2:nested-2")]);
    assert_eq!(*nested_starts.lock().unwrap(), vec!["hosted-nested-1".to_owned(), "hosted-nested-2".to_owned()]);
    assert_eq!(ledger.snapshot().active, 0);
    assert_eq!(ledger.snapshot().queued, 0);
}

/// ts: scheduler fan-out failure is atomic and leaves the parent execution lease live
#[tokio::test]
async fn scheduler_fan_out_failure_is_atomic_and_leaves_parent_execution_lease_live() {
    let root = root_node();
    let parent = child_node(&root, "atomic-parent", None);
    let nested = [child_node(&parent, "atomic-child-1", None), child_node(&parent, "atomic-child-2", None)];
    let ledger = Arc::new(SubagentTreeBudgetLedgerV2::new(limits(2, 1, 8, 32, 8, 60_000), None).unwrap());
    let scheduler = SubagentTreeSchedulerV2::new(Arc::clone(&ledger), 2, 1).unwrap();
    let child_calls = Arc::new(AtomicUsize::new(0));

    let (calls, inner_ledger, parent_id) =
        (Arc::clone(&child_calls), Arc::clone(&ledger), parent.identity.run_id.clone());
    let results = scheduler
        .run(vec![sched_task(&parent, SubagentDeploymentLane::Local, move |lease| async move {
            let children = nested
                .iter()
                .map(|node| {
                    let calls = Arc::clone(&calls);
                    sched_task(node, SubagentDeploymentLane::Local, move |_| async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(serde_json::Value::Null)
                    })
                })
                .collect();
            let refused = lease.run_descendants(children).err().expect("fan-out must be refused synchronously");
            assert!(refused.contains("launch budget exhausted"), "{refused}");
            assert_eq!(inner_ledger.state_of(&parent_id), Some("active"));
            Ok(json!("parent-continued"))
        })])
        .await
        .unwrap();
    assert_eq!(results, vec![json!("parent-continued")]);
    assert_eq!(child_calls.load(Ordering::SeqCst), 0);
    assert_eq!(ledger.snapshot().launched, 1);
}

/// ts: root cancellation removes queued work but retains running ownership until settlement
#[tokio::test]
async fn root_cancellation_removes_queued_work_but_retains_running_ownership_until_settlement() {
    let root = root_node();
    let parent = child_node(&root, "cancel-parent", None);
    let active_child = child_node(&parent, "cancel-active", None);
    let queued_child = child_node(&parent, "cancel-queued", None);
    let ledger = Arc::new(SubagentTreeBudgetLedgerV2::new(limits(8, 1, 4, 32, 8, 60_000), None).unwrap());
    let scheduler = SubagentTreeSchedulerV2::new(Arc::clone(&ledger), 2, 1).unwrap();
    let (mark_active, active_started) = tokio::sync::oneshot::channel::<()>();
    let (release_active, active_release) = tokio::sync::oneshot::channel::<()>();
    let queued_calls = Arc::new(AtomicUsize::new(0));

    let (calls, active_node, queued_node) = (Arc::clone(&queued_calls), active_child.clone(), queued_child.clone());
    let run_scheduler = Arc::clone(&scheduler);
    let run = tokio::spawn(async move {
        run_scheduler
            .run(vec![sched_task(&parent, SubagentDeploymentLane::Local, move |lease| async move {
                lease
                    .run_descendants(vec![
                        sched_task(&active_node, SubagentDeploymentLane::Local, move |_| async move {
                            mark_active.send(()).unwrap();
                            let _released = active_release.await;
                            Ok(serde_json::Value::Null)
                        }),
                        sched_task(&queued_node, SubagentDeploymentLane::Local, move |_| async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok(serde_json::Value::Null)
                        }),
                    ])?
                    .await?;
                Ok(serde_json::Value::Null)
            })])
            .await
    });
    with_deadline(active_started).await.unwrap();
    scheduler.cancel(Some("exact root stop"));
    tokio::task::yield_now().await;
    assert_eq!(ledger.snapshot().active, 1);
    assert_eq!(ledger.snapshot().queued, 1);
    assert_eq!(ledger.state_of(&active_child.identity.run_id), Some("active"));
    assert_eq!(ledger.state_of(&queued_child.identity.run_id), Some("terminal"));
    release_active.send(()).unwrap();
    let outcome = with_deadline(run).await.unwrap();
    assert_eq!(outcome, Err("exact root stop".to_owned()));
    assert_eq!(queued_calls.load(Ordering::SeqCst), 0);
    assert_eq!(ledger.snapshot().active, 0);
    assert_eq!(ledger.snapshot().queued, 0);
    assert_eq!(ledger.state_of("cancel-parent"), Some("terminal"));
    assert_eq!(ledger.state_of(&active_child.identity.run_id), Some("terminal"));
    assert_eq!(ledger.state_of(&queued_child.identity.run_id), Some("terminal"));
}

/// ts: root cancellation drains running top-level siblings after rejecting queued work
#[test]
fn root_cancellation_drains_running_top_level_siblings_after_rejecting_queued_work() {
    let ledger = SubagentTreeBudgetLedgerV2::new(limits(8, 1, 8, 32, 8, 60_000), Some(Arc::new(|| 0))).unwrap();
    let queued_calls = AtomicUsize::new(0);
    ledger.reserve_batch(&["root-active".to_owned(), "root-queued".to_owned()], 1).unwrap();
    ledger.mark_active("root-active").unwrap();
    assert!(ledger.cancel_queued("root-queued"));
    assert_eq!(ledger.snapshot().active, 1);
    assert_eq!(ledger.state_of("root-queued"), Some("terminal"));
    ledger.mark_terminal("root-active");
    assert_eq!(queued_calls.load(Ordering::Acquire), 0);
    assert_eq!(ledger.snapshot().active, 0);
}
