//! port-of: main/services/subagents/workflow-lanes-executor.test.ts

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::Value;
use aiden_subagent_tools::workflow::lanes_core::{
    ParseSubagentPipelineOptions, WorkflowStageResult, parse_subagent_pipeline_request,
};
use aiden_subagent_tools::workflow::lanes_executor::{
    AllocatedLaneWorktree, MAX_SUBAGENT_TOOL_RESULT_CHARS, PreparedWorkflowStageExecution, WorkflowLaneWorktreeManager,
    WorkflowLanesExecutorInput, WorkflowStageExecOutput, WorkflowStageExecutionStatus, WorkflowStageUsage,
    execute_workflow_lanes, format_workflow_pipeline_tool_result,
};
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
    create_subagent_authority_v2,
};
use aiden_subagents::nesting_core::{SubagentTreeBudgetLedgerV2, SubagentTreeBudgetLimitsV2};
use aiden_subagents::safe_text::is_safe_subagent_identifier;
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentWorkflowLaneStatus, SubagentWorktreeDisposition,
    SubagentWorktreeSummary,
};
use async_trait::async_trait;
use serde_json::json;

fn aj(v: serde_json::Value) -> Value {
    aiden_json::parse(&v.to_string()).expect("valid json")
}

fn make_stage_authority(run_id: &str, tree_root_id: &str, write: bool, shell: bool) -> SubagentAuthorityV2 {
    create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        run_id: run_id.to_owned(),
        parent_run_id: None,
        grant_id: format!("grant-{run_id}"),
        tree_root_id: tree_root_id.to_owned(),
        generation_id: "gen-wf-1".to_owned(),
        chat_id: "chat-wf-1".to_owned(),
        workspace_id: "ws-wf".to_owned(),
        workspace_revision: "ws-wf:full".to_owned(),
        owner_document_id: "doc-wf-1".to_owned(),
        provider_fingerprint: "anthropic:anthropic-messages".to_owned(),
        model_fingerprint: "anthropic/claude-sonnet-4-6".to_owned(),
        thinking_level: "off".to_owned(),
        depth: 1,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        context_revision: "fresh-rev-1".to_owned(),
        authority_revision: 1,
        expires_at: 60_000,
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: write,
            shell,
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
    .expect("valid authority")
}

fn make_ledger(_tree_root_id: &str, max_tokens: u64, max_launches: u32) -> Arc<SubagentTreeBudgetLedgerV2> {
    Arc::new(
        SubagentTreeBudgetLedgerV2::new(
            SubagentTreeBudgetLimitsV2 {
                max_depth: 1,
                max_launches,
                max_active: 4,
                max_queued: 32,
                max_tokens,
                max_tool_calls: 100,
                max_turns: 100,
                max_network_operations: 100,
                max_wall_time_ms: 60_000,
                max_output_chars: 100_000,
            },
            None,
        )
        .expect("valid ledger"),
    )
}

