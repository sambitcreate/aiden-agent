//! port-of: renderer/lib/subagent-tree.test.ts

use std::collections::BTreeMap;

use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV1,
    SubagentRunSnapshotV2, SubagentRunState, SubagentRunStateV2, SubagentWorkflowIsolation, SubagentWorkflowLaneStatus,
    SubagentWorkflowMetaV1,
};
use aiden_transcript_core::subagent_tree::{
    SubagentTreeKeyResult, build_subagent_tree, build_subagent_workflow_trees, subagent_tree_is_expanded,
    subagent_tree_key_result, visible_subagent_tree_nodes,
};
use aiden_transcript_core::subagent_view::{SubagentRunView, SubagentViewState, snapshot_fields};

fn snap_v2(run_id: &str) -> SubagentRunSnapshotV2 {
    SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: "group-root".to_owned(),
        generation_id: "generation-one".to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: run_id.to_owned(),
        task_preview: format!("Task {run_id}"),
        state: SubagentRunStateV2::Completed,
        activity: None,
        started_at: 1,
        updated_at: 2,
        finished_at: Some(2),
        model_id: "model-one".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 1,
        usage: None,
        warnings: Vec::new(),
        milestones: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        retry_of_run_id: None,
        worktree_summary: None,
        agent_name: None,
        acceptance_status: None,
        watchdog_status: None,
        workflow: None,
        can_resume_workflow: None,
    }
}

fn view_of(snap: SubagentRunSnapshot) -> SubagentRunView {
    let f = snapshot_fields(&snap);
    SubagentRunView {
        run_id: f.run_id.to_owned(),
        generation_id: f.generation_id.to_owned(),
        label: f.label.to_owned(),
        role: Some(f.role),
        state: f.state,
        terminal: f.finished_at.is_some(),
        reference_message_id: None,
        sort_key: format!("{}:{}", f.started_at, f.run_id),
        snapshot: Some(snap),
    }
}

