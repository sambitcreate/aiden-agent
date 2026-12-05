import { isSubagentRunViewStateActive, type SubagentRunView } from "./subagent-view-state";
import type {
  SubagentWorkflowIsolation,
  SubagentWorkflowLaneStatus,
} from "../shared/subagent-runs";

export interface SubagentWorkflowStageNode {
  readonly stageKey: string;
  readonly stageIndex: number;
  readonly stageCount: number;
  readonly status: SubagentWorkflowLaneStatus;
  readonly blockedByStageKey?: string;
  readonly skipReason?: string;
  readonly run: SubagentRunView;
}

export interface SubagentWorkflowLaneNode {
  readonly workflowId: string;
  readonly laneId: string;
  readonly laneIndex: number;
  readonly label: string;
  readonly stageCount: number;
  readonly currentStageNumber: number;
  readonly completedStages: number;
  readonly status: SubagentWorkflowLaneStatus;
  readonly isolation: SubagentWorkflowIsolation;
  readonly blockedByStageKey?: string;
  readonly skipReason?: string;
  readonly stages: SubagentWorkflowStageNode[];
}

export interface SubagentWorkflowTreeNode {
  readonly workflowId: string;
  readonly label: string;
  readonly active: boolean;
  readonly canResumeWorkflow: boolean;
  readonly totalStages: number;
  readonly completedStages: number;
  readonly blockedLanes: number;
  readonly failedLanes: number;
  readonly completedLanes: number;
  readonly lanes: SubagentWorkflowLaneNode[];
}

export interface SubagentWorkflowPartition {
  readonly workflows: SubagentWorkflowTreeNode[];
  readonly standaloneRuns: SubagentRunView[];
}

/**
 * Group V2 workflow stage snapshots into `WorkflowNode -> LaneNode[] -> StageNode[]`
 * while keeping all non-workflow depth-1 and depth-2 runs untouched in `standaloneRuns`.
 */