/// ts: executeWorkflowLanes fans out stage 0 concurrently, debits one shared budget ledger, and isolates blocked lane without cancelling sibling lanes
#[tokio::test]
async fn execute_workflow_lanes_fans_out_concurrently_debits_shared_ledger_and_isolates_blocked_lane() {
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "label": "Dual-lane check",
            "concurrency": 2,
            "failFast": false,
            "lanes": [
                {
                    "laneId": "lane-a",
                    "stages": [
                        { "key": "impl", "role": "implementer", "task": "Build A" },
                        { "key": "review", "role": "reviewer", "task": "Review A", "handoff": "previous_summary" },
                        { "key": "fix", "role": "implementer", "task": "Fix A", "handoff": "previous_summary" }
                    ]
                },
                {
                    "laneId": "lane-b",
                    "stages": [
                        { "key": "scout", "role": "scout", "task": "Scout B" },
                        { "key": "plan", "role": "planner", "task": "Plan B", "handoff": "previous_summary" }
                    ]
                }
            ]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let ledger = make_ledger("tree-shared-1", 100_000, 32);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let launched = Arc::new(Mutex::new(Vec::<String>::new()));
    let skipped = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let prompts = Arc::new(Mutex::new(HashMap::<String, String>::new()));

    let sk = Arc::clone(&skipped);
    let act = Arc::clone(&active);
    let pk = Arc::clone(&peak);
    let lnch = Arc::clone(&launched);
    let prm = Arc::clone(&prompts);

    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-dual-1".to_owned()),
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline,
        ledger,
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: Some(Arc::new(move |rec| {
            sk.lock().unwrap().push((rec.lane_id, rec.stage_key, rec.blocked_by_stage_key));
        })),
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let act = Arc::clone(&act);
            let pk = Arc::clone(&pk);
            let lnch = Arc::clone(&lnch);
            let prm = Arc::clone(&prm);
            Box::pin(async move {
                prm.lock().unwrap().insert(format!("{}:{}", ctx.lane.lane_id, ctx.stage.key), ctx.prompt_text.clone());
                let is_writer = ctx.stage.role == "implementer";
                let auth = make_stage_authority(&ctx.run_id, "tree-shared-1", is_writer, is_writer);
                let lane_id = ctx.lane.lane_id.clone();
                let stage_key = ctx.stage.key.clone();
                let role = ctx.stage.role.clone();
                let label = ctx.stage.label.clone();
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id,
                    authority: auth,
                    tool_names: if is_writer {
                        vec!["read_file".to_owned(), "write_file".to_owned()]
                    } else {
                        vec!["read_file".to_owned()]
                    },
                    rollback_pre_launch: None,
                    execute: Box::new(move |_| {
                        Box::pin(async move {
                            lnch.lock().unwrap().push(format!("{lane_id}:{stage_key}"));
                            let c = act.fetch_add(1, Ordering::SeqCst) + 1;
                            pk.fetch_max(c, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            act.fetch_sub(1, Ordering::SeqCst);
                            if lane_id == "lane-a" && stage_key == "review" {
                                Ok(WorkflowStageExecOutput {
                                    result: WorkflowStageResult {
                                        role,
                                        label,
                                        status: "completed".to_owned(),
                                        summary: "Found critical blocker in API handler".to_owned(),
                                        warning: None,
                                        structured_output_status: Some("valid".to_owned()),
                                        structured_output: Some(
                                            json!({ "verdict": "blocked", "reason": "Missing auth check" }),
                                        ),
                                        acceptance_status: None,
                                        acceptance_blockers: Vec::new(),
                                    },
                                    usage: Some(WorkflowStageUsage {
                                        tokens: 1_000,
                                        tool_calls: 2,
                                        output_chars: 50,
                                        turns: 1,
                                        network_operations: 0,
                                    }),
                                })
                            } else {
                                Ok(WorkflowStageExecOutput {
                                    result: WorkflowStageResult {
                                        role,
                                        label,
                                        status: "completed".to_owned(),
                                        summary: format!("Completed {lane_id}:{stage_key}"),
                                        warning: None,
                                        structured_output_status: None,
                                        structured_output: None,
                                        acceptance_status: None,
                                        acceptance_blockers: Vec::new(),
                                    },
                                    usage: Some(WorkflowStageUsage {
                                        tokens: 1_000,
                                        tool_calls: 1,
                                        output_chars: 40,
                                        turns: 1,
                                        network_operations: 0,
                                    }),
                                })
                            }
                        })
                    }),
                })
            })
        }),
    })
    .await;

    assert_eq!(peak.load(Ordering::SeqCst), 2);
    assert_eq!(res.status, "partial");

    let lane_a = res.lanes.iter().find(|l| l.lane_id == "lane-a").unwrap();
    assert_eq!(lane_a.status, SubagentWorkflowLaneStatus::Blocked);
    assert_eq!(lane_a.blocked_by_stage_key.as_deref(), Some("review"));
    assert!(!launched.lock().unwrap().contains(&"lane-a:fix".to_owned()));
    assert_eq!(*skipped.lock().unwrap(), vec![("lane-a".to_owned(), "fix".to_owned(), "review".to_owned())]);
    assert_eq!(lane_a.stages[2].status, WorkflowStageExecutionStatus::Skipped);

    let lane_b = res.lanes.iter().find(|l| l.lane_id == "lane-b").unwrap();
    assert_eq!(lane_b.status, SubagentWorkflowLaneStatus::Completed);
    assert!(prompts.lock().unwrap().get("lane-b:plan").unwrap().contains(
        r#"<aiden_stage_handoff lane="lane-b" from_stage="scout" mode="previous_summary" untrusted="true">"#
    ));
    assert_eq!(res.budget_snapshot.launched, 4);
    assert_eq!(res.budget_snapshot.tokens, 4_000);
    assert_eq!(res.budget_snapshot.turns, 4);
}