fn exp(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

/// ts: strict V2 lineage reconstructs while V1, orphan, and owner mismatch stay flat
#[test]
fn strict_v2_lineage_reconstructs_while_v1_orphan_and_owner_mismatch_stay_flat() {
    let parent = view_of(SubagentRunSnapshot::V2(Box::new(snap_v2("parent"))));
    let mut child_s = snap_v2("child");
    child_s.group_id = "parent:nested-1".to_owned();
    child_s.depth = 2;
    child_s.parent_run_id = Some("parent".to_owned());
    let child = view_of(SubagentRunSnapshot::V2(Box::new(child_s)));

    let mut orphan_s = snap_v2("orphan");
    orphan_s.depth = 2;
    orphan_s.parent_run_id = Some("missing".to_owned());
    let orphan = view_of(SubagentRunSnapshot::V2(Box::new(orphan_s)));

    let mut wrong_s = snap_v2("wrong-owner");
    wrong_s.depth = 2;
    wrong_s.parent_run_id = Some("parent".to_owned());
    wrong_s.workspace_id = "workspace-other".to_owned();
    let wrong_owner = view_of(SubagentRunSnapshot::V2(Box::new(wrong_s)));

    let legacy = view_of(SubagentRunSnapshot::V1(Box::new(SubagentRunSnapshotV1 {
        version: 1,
        run_id: "legacy".to_owned(),
        group_id: "group-root".to_owned(),
        generation_id: "generation-one".to_owned(),
        child_id: "child-legacy".to_owned(),
        chat_id: "chat-one".to_owned(),
        workspace_id: "workspace-one".to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: "legacy".to_owned(),
        task_preview: "Task legacy".to_owned(),
        state: SubagentRunState::Completed,
        activity: None,
        started_at: 1,
        updated_at: 2,
        finished_at: Some(2),
        model_id: "model-one".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 1,
        warnings: Vec::new(),
        milestones: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        projection_notices: None,
    })));

    let groups = build_subagent_tree(&[parent, child, orphan, wrong_owner, legacy]);
    let done_ids: Vec<&str> = groups.done.iter().map(|n| n.run.run_id.as_str()).collect();
    assert_eq!(done_ids, vec!["parent", "orphan", "wrong-owner", "legacy"]);
    let child_ids: Vec<&str> = groups.done[0].children.iter().map(|n| n.run.run_id.as_str()).collect();
    assert_eq!(child_ids, vec!["child"]);
    assert_eq!(groups.done[0].children[0].level, 2);
    assert_eq!(groups.done[0].children[0].parent_run_id.as_deref(), Some("parent"));
}

/// ts: a terminal root remains Active while any visible or hidden descendant is active
#[test]
fn a_terminal_root_remains_active_while_any_visible_or_hidden_descendant_is_active() {
    let parent = view_of(SubagentRunSnapshot::V2(Box::new(snap_v2("parent"))));
    let mut active_child = snap_v2("active-child");
    active_child.group_id = "parent:nested-1".to_owned();
    active_child.depth = 2;
    active_child.parent_run_id = Some("parent".to_owned());
    active_child.state = SubagentRunStateV2::Running;
    active_child.finished_at = None;
    let groups = build_subagent_tree(&[parent, view_of(SubagentRunSnapshot::V2(Box::new(active_child)))]);
    let root = &groups.active[0];
    assert_eq!(root.run.run_id, "parent");
    assert!(root.branch_active);
    assert_eq!(root.active_descendant_count, 1);
    assert!(subagent_tree_is_expanded(root, &BTreeMap::new()));
    assert!(!subagent_tree_is_expanded(root, &exp(&[("parent", false)])));
    let visible: Vec<&str> = visible_subagent_tree_nodes(&groups, &exp(&[("parent", false)]))
        .iter()
        .map(|n| n.run.run_id.as_str())
        .collect();
    assert_eq!(visible, vec!["parent"]);
}

/// ts: keyboard navigation follows stable visible preorder and semantic branch rules
#[test]
fn keyboard_navigation_follows_stable_visible_preorder_and_semantic_branch_rules() {
    let parent = view_of(SubagentRunSnapshot::V2(Box::new(snap_v2("parent"))));
    let mut child_a = snap_v2("child-a");
    child_a.depth = 2;
    child_a.parent_run_id = Some("parent".to_owned());
    let mut child_b = snap_v2("child-b");
    child_b.depth = 2;
    child_b.parent_run_id = Some("parent".to_owned());
    let sibling = view_of(SubagentRunSnapshot::V2(Box::new(snap_v2("sibling"))));

    let groups = build_subagent_tree(&[
        parent,
        view_of(SubagentRunSnapshot::V2(Box::new(child_a))),
        view_of(SubagentRunSnapshot::V2(Box::new(child_b))),
        sibling,
    ]);
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", false)]), "parent", "ArrowRight"),
        SubagentTreeKeyResult { focus_run_id: Some("parent".to_owned()), expansion: exp(&[("parent", true)]) }
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "parent", "ArrowRight").focus_run_id.as_deref(),
        Some("child-a")
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "child-a", "ArrowLeft").focus_run_id.as_deref(),
        Some("parent")
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "child-b", "ArrowDown").focus_run_id.as_deref(),
        Some("sibling")
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "sibling", "Home").focus_run_id.as_deref(),
        Some("parent")
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "parent", "End").focus_run_id.as_deref(),
        Some("sibling")
    );
    assert_eq!(
        subagent_tree_key_result(&groups, &exp(&[("parent", true)]), "parent", "ArrowLeft"),
        SubagentTreeKeyResult { focus_run_id: Some("parent".to_owned()), expansion: exp(&[("parent", false)]) }
    );
}