export function buildSubagentWorkflowTrees(
  runs: readonly SubagentRunView[],
): SubagentWorkflowPartition {
  const standaloneRuns: SubagentRunView[] = [];
  const byWorkflow = new Map<
    string,
    {
      label?: string;
      firstOrder: number;
      lanes: Map<
        string,
        {
          laneId: string;
          laneIndex: number;
          label?: string;
          stageCount: number;
          isolation: SubagentWorkflowIsolation;
          stages: SubagentWorkflowStageNode[];
        }
      >;
    }
  >();

  runs.forEach((run, order) => {
    const snapshot = run.snapshot;
    if (snapshot?.version !== 2 || !snapshot.workflow) {
      standaloneRuns.push(run);
      return;
    }
    const wf = snapshot.workflow;
    let workflowEntry = byWorkflow.get(wf.workflowId);
    if (!workflowEntry) {
      workflowEntry = {
        label: wf.workflowLabel,
        firstOrder: order,
        lanes: new Map(),
      };
      byWorkflow.set(wf.workflowId, workflowEntry);
    } else if (!workflowEntry.label && wf.workflowLabel) {
      workflowEntry.label = wf.workflowLabel;
    }

    let laneEntry = workflowEntry.lanes.get(wf.laneId);
    if (!laneEntry) {
      laneEntry = {
        laneId: wf.laneId,
        laneIndex: wf.laneIndex,
        label: wf.laneLabel,
        stageCount: wf.stageCount,
        isolation: wf.isolation ?? "shared",
        stages: [],
      };
      workflowEntry.lanes.set(wf.laneId, laneEntry);
    } else {
      if (!laneEntry.label && wf.laneLabel) laneEntry.label = wf.laneLabel;
      laneEntry.stageCount = Math.max(laneEntry.stageCount, wf.stageCount);
      if (wf.isolation === "lane-worktree") laneEntry.isolation = "lane-worktree";
    }

    laneEntry.stages.push({
      stageKey: wf.stageKey,
      stageIndex: wf.stageIndex,
      stageCount: wf.stageCount,
      status: wf.laneStatus,
      ...(wf.blockedByStageKey !== undefined ? { blockedByStageKey: wf.blockedByStageKey } : {}),
      ...(wf.skipReason !== undefined ? { skipReason: wf.skipReason } : {}),
      run,
    });
  });

  const workflows: SubagentWorkflowTreeNode[] = [...byWorkflow.entries()]
    .sort(([, left], [, right]) => left.firstOrder - right.firstOrder)
    .map(([workflowId, entry]) => {
      const lanes: SubagentWorkflowLaneNode[] = [...entry.lanes.values()]
        .sort(
          (left, right) =>
            left.laneIndex - right.laneIndex || left.laneId.localeCompare(right.laneId),
        )
        .map((lane) => {
          const stages = [...lane.stages].sort(
            (left, right) =>
              left.stageIndex - right.stageIndex || left.stageKey.localeCompare(right.stageKey),
          );
          const hasRunning = stages.some(
            (stage) => stage.status === "running" || isSubagentRunViewStateActive(stage.run.state),
          );
          const blockedStage = stages.find((stage) => stage.status === "blocked");
          const failedStage = stages.find((stage) => stage.status === "failed");
          const skippedStage = stages.find((stage) => stage.status === "skipped");
          const allSkipped =
            stages.length > 0 && stages.every((stage) => stage.status === "skipped");
          const status: SubagentWorkflowLaneStatus = hasRunning
            ? "running"
            : blockedStage
              ? "blocked"
              : failedStage
                ? "failed"
                : allSkipped
                  ? "skipped"
                  : "completed";
          const completedStages = stages.filter((stage) => stage.status === "completed").length;
          const activeStage = stages.find(
            (stage) => stage.status === "running" || isSubagentRunViewStateActive(stage.run.state),
          );
          const currentStageIndex = activeStage
            ? activeStage.stageIndex
            : blockedStage
              ? blockedStage.stageIndex
              : failedStage
                ? failedStage.stageIndex
                : Math.max(0, stages.filter((stage) => stage.status !== "skipped").length - 1);
          const currentStageNumber = Math.min(lane.stageCount, currentStageIndex + 1);
          const blockedByStageKey =
            blockedStage?.blockedByStageKey ??
            failedStage?.blockedByStageKey ??
            skippedStage?.blockedByStageKey;
          const skipReason =
            blockedStage?.skipReason ?? failedStage?.skipReason ?? skippedStage?.skipReason;
          return {
            workflowId,
            laneId: lane.laneId,
            laneIndex: lane.laneIndex,
            label: lane.label ?? lane.laneId,
            stageCount: lane.stageCount,
            currentStageNumber,
            completedStages,
            status,
            isolation: lane.isolation,
            ...(blockedByStageKey !== undefined ? { blockedByStageKey } : {}),
            ...(skipReason !== undefined ? { skipReason } : {}),
            stages,
          };
        });

      const active = lanes.some((lane) => lane.status === "running");
      const canResumeWorkflow =
        !active &&
        lanes.some((lane) =>
          lane.stages.some(
            (stage) =>
              stage.run.snapshot?.version === 2 && stage.run.snapshot.canResumeWorkflow === true,
          ),
        );
      const totalStages = lanes.reduce((sum, lane) => sum + lane.stageCount, 0);
      const completedStages = lanes.reduce((sum, lane) => sum + lane.completedStages, 0);
      const blockedLanes = lanes.filter((lane) => lane.status === "blocked").length;
      const failedLanes = lanes.filter((lane) => lane.status === "failed").length;
      const completedLanes = lanes.filter((lane) => lane.status === "completed").length;

      return {
        workflowId,
        label: entry.label ?? "Pipeline",
        active,
        canResumeWorkflow,
        totalStages,
        completedStages,
        blockedLanes,
        failedLanes,
        completedLanes,
        lanes,
      };
    });

  return { workflows, standaloneRuns };
}

export interface SubagentTreeNode {
  run: SubagentRunView;
  parentRunId?: string;
  children: SubagentTreeNode[];
  level: number;
  position: number;
  setSize: number;
  branchActive: boolean;
  descendantCount: number;
  activeDescendantCount: number;
}

export interface SubagentTreeGroups {
  active: SubagentTreeNode[];
  done: SubagentTreeNode[];
}

function canAttach(parent: SubagentRunView | undefined, child: SubagentRunView): boolean {
  const parentSnapshot = parent?.snapshot;
  const childSnapshot = child.snapshot;
  return Boolean(
    parent &&
    parentSnapshot?.version === 2 &&
    parentSnapshot.depth === 1 &&
    childSnapshot?.version === 2 &&
    childSnapshot.depth === 2 &&
    childSnapshot.parentRunId === parent.runId &&
    childSnapshot.chatId === parentSnapshot.chatId &&
    childSnapshot.workspaceId === parentSnapshot.workspaceId &&
    childSnapshot.generationId === parentSnapshot.generationId,
  );
}

/**
 * Reconstruct only lineage proven by strict V2 snapshots. Legacy, orphaned,
 * owner-mismatched and otherwise corrupt-looking records remain visible roots.
 */