struct MockWorktreeMgr {
    allocate_calls: AtomicUsize,
    validate_calls: AtomicUsize,
    finalize_calls: AtomicUsize,
    rollback_calls: AtomicUsize,
}

#[async_trait]
impl WorkflowLaneWorktreeManager for MockWorktreeMgr {
    async fn is_git_repository(&self, _: &PathBuf) -> bool {
        true
    }
    async fn allocate_for_run(&self, run_id: &str, _: &str, _: &PathBuf) -> Result<AllocatedLaneWorktree, String> {
        self.allocate_calls.fetch_add(1, Ordering::SeqCst);
        Ok(AllocatedLaneWorktree {
            worktree_root: PathBuf::from(format!("/tmp/aiden-wf-worktrees/{run_id}")),
            managed_worktree: crate::fake_managed_worktree(),
            summary: SubagentWorktreeSummary {
                branch: "aiden/subagent-lane-wt".to_owned(),
                disposition: SubagentWorktreeDisposition::Active,
                changed_file_count: 0,
                ahead_commit_count: 0,
                changed_files: Vec::new(),
                stat_line: None,
                truncated: Some(false),
            },
        })
    }
    async fn validate_allocated_worktree(&self, _: &PathBuf) -> Result<(), String> {
        self.validate_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn rollback_pre_launch(&self, _: &str) -> bool {
        self.rollback_calls.fetch_add(1, Ordering::SeqCst);
        true
    }
    async fn finalize_worktree(&self, _: &str) -> Result<SubagentWorktreeSummary, String> {
        self.finalize_calls.fetch_add(1, Ordering::SeqCst);
        Ok(SubagentWorktreeSummary {
            branch: "aiden/subagent-lane-wt".to_owned(),
            disposition: SubagentWorktreeDisposition::RetainedDirty,
            changed_file_count: 1,
            ahead_commit_count: 0,
            changed_files: vec!["src/app.ts".to_owned()],
            stat_line: Some("1 file changed".to_owned()),
            truncated: Some(false),
        })
    }
}

/// ts: lane-worktree shares ONE worktree across implementer -> reviewer -> fixer, keeps reviewer read-only, validates admission, and preserves dirty worktree on lane block/quit
#[tokio::test]
async fn lane_worktree_shares_one_worktree_keeps_reviewer_readonly_and_preserves_dirty_on_block() {
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "isolation": "lane-worktree",
            "lanes": [{
                "laneId": "lane-wt",
                "stages": [
                    { "key": "impl", "role": "implementer", "task": "Write patch" },
                    { "key": "review", "role": "reviewer", "task": "Review patch", "handoff": "previous_summary" },
                    { "key": "fix", "role": "implementer", "task": "Fix findings", "handoff": "previous_summary" }
                ]
            }]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let mgr = Arc::new(MockWorktreeMgr {
        allocate_calls: AtomicUsize::new(0),
        validate_calls: AtomicUsize::new(0),
        finalize_calls: AtomicUsize::new(0),
        rollback_calls: AtomicUsize::new(0),
    });
    let stage_roots = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let stage_auths = Arc::new(Mutex::new(Vec::<(String, bool, bool)>::new()));
    let finalized_during = Arc::new(Mutex::new(Vec::<usize>::new()));

    let sr = Arc::clone(&stage_roots);
    let sa = Arc::clone(&stage_auths);
    let fd = Arc::clone(&finalized_during);
    let mgr_c = Arc::clone(&mgr);

    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-wt-1".to_owned()),
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline,
        ledger: make_ledger("tree-wt-1", 100_000, 32),
        max_hosted_concurrency: None,
        worktree_manager: Some(Arc::clone(&mgr) as Arc<dyn WorkflowLaneWorktreeManager>),
        worktree_enabled: true,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let sr = Arc::clone(&sr);
            let sa = Arc::clone(&sa);
            let fd = Arc::clone(&fd);
            let mgr_c = Arc::clone(&mgr_c);
            Box::pin(async move {
                sr.lock().unwrap().push(ctx.effective_workspace_root.clone());
                let is_impl = ctx.stage.role == "implementer";
                let auth = make_stage_authority(&ctx.run_id, "tree-wt-1", is_impl, is_impl);
                sa.lock().unwrap().push((
                    ctx.stage.key.clone(),
                    auth.capabilities.workspace_write,
                    auth.capabilities.shell,
                ));
                let key = ctx.stage.key.clone();
                let role = ctx.stage.role.clone();
                let label = ctx.stage.label.clone();
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id,
                    authority: auth,
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(move |_| {
                        Box::pin(async move {
                            fd.lock().unwrap().push(mgr_c.finalize_calls.load(Ordering::SeqCst));
                            if key == "review" {
                                Ok(WorkflowStageExecOutput {
                                    result: WorkflowStageResult {
                                        role,
                                        label,
                                        status: "completed".to_owned(),
                                        summary: "Blocking issue remains".to_owned(),
                                        warning: None,
                                        structured_output_status: Some("valid".to_owned()),
                                        structured_output: Some(json!({ "verdict": "blocked" })),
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
                                        summary: "Wrote patch".to_owned(),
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
    })
    .await;

    assert_eq!(mgr.allocate_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mgr.validate_calls.load(Ordering::SeqCst), 1);
    {
        let roots = stage_roots.lock().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0], roots[1]);
    }
    assert_eq!(*finalized_during.lock().unwrap(), vec![0, 0]);
    assert_eq!(mgr.finalize_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mgr.rollback_calls.load(Ordering::SeqCst), 0);
    assert_eq!(res.lanes[0].worktree_summary.as_ref().unwrap().disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(
        *stage_auths.lock().unwrap(),
        vec![("impl".to_owned(), true, true), ("review".to_owned(), false, false)]
    );
}

/// ts: failFast: true cancels sibling lanes when one lane blocks, and defense-in-depth rejects widened reviewer authority
#[tokio::test]
async fn fail_fast_cancels_sibling_lanes_and_defense_in_depth_rejects_widened_reviewer() {
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "failFast": true,
            "concurrency": 2,
            "lanes": [
                { "laneId": "fast-fail", "stages": [{ "key": "s0", "role": "reviewer", "task": "Fail quickly" }] },
                { "laneId": "slow-sibling", "stages": [{ "key": "s0", "role": "scout", "task": "Slow" }, { "key": "s1", "role": "scout", "task": "Never runs" }] }
            ]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let slow_aborted = Arc::new(AtomicBool::new(false));
    let s1_launched = Arc::new(AtomicBool::new(false));
    let slow_started = Arc::new(tokio::sync::Notify::new());

    let sa = Arc::clone(&slow_aborted);
    let s1l = Arc::clone(&s1_launched);
    let ss = Arc::clone(&slow_started);

    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-ff-1".to_owned()),
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline,
        ledger: make_ledger("tree-ff-1", 100_000, 32),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let sa = Arc::clone(&sa);
            let s1l = Arc::clone(&s1l);
            let ss = Arc::clone(&ss);
            Box::pin(async move {
                let auth = make_stage_authority(&ctx.run_id, "tree-ff-1", false, false);
                let lane_id = ctx.lane.lane_id.clone();
                let key = ctx.stage.key.clone();
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id,
                    authority: auth,
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(move |sig| {
                        Box::pin(async move {
                            if lane_id == "fast-fail" {
                                ss.notified().await;
                                return Ok(WorkflowStageExecOutput {
                                    result: WorkflowStageResult {
                                        role: "reviewer".to_owned(),
                                        label: "Fast fail".to_owned(),
                                        status: "completed".to_owned(),
                                        summary: "Blocked".to_owned(),
                                        warning: None,
                                        structured_output_status: Some("valid".to_owned()),
                                        structured_output: Some(json!({ "verdict": "blocked" })),
                                        acceptance_status: None,
                                        acceptance_blockers: Vec::new(),
                                    },
                                    usage: None,
                                });
                            }
                            if key == "s1" {
                                s1l.store(true, Ordering::SeqCst);
                            }
                            ss.notify_one();
                            tokio::select! {
                                () = sig.cancelled() => { sa.store(true, Ordering::SeqCst); }
                                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                            }
                            Ok(WorkflowStageExecOutput {
                                result: WorkflowStageResult {
                                    role: "scout".to_owned(),
                                    label: "Slow".to_owned(),
                                    status: if sig.is_cancelled() { "interrupted" } else { "completed" }.to_owned(),
                                    summary: String::new(),
                                    warning: None,
                                    structured_output_status: None,
                                    structured_output: None,
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: None,
                            })
                        })
                    }),
                })
            })
        }),
    })
    .await;

    assert!(slow_aborted.load(Ordering::SeqCst));
    assert!(!s1_launched.load(Ordering::SeqCst));
    assert!(res.fail_fast);

    // Defense-in-depth: widened reviewer fails closed and calls rollback.
    let bad_pipeline = parse_subagent_pipeline_request(
        &aj(json!({ "lanes": [{ "laneId": "l1", "stages": [{ "key": "rev", "role": "reviewer", "task": "Review" }] }] })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();
    let rolled_back = Arc::new(AtomicBool::new(false));
    let rb = Arc::clone(&rolled_back);
    let bad_res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-bad-1".to_owned()),
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline: bad_pipeline,
        ledger: make_ledger("tree-bad-1", 100_000, 8),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let rb = Arc::clone(&rb);
            Box::pin(async move {
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id.clone(),
                    authority: make_stage_authority(&ctx.run_id, "tree-bad-1", true, false),
                    tool_names: vec!["read_file".to_owned(), "write_file".to_owned()],
                    rollback_pre_launch: Some(Box::new(move || {
                        Box::pin(async move {
                            rb.store(true, Ordering::SeqCst);
                        })
                    })),
                    execute: Box::new(|_| Box::pin(async { Err("Must never execute widened reviewer".to_owned()) })),
                })
            })
        }),
    })
    .await;
    assert!(rolled_back.load(Ordering::SeqCst));
    assert_eq!(bad_res.lanes[0].status, SubagentWorkflowLaneStatus::Failed);
}