/// ts: buildSubagentWorkflowTrees groups WorkflowNode -> LaneNode[] -> StageNode[] while preserving standalone runs
#[test]
fn build_subagent_workflow_trees_groups_workflow_lane_stage_while_preserving_standalone_runs() {
    let standalone = view_of(SubagentRunSnapshot::V2(Box::new(snap_v2("standalone-1"))));

    let mut s0 = snap_v2("wf-api-0");
    s0.role = SubagentRole::Implementer;
    s0.label = "Build API".to_owned();
    s0.workflow = Some(SubagentWorkflowMetaV1 {
        workflow_id: "wf-release".to_owned(),
        workflow_label: Some("Release Pipeline".to_owned()),
        lane_id: "lane-api".to_owned(),
        lane_label: Some("API Lane".to_owned()),
        lane_index: 0,
        stage_key: "implement".to_owned(),
        stage_index: 0,
        stage_count: 3,
        lane_status: SubagentWorkflowLaneStatus::Completed,
        blocked_by_stage_key: None,
        skip_reason: None,
        isolation: Some(SubagentWorkflowIsolation::LaneWorktree),
    });
    let mut s1 = snap_v2("wf-api-1");
    s1.role = SubagentRole::Reviewer;
    s1.label = "Review API".to_owned();
    s1.workflow = Some(SubagentWorkflowMetaV1 {
        workflow_id: "wf-release".to_owned(),
        workflow_label: Some("Release Pipeline".to_owned()),
        lane_id: "lane-api".to_owned(),
        lane_label: Some("API Lane".to_owned()),
        lane_index: 0,
        stage_key: "review".to_owned(),
        stage_index: 1,
        stage_count: 3,
        lane_status: SubagentWorkflowLaneStatus::Blocked,
        blocked_by_stage_key: Some("review".to_owned()),
        skip_reason: Some("Blocking issue found".to_owned()),
        isolation: Some(SubagentWorkflowIsolation::LaneWorktree),
    });
    let mut s2 = snap_v2("wf-api-2");
    s2.role = SubagentRole::Implementer;
    s2.label = "Fix API".to_owned();
    s2.state = SubagentRunStateV2::Stopped;
    s2.workflow = Some(SubagentWorkflowMetaV1 {
        workflow_id: "wf-release".to_owned(),
        workflow_label: Some("Release Pipeline".to_owned()),
        lane_id: "lane-api".to_owned(),
        lane_label: Some("API Lane".to_owned()),
        lane_index: 0,
        stage_key: "fix".to_owned(),
        stage_index: 2,
        stage_count: 3,
        lane_status: SubagentWorkflowLaneStatus::Skipped,
        blocked_by_stage_key: Some("review".to_owned()),
        skip_reason: Some("Blocking issue found".to_owned()),
        isolation: Some(SubagentWorkflowIsolation::LaneWorktree),
    });
    let mut ui0 = snap_v2("wf-ui-0");
    ui0.role = SubagentRole::Scout;
    ui0.label = "Audit UI".to_owned();
    ui0.state = SubagentRunStateV2::Running;
    ui0.finished_at = None;
    ui0.workflow = Some(SubagentWorkflowMetaV1 {
        workflow_id: "wf-release".to_owned(),
        workflow_label: Some("Release Pipeline".to_owned()),
        lane_id: "lane-ui".to_owned(),
        lane_label: Some("UI Lane".to_owned()),
        lane_index: 1,
        stage_key: "audit".to_owned(),
        stage_index: 0,
        stage_count: 1,
        lane_status: SubagentWorkflowLaneStatus::Running,
        blocked_by_stage_key: None,
        skip_reason: None,
        isolation: Some(SubagentWorkflowIsolation::Shared),
    });

    let partitioned = build_subagent_workflow_trees(&[
        view_of(SubagentRunSnapshot::V2(Box::new(s2))),
        standalone,
        view_of(SubagentRunSnapshot::V2(Box::new(ui0))),
        view_of(SubagentRunSnapshot::V2(Box::new(s0))),
        view_of(SubagentRunSnapshot::V2(Box::new(s1))),
    ]);
    let standalone_ids: Vec<&str> = partitioned.standalone_runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(standalone_ids, vec!["standalone-1"]);
    assert_eq!(partitioned.workflows.len(), 1);
    let wf = &partitioned.workflows[0];
    assert_eq!(wf.workflow_id, "wf-release");
    assert_eq!(wf.label, "Release Pipeline");
    assert!(wf.active);
    assert_eq!(wf.blocked_lanes, 1);
    assert_eq!(wf.total_stages, 4);
    assert_eq!(wf.completed_stages, 1);
    let lane_ids: Vec<&str> = wf.lanes.iter().map(|l| l.lane_id.as_str()).collect();
    assert_eq!(lane_ids, vec!["lane-api", "lane-ui"]);

    let lane_api = &wf.lanes[0];
    assert_eq!(lane_api.status, SubagentWorkflowLaneStatus::Blocked);
    assert_eq!(lane_api.current_stage_number, 2);
    assert_eq!(lane_api.stage_count, 3);
    assert_eq!(lane_api.blocked_by_stage_key.as_deref(), Some("review"));
    let stage_keys: Vec<&str> = lane_api.stages.iter().map(|s| s.stage_key.as_str()).collect();
    assert_eq!(stage_keys, vec!["implement", "review", "fix"]);
    assert_eq!(lane_api.stages[2].status, SubagentWorkflowLaneStatus::Skipped);

    let lane_ui = &wf.lanes[1];
    assert_eq!(lane_ui.status, SubagentWorkflowLaneStatus::Running);
    assert_eq!(lane_ui.current_stage_number, 1);
    let _ = SubagentViewState::Running;
}