export function buildSubagentTree(runs: readonly SubagentRunView[]): SubagentTreeGroups {
  const byId = new Map(runs.map((run) => [run.runId, run]));
  const childrenByParent = new Map<string, SubagentRunView[]>();
  const attached = new Set<string>();
  for (const run of runs) {
    const snapshot = run.snapshot;
    if (snapshot?.version !== 2 || snapshot.depth !== 2 || !snapshot.parentRunId) continue;
    const parent = byId.get(snapshot.parentRunId);
    if (!canAttach(parent, run)) continue;
    const siblings = childrenByParent.get(parent!.runId) ?? [];
    siblings.push(run);
    childrenByParent.set(parent!.runId, siblings);
    attached.add(run.runId);
  }

  const roots = runs.filter((run) => !attached.has(run.runId));
  const nodes = roots.map((run): SubagentTreeNode => {
    const childRuns = childrenByParent.get(run.runId) ?? [];
    const children = childRuns.map(
      (child, index): SubagentTreeNode => ({
        run: child,
        parentRunId: run.runId,
        children: [],
        level: 2,
        position: index + 1,
        setSize: childRuns.length,
        branchActive: isSubagentRunViewStateActive(child.state),
        descendantCount: 0,
        activeDescendantCount: 0,
      }),
    );
    const activeDescendantCount = children.filter(({ branchActive }) => branchActive).length;
    return {
      run,
      children,
      level: 1,
      position: 0,
      setSize: 0,
      branchActive: isSubagentRunViewStateActive(run.state) || activeDescendantCount > 0,
      descendantCount: children.length,
      activeDescendantCount,
    };
  });
  const active = nodes.filter(({ branchActive }) => branchActive);
  const done = nodes.filter(({ branchActive }) => !branchActive);
  for (const group of [active, done]) {
    group.forEach((node, index) => {
      node.position = index + 1;
      node.setSize = group.length;
    });
  }
  return { active, done };
}

export function subagentTreeIsExpanded(
  node: SubagentTreeNode,
  expansion: Readonly<Record<string, boolean>>,
): boolean {
  return node.children.length > 0 && (expansion[node.run.runId] ?? node.branchActive);
}

export function visibleSubagentTreeNodes(
  groups: SubagentTreeGroups,
  expansion: Readonly<Record<string, boolean>>,
): SubagentTreeNode[] {
  const visible: SubagentTreeNode[] = [];
  for (const root of [...groups.active, ...groups.done]) {
    visible.push(root);
    if (subagentTreeIsExpanded(root, expansion)) visible.push(...root.children);
  }
  return visible;
}

export type SubagentTreeKey = "ArrowUp" | "ArrowDown" | "ArrowRight" | "ArrowLeft" | "Home" | "End";

export interface SubagentTreeKeyResult {
  focusRunId: string;
  expansion?: Readonly<Record<string, boolean>>;
}

export function subagentTreeKeyResult(
  groups: SubagentTreeGroups,
  expansion: Readonly<Record<string, boolean>>,
  focusedRunId: string,
  key: SubagentTreeKey,
): SubagentTreeKeyResult {
  const visible = visibleSubagentTreeNodes(groups, expansion);
  if (visible.length === 0) return { focusRunId: focusedRunId };
  const index = Math.max(
    0,
    visible.findIndex(({ run }) => run.runId === focusedRunId),
  );
  const current = visible[index]!;
  if (key === "Home") return { focusRunId: visible[0]!.run.runId };
  if (key === "End") return { focusRunId: visible[visible.length - 1]!.run.runId };
  if (key === "ArrowUp") {
    return { focusRunId: visible[Math.max(0, index - 1)]!.run.runId };
  }
  if (key === "ArrowDown") {
    return { focusRunId: visible[Math.min(visible.length - 1, index + 1)]!.run.runId };
  }
  if (key === "ArrowRight") {
    if (current.children.length === 0) return { focusRunId: current.run.runId };
    if (!subagentTreeIsExpanded(current, expansion)) {
      return {
        focusRunId: current.run.runId,
        expansion: { ...expansion, [current.run.runId]: true },
      };
    }
    return { focusRunId: current.children[0]!.run.runId };
  }
  if (current.children.length > 0 && subagentTreeIsExpanded(current, expansion)) {
    return {
      focusRunId: current.run.runId,
      expansion: { ...expansion, [current.run.runId]: false },
    };
  }
  return { focusRunId: current.parentRunId ?? current.run.runId };
}