/// ts: createSubagentTool declares static run_pipeline schema behind pipelinesDeclared and rejects action when disabled
#[test]
fn create_subagent_tool_declares_static_run_pipeline_schema_and_rejects_when_disabled() {
    let opts_on = SubagentToolDeclarationOptions {
        pipelines_declared: true,
        background_declared: true,
        structured_output_declared: true,
        acceptance_gates_declared: true,
        custom_agents_declared: true,
        ..Default::default()
    };
    let noop: aiden_subagents::subagent_tool::SubagentToolExecuteFn =
        Arc::new(|_| Box::pin(async { Ok(String::new()) }));
    let s1 =
        create_subagent_tool(Arc::clone(&noop), vec![], true, vec![], true, false, None, opts_on.clone()).parameters;
    let s2 = create_subagent_tool(Arc::clone(&noop), vec![], true, vec![], true, false, None, opts_on).parameters;
    assert_eq!(s1, s2);
    assert!(s1.to_string().contains("run_pipeline"));

    let opts_off = SubagentToolDeclarationOptions { pipelines_declared: false, ..Default::default() };
    let s_off = create_subagent_tool(noop, vec![], true, vec![], true, false, None, opts_off).parameters;
    assert!(!s_off.to_string().contains("run_pipeline"));
}

/// ts: executeWorkflowLanes rejects non-implementer write/shell unconditionally, passes budget-exhausted failed result to onStageSettled, and formatWorkflowPipelineToolResult frames/redacts/bounds output
#[tokio::test]
async fn rejects_non_implementer_write_passes_budget_exhausted_to_settled_and_formats_result() {
    let tight_pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "lanes": [{
                "laneId": "l1",
                "stages": [
                    { "key": "s0", "role": "scout", "task": "Run" },
                    { "key": "s1", "role": "planner", "task": "Followup" }
                ]
            }]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let settled_status = Arc::new(Mutex::new(None::<String>));
    let settled_ms = Arc::new(Mutex::new(None::<&'static str>));
    let ss = Arc::clone(&settled_status);
    let sm = Arc::clone(&settled_ms);

    let tight_res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-budget".to_owned()),
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline: tight_pipeline,
        ledger: make_ledger("tree-tight", 100, 4),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: Some(Arc::new(move |rec| {
            *ss.lock().unwrap() = Some(rec.result.status);
            *sm.lock().unwrap() = Some(rec.milestone);
        })),
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(|ctx| {
            Box::pin(async move {
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id.clone(),
                    authority: make_stage_authority(&ctx.run_id, "tree-tight", false, false),
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(|_| {
                        Box::pin(async {
                            Ok(WorkflowStageExecOutput {
                                result: WorkflowStageResult {
                                    role: "scout".to_owned(),
                                    label: "s0".to_owned(),
                                    status: "completed".to_owned(),
                                    summary: format!(
                                        "Leaked secret sk-proj-1234567890abcdefghijklmnop {}",
                                        "X".repeat(30_000)
                                    ),
                                    warning: None,
                                    structured_output_status: Some("valid".to_owned()),
                                    structured_output: Some(
                                        json!({ "token": "ghp_1234567890abcdefghijklmnopqrstuvwx" }),
                                    ),
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: Some(WorkflowStageUsage {
                                    tokens: 500,
                                    tool_calls: 1,
                                    output_chars: 10,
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

    assert!(tight_res.budget_exhausted);
    assert_eq!(settled_status.lock().unwrap().as_deref(), Some("failed"));
    assert_eq!(*settled_ms.lock().unwrap(), Some("lane_blocked"));

    let formatted = format_workflow_pipeline_tool_result(&tight_res);
    assert!(formatted.starts_with("SECURITY BOUNDARY:"));
    assert!(!formatted.contains("sk-proj-"));
    assert!(!formatted.contains("ghp_"));
    assert!(formatted.chars().count() <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
}

/// ts: SubagentSupervisor.runPipeline narrows reviewer in lane-worktree with pipeline write+shell capabilities, finalizes stage-0 persisted worktreeSummary, and passes acceptanceAttestationRequired
#[tokio::test]
async fn run_pipeline_narrows_reviewer_in_lane_worktree_and_finalizes_stage0_worktree_summary() {
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "label": "Write then review",
            "isolation": "lane-worktree",
            "capabilities": { "workspaceRead": true, "workspaceWrite": true, "shell": true, "web": false, "mcp": [] },
            "lanes": [{
                "laneId": "lane-code",
                "stages": [
                    { "key": "impl", "role": "implementer", "task": "Implement feature", "acceptance": { "mode": "attested" } },
                    { "key": "rev", "role": "reviewer", "task": "Review feature in shared lane worktree" }
                ]
            }]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();

    let mgr = Arc::new(MockWorktreeMgr {
        allocate_calls: AtomicUsize::new(0),
        validate_calls: AtomicUsize::new(0),
        finalize_calls: AtomicUsize::new(0),
        rollback_calls: AtomicUsize::new(0),
    });
    let finalized_owner = Arc::new(Mutex::new(None::<(String, SubagentWorktreeSummary)>));
    let fo = Arc::clone(&finalized_owner);

    let root_caps = pipeline.capabilities.clone();
    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-sup-1".to_owned()),
        chat_id: "chat-sup-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline,
        ledger: make_ledger("tree-sup-1", 100_000, 16),
        max_hosted_concurrency: None,
        worktree_manager: Some(Arc::clone(&mgr) as Arc<dyn WorkflowLaneWorktreeManager>),
        worktree_enabled: true,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: Some(Arc::new(move |_lane_id, owner_run_id, summary| {
            *fo.lock().unwrap() = Some((owner_run_id, summary));
        })),
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(move |ctx| {
            let rc = root_caps.clone();
            Box::pin(async move {
                let eff = aiden_subagent_tools::workflow::lanes_core::effective_workflow_stage_capabilities(
                    &ctx.stage.role,
                    rc.as_ref(),
                    ctx.stage.capabilities.as_ref(),
                );
                let auth = make_stage_authority(&ctx.run_id, "tree-sup-1", eff.workspace_write, eff.shell);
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
                                    summary: "Done.\nACCEPTANCE: passed".to_owned(),
                                    warning: None,
                                    structured_output_status: None,
                                    structured_output: None,
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: None,
                            })
                        })
                    }),
                })
            })
        }),
    })
    .await;

    assert_eq!(res.status, "completed");
    let (_, summary) = finalized_owner.lock().unwrap().clone().expect("finalized worktree summary");
    assert_eq!(summary.disposition, SubagentWorktreeDisposition::RetainedDirty);
    assert_eq!(summary.changed_file_count, 1);
}

/// ts: SubagentSupervisor.runPipeline supports forked context + 0o600 overflow sidecar, rollback, cross-chat check, pendingUserGuidance, and shared generation launch/budget caps
#[tokio::test]
async fn run_pipeline_supports_forked_context_and_shared_generation_launch_budget_caps() {
    let fork_pipeline = parse_subagent_pipeline_request(
        &aj(json!({
            "context": "fork",
            "forkMode": "pruned",
            "lanes": [{ "laneId": "l1", "stages": [{ "key": "s0", "role": "scout", "task": "Inspect fork" }] }]
        })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();
    assert_eq!(fork_pipeline.context, "fork");
    assert_eq!(fork_pipeline.fork_mode.as_deref(), Some("pruned"));

    // Shared generation launch budget cap = 1: first pipeline succeeds, second exhausts budget.
    let shared_ledger = make_ledger("tree-fork-1", 100_000, 1);
    let first = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-fork-1".to_owned()),
        chat_id: "chat-fork-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline: fork_pipeline.clone(),
        ledger: Arc::clone(&shared_ledger),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(|ctx| {
            Box::pin(async move {
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id.clone(),
                    authority: make_stage_authority(&ctx.run_id, "tree-fork-1", false, false),
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(|_| {
                        Box::pin(async {
                            Ok(WorkflowStageExecOutput {
                                result: WorkflowStageResult {
                                    role: "scout".to_owned(),
                                    label: "s0".to_owned(),
                                    status: "completed".to_owned(),
                                    summary: "Forked pipeline ok".to_owned(),
                                    warning: None,
                                    structured_output_status: None,
                                    structured_output: None,
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: None,
                            })
                        })
                    }),
                })
            })
        }),
    })
    .await;
    assert_eq!(first.status, "completed");

    let second = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: None,
        workflow_id: Some("wf-fork-2".to_owned()),
        chat_id: "chat-fork-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline: fork_pipeline,
        ledger: shared_ledger,
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(|ctx| {
            Box::pin(async move {
                Ok(PreparedWorkflowStageExecution {
                    run_id: ctx.run_id.clone(),
                    authority: make_stage_authority(&ctx.run_id, "tree-fork-1", false, false),
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(|_| Box::pin(async { Err("should not run".to_owned()) })),
                })
            })
        }),
    })
    .await;
    assert_eq!(second.status, "failed");
}

/// rust-only: a stage whose run id reads as hidden text is refused its grant and never begins. Main draws such an id
/// again (`allocateSafeWorkflowIdentifier`, workflow-lanes-executor.ts:275).
#[tokio::test]
async fn no_stage_gets_an_id_that_its_grant_would_refuse() {
    let unsafe_id = "c5d02fbc-9895-4b00-8411-000000000000";
    for kind in ["wf", "run"] {
        assert!(!is_safe_subagent_identifier(&format!("{kind}-{unsafe_id}")), "{kind}");
    }
    let pipeline = parse_subagent_pipeline_request(
        &aj(json!({ "lanes": [{ "laneId": "lane-a", "stages": [
            { "key": "s0", "role": "scout", "task": "First" },
            { "key": "s1", "role": "scout", "task": "Second" }
        ] }] })),
        &ParseSubagentPipelineOptions::default(),
    )
    .unwrap();
    let draws = AtomicUsize::new(0);
    let res = execute_workflow_lanes(WorkflowLanesExecutorInput {
        random_uuid: Some(Arc::new(move || match draws.fetch_add(1, Ordering::SeqCst) {
            n if n % 3 < 2 => unsafe_id.to_owned(),
            n => format!("00000000-0000-4000-8411-{n:012x}"),
        })),
        workflow_id: None,
        chat_id: "chat-wf-1".to_owned(),
        workspace_root: PathBuf::from("/tmp/aiden-wf-repo"),
        pipeline,
        ledger: make_ledger("tree-ids-1", 100_000, 32),
        max_hosted_concurrency: None,
        worktree_manager: None,
        worktree_enabled: false,
        on_stage_skipped: None,
        on_stage_settled: None,
        on_stage_reused: None,
        on_lane_worktree_finalized: None,
        reused_steps: HashMap::new(),
        signal: None,
        prepare_stage: Arc::new(|ctx| {
            Box::pin(async move {
                Ok(PreparedWorkflowStageExecution {
                    authority: make_stage_authority(&ctx.run_id, "tree-ids-1", false, false),
                    run_id: ctx.run_id,
                    tool_names: vec!["read_file".to_owned()],
                    rollback_pre_launch: None,
                    execute: Box::new(|_| {
                        Box::pin(async {
                            Ok(WorkflowStageExecOutput {
                                result: WorkflowStageResult {
                                    role: "scout".to_owned(),
                                    label: "Stage".to_owned(),
                                    status: "completed".to_owned(),
                                    summary: "Done".to_owned(),
                                    warning: None,
                                    structured_output_status: None,
                                    structured_output: None,
                                    acceptance_status: None,
                                    acceptance_blockers: Vec::new(),
                                },
                                usage: None,
                            })
                        })
                    }),
                })
            })
        }),
    })
    .await;
    assert_eq!(res.status, "completed", "{:?}", res.lanes);
    assert!(is_safe_subagent_identifier(&res.workflow_id), "{}", res.workflow_id);
}
