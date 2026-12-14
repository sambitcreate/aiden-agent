//! Subagent workflow tree, run hierarchy tree, and helper-chat pure state
//! (`renderer/lib/subagent-tree.ts`, `renderer/lib/subagent-helper-chat-state.ts`,
//! `renderer/lib/subagent-helper-chat-store.ts`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_subagents::wire::{SubagentRunSnapshot, SubagentWorkflowIsolation, SubagentWorkflowLaneStatus};

use crate::subagent_view::SubagentRunView;

// ── Workflow tree (WorkflowNode -> LaneNode[] -> StageNode[]) ──

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentWorkflowStageNode {
    pub stage_key: String,
    pub stage_index: u32,
    pub stage_count: u32,
    pub status: SubagentWorkflowLaneStatus,
    pub blocked_by_stage_key: Option<String>,
    pub skip_reason: Option<String>,
    pub run: SubagentRunView,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentWorkflowLaneNode {
    pub workflow_id: String,
    pub lane_id: String,
    pub lane_index: u32,
    pub label: String,
    pub stage_count: u32,
    pub current_stage_number: u32,
    pub completed_stages: usize,
    pub status: SubagentWorkflowLaneStatus,
    pub isolation: SubagentWorkflowIsolation,
    pub blocked_by_stage_key: Option<String>,
    pub skip_reason: Option<String>,
    pub stages: Vec<SubagentWorkflowStageNode>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentWorkflowTreeNode {
    pub workflow_id: String,
    pub label: String,
    pub active: bool,
    pub can_resume_workflow: bool,
    pub total_stages: u32,
    pub completed_stages: usize,
    pub blocked_lanes: usize,
    pub failed_lanes: usize,
    pub completed_lanes: usize,
    pub lanes: Vec<SubagentWorkflowLaneNode>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentWorkflowPartition {
    pub workflows: Vec<SubagentWorkflowTreeNode>,
    pub standalone_runs: Vec<SubagentRunView>,
}

/// Groups V2 workflow stage snapshots into `WorkflowNode -> LaneNode[] -> StageNode[]` while
/// leaving non-workflow runs in `standalone_runs` (`buildSubagentWorkflowTrees`).
pub fn build_subagent_workflow_trees(runs: &[SubagentRunView]) -> SubagentWorkflowPartition {
    struct LaneBuilder {
        lane_id: String,
        lane_index: u32,
        label: Option<String>,
        stage_count: u32,
        isolation: SubagentWorkflowIsolation,
        stages: Vec<SubagentWorkflowStageNode>,
    }
    struct WorkflowBuilder {
        label: Option<String>,
        first_order: usize,
        lanes: BTreeMap<String, LaneBuilder>,
    }

    let mut standalone_runs = Vec::new();
    let mut by_workflow: BTreeMap<String, WorkflowBuilder> = BTreeMap::new();

    for (order, run) in runs.iter().enumerate() {
        let Some(SubagentRunSnapshot::V2(v2)) = &run.snapshot else {
            standalone_runs.push(run.clone());
            continue;
        };
        let Some(wf) = &v2.workflow else {
            standalone_runs.push(run.clone());
            continue;
        };

        let wf_entry = by_workflow.entry(wf.workflow_id.clone()).or_insert_with(|| WorkflowBuilder {
            label: wf.workflow_label.clone(),
            first_order: order,
            lanes: BTreeMap::new(),
        });
        if wf_entry.label.is_none() && wf.workflow_label.is_some() {
            wf_entry.label = wf.workflow_label.clone();
        }

        let lane_entry = wf_entry.lanes.entry(wf.lane_id.clone()).or_insert_with(|| LaneBuilder {
            lane_id: wf.lane_id.clone(),
            lane_index: wf.lane_index,
            label: wf.lane_label.clone(),
            stage_count: wf.stage_count,
            isolation: wf.isolation.unwrap_or(SubagentWorkflowIsolation::Shared),
            stages: Vec::new(),
        });
        if lane_entry.label.is_none() && wf.lane_label.is_some() {
            lane_entry.label = wf.lane_label.clone();
        }
        lane_entry.stage_count = lane_entry.stage_count.max(wf.stage_count);
        if wf.isolation == Some(SubagentWorkflowIsolation::LaneWorktree) {
            lane_entry.isolation = SubagentWorkflowIsolation::LaneWorktree;
        }

        lane_entry.stages.push(SubagentWorkflowStageNode {
            stage_key: wf.stage_key.clone(),
            stage_index: wf.stage_index,
            stage_count: wf.stage_count,
            status: wf.lane_status,
            blocked_by_stage_key: wf.blocked_by_stage_key.clone(),
            skip_reason: wf.skip_reason.clone(),
            run: run.clone(),
        });
    }

    let mut ordered_workflows: Vec<(String, WorkflowBuilder)> = by_workflow.into_iter().collect();
    ordered_workflows.sort_by_key(|(_, b)| b.first_order);

    let workflows = ordered_workflows
        .into_iter()
        .map(|(workflow_id, entry)| {
            let mut ordered_lanes: Vec<LaneBuilder> = entry.lanes.into_values().collect();
            ordered_lanes.sort_by(|a, b| a.lane_index.cmp(&b.lane_index).then_with(|| a.lane_id.cmp(&b.lane_id)));

            let lanes: Vec<SubagentWorkflowLaneNode> = ordered_lanes
                .into_iter()
                .map(|mut lane| {
                    lane.stages
                        .sort_by(|a, b| a.stage_index.cmp(&b.stage_index).then_with(|| a.stage_key.cmp(&b.stage_key)));
                    let has_running = lane
                        .stages
                        .iter()
                        .any(|s| s.status == SubagentWorkflowLaneStatus::Running || s.run.state.is_active());
                    let blocked_stage = lane.stages.iter().find(|s| s.status == SubagentWorkflowLaneStatus::Blocked);
                    let failed_stage = lane.stages.iter().find(|s| s.status == SubagentWorkflowLaneStatus::Failed);
                    let skipped_stage = lane.stages.iter().find(|s| s.status == SubagentWorkflowLaneStatus::Skipped);
                    let all_skipped = !lane.stages.is_empty()
                        && lane.stages.iter().all(|s| s.status == SubagentWorkflowLaneStatus::Skipped);
                    let status = if has_running {
                        SubagentWorkflowLaneStatus::Running
                    } else if blocked_stage.is_some() {
                        SubagentWorkflowLaneStatus::Blocked
                    } else if failed_stage.is_some() {
                        SubagentWorkflowLaneStatus::Failed
                    } else if all_skipped {
                        SubagentWorkflowLaneStatus::Skipped
                    } else {
                        SubagentWorkflowLaneStatus::Completed
                    };
                    let completed_stages =
                        lane.stages.iter().filter(|s| s.status == SubagentWorkflowLaneStatus::Completed).count();
                    let active_stage = lane
                        .stages
                        .iter()
                        .find(|s| s.status == SubagentWorkflowLaneStatus::Running || s.run.state.is_active());
                    let current_stage_index = if let Some(s) = active_stage {
                        s.stage_index
                    } else if let Some(s) = blocked_stage {
                        s.stage_index
                    } else if let Some(s) = failed_stage {
                        s.stage_index
                    } else {
                        let non_skipped =
                            lane.stages.iter().filter(|s| s.status != SubagentWorkflowLaneStatus::Skipped).count();
                        non_skipped.saturating_sub(1) as u32
                    };
                    let current_stage_number = lane.stage_count.min(current_stage_index + 1);
                    let blocked_by_stage_key = blocked_stage
                        .and_then(|s| s.blocked_by_stage_key.clone())
                        .or_else(|| failed_stage.and_then(|s| s.blocked_by_stage_key.clone()))
                        .or_else(|| skipped_stage.and_then(|s| s.blocked_by_stage_key.clone()));
                    let skip_reason = blocked_stage
                        .and_then(|s| s.skip_reason.clone())
                        .or_else(|| failed_stage.and_then(|s| s.skip_reason.clone()))
                        .or_else(|| skipped_stage.and_then(|s| s.skip_reason.clone()));
                    SubagentWorkflowLaneNode {
                        workflow_id: workflow_id.clone(),
                        lane_id: lane.lane_id.clone(),
                        lane_index: lane.lane_index,
                        label: lane.label.unwrap_or(lane.lane_id),
                        stage_count: lane.stage_count,
                        current_stage_number,
                        completed_stages,
                        status,
                        isolation: lane.isolation,
                        blocked_by_stage_key,
                        skip_reason,
                        stages: lane.stages,
                    }
                })
                .collect();

            let active = lanes.iter().any(|l| l.status == SubagentWorkflowLaneStatus::Running);
            let total_stages = lanes.iter().map(|l| l.stage_count).sum();
            let completed_stages = lanes.iter().map(|l| l.completed_stages).sum();
            let blocked_lanes = lanes.iter().filter(|l| l.status == SubagentWorkflowLaneStatus::Blocked).count();
            let failed_lanes = lanes.iter().filter(|l| l.status == SubagentWorkflowLaneStatus::Failed).count();
            let completed_lanes = lanes.iter().filter(|l| l.status == SubagentWorkflowLaneStatus::Completed).count();

            // `!active && lanes.some(lane => lane.stages.some(stage => V2 snapshot canResumeWorkflow === true))`.
            let can_resume_workflow = !active
                && lanes.iter().any(|lane| {
                    lane.stages.iter().any(|stage| {
                        matches!(&stage.run.snapshot, Some(SubagentRunSnapshot::V2(v2)) if v2.can_resume_workflow == Some(true))
                    })
                });

            SubagentWorkflowTreeNode {
                workflow_id,
                label: entry.label.unwrap_or_else(|| "Pipeline".to_owned()),
                active,
                can_resume_workflow,
                total_stages,
                completed_stages,
                blocked_lanes,
                failed_lanes,
                completed_lanes,
                lanes,
            }
        })
        .collect();

    SubagentWorkflowPartition { workflows, standalone_runs }
}

// ── Run hierarchy tree (depth 1 -> depth 2) ──

#[derive(Debug, Clone, PartialEq)]
pub struct SubagentTreeNode {
    pub run: SubagentRunView,
    pub parent_run_id: Option<String>,
    pub children: Vec<SubagentTreeNode>,
    pub level: u32,
    /// `position`: 1-based place among its siblings (`aria-posinset`).
    pub position: usize,
    /// `setSize`: how many siblings it has (`aria-setsize`).
    pub set_size: usize,
    pub branch_active: bool,
    pub descendant_count: usize,
    pub active_descendant_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubagentTreeGroups {
    pub active: Vec<SubagentTreeNode>,
    pub done: Vec<SubagentTreeNode>,
}

fn can_attach(parent: &SubagentRunView, child: &SubagentRunView) -> bool {
    let (Some(SubagentRunSnapshot::V2(p)), Some(SubagentRunSnapshot::V2(c))) = (&parent.snapshot, &child.snapshot)
    else {
        return false;
    };
    p.depth == 1
        && c.depth == 2
        && c.parent_run_id.as_deref() == Some(parent.run_id.as_str())
        && c.chat_id == p.chat_id
        && c.workspace_id == p.workspace_id
        && c.generation_id == p.generation_id
}

pub fn build_subagent_tree(runs: &[SubagentRunView]) -> SubagentTreeGroups {
    let by_id: BTreeMap<&str, &SubagentRunView> = runs.iter().map(|r| (r.run_id.as_str(), r)).collect();
    let mut children_by_parent: BTreeMap<String, Vec<SubagentRunView>> = BTreeMap::new();
    let mut attached: BTreeSet<String> = BTreeSet::new();

    for run in runs {
        if let Some(SubagentRunSnapshot::V2(c)) = &run.snapshot
            && let Some(pid) = &c.parent_run_id
            && let Some(parent) = by_id.get(pid.as_str())
            && can_attach(parent, run)
        {
            children_by_parent.entry(pid.clone()).or_default().push(run.clone());
            attached.insert(run.run_id.clone());
        }
    }

    let mut groups = SubagentTreeGroups::default();
    for run in runs {
        if attached.contains(&run.run_id) {
            continue;
        }
        let child_runs = children_by_parent.remove(&run.run_id).unwrap_or_default();
        let active_descendant_count = child_runs.iter().filter(|c| c.state.is_active()).count();
        let descendant_count = child_runs.len();
        let branch_active = run.state.is_active() || active_descendant_count > 0;
        let set_size = child_runs.len();
        let children: Vec<SubagentTreeNode> = child_runs
            .into_iter()
            .enumerate()
            .map(|(index, child)| SubagentTreeNode {
                branch_active: child.state.is_active(),
                run: child,
                parent_run_id: Some(run.run_id.clone()),
                children: Vec::new(),
                level: 2,
                position: index + 1,
                set_size,
                descendant_count: 0,
                active_descendant_count: 0,
            })
            .collect();
        let node = SubagentTreeNode {
            run: run.clone(),
            parent_run_id: None,
            children,
            level: 1,
            position: 0,
            set_size: 0,
            branch_active,
            descendant_count,
            active_descendant_count,
        };
        if branch_active {
            groups.active.push(node);
        } else {
            groups.done.push(node);
        }
    }
    for group in [&mut groups.active, &mut groups.done] {
        let size = group.len();
        for (index, node) in group.iter_mut().enumerate() {
            node.position = index + 1;
            node.set_size = size;
        }
    }
    groups
}

/// Whether `node` is expanded given explicit overrides (default: expanded while its branch is active).
pub fn subagent_tree_is_expanded(node: &SubagentTreeNode, expansion: &BTreeMap<String, bool>) -> bool {
    if node.children.is_empty() {
        return false;
    }
    expansion.get(&node.run.run_id).copied().unwrap_or(node.branch_active)
}

/// Preorder list of visible tree nodes across Active then Done groups.
pub fn visible_subagent_tree_nodes<'a>(
    groups: &'a SubagentTreeGroups,
    expansion: &BTreeMap<String, bool>,
) -> Vec<&'a SubagentTreeNode> {
    let mut out = Vec::new();
    for root in groups.active.iter().chain(groups.done.iter()) {
        out.push(root);
        if subagent_tree_is_expanded(root, expansion) {
            for child in &root.children {
                out.push(child);
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTreeKeyResult {
    pub focus_run_id: Option<String>,
    pub expansion: BTreeMap<String, bool>,
}

/// Keyboard navigation over the subagent tree (`subagentTreeKeyResult`).
pub fn subagent_tree_key_result(
    groups: &SubagentTreeGroups,
    expansion: &BTreeMap<String, bool>,
    current_run_id: &str,
    key: &str,
) -> SubagentTreeKeyResult {
    let visible = visible_subagent_tree_nodes(groups, expansion);
    let mut next_exp = expansion.clone();
    let Some(idx) = visible.iter().position(|n| n.run.run_id == current_run_id) else {
        return SubagentTreeKeyResult { focus_run_id: None, expansion: next_exp };
    };
    let node = visible[idx];
    let focus = match key {
        "ArrowDown" => visible.get(idx + 1).map(|n| n.run.run_id.clone()).or_else(|| Some(current_run_id.to_owned())),
        "ArrowUp" => idx
            .checked_sub(1)
            .and_then(|i| visible.get(i))
            .map(|n| n.run.run_id.clone())
            .or_else(|| Some(current_run_id.to_owned())),
        "Home" => visible.first().map(|n| n.run.run_id.clone()),
        "End" => visible.last().map(|n| n.run.run_id.clone()),
        "ArrowRight" => {
            if !node.children.is_empty() {
                if !subagent_tree_is_expanded(node, &next_exp) {
                    next_exp.insert(node.run.run_id.clone(), true);
                    Some(node.run.run_id.clone())
                } else {
                    node.children.first().map(|c| c.run.run_id.clone())
                }
            } else {
                Some(current_run_id.to_owned())
            }
        }
        "ArrowLeft" => {
            if !node.children.is_empty() && subagent_tree_is_expanded(node, &next_exp) {
                next_exp.insert(node.run.run_id.clone(), false);
                Some(node.run.run_id.clone())
            } else if let Some(pid) = &node.parent_run_id {
                Some(pid.clone())
            } else {
                Some(current_run_id.to_owned())
            }
        }
        _ => Some(current_run_id.to_owned()),
    };
    SubagentTreeKeyResult { focus_run_id: focus, expansion: next_exp }
}

// ── Helper chat state & store ──

// Helper chat state and store live in `crate::subagent_helper_chat` (1:1 with
// `subagent-helper-chat-state.ts` / `subagent-helper-chat-store.ts`).
pub use crate::subagent_helper_chat::{
    MainChatWaitingKind, SubagentHelperChatStore, SubagentHelperProblem, SubagentHelperTone, SubagentHelperWorkSummary,
    subagent_helper_tone, subagent_helper_work_summary,
};
