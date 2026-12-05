import * as React from "react";
import { ChevronRight, CircleGauge } from "lucide-react";
import {
  buildSubagentTree,
  buildSubagentWorkflowTrees,
  subagentTreeIsExpanded,
  subagentTreeKeyResult,
  visibleSubagentTreeNodes,
  type SubagentTreeGroups,
  type SubagentTreeKey,
  type SubagentTreeNode,
  type SubagentWorkflowLaneNode,
  type SubagentWorkflowTreeNode,
} from "../lib/subagent-tree";
import type { SubagentWorkflowLaneStatus } from "../shared/subagent-runs";
import { cn } from "../lib/ui-utils";
import type { SubagentContextUsageByRunId } from "../lib/subagent-context-usage-store";
import {
  subagentContextIsApproachingLimit,
  subagentContextUsageLabels,
} from "../shared/subagent-context-usage";
import {
  splitSubagentRunViews,
  type SubagentRunPresentation,
  type SubagentRunView,
  type SubagentRunViewState,
} from "../lib/subagent-view-state";
import { subagentPendingQuestion, subagentRunUsageTotalTokens } from "../shared/subagent-runs";
import { subagentModelDisplay } from "../lib/subagent-panel-state";
import { formatSubagentUsageSummaryLine } from "../lib/subagent-usage-format";
import { SubagentMark, subagentStateLabel } from "./subagent-chips";
import { Button, Text } from "./ui";

export interface SubagentRunGroups {
  active: SubagentRunView[];
  done: SubagentRunView[];
}

export function groupSubagentRuns(runs: readonly SubagentRunView[]): SubagentRunGroups {
  return splitSubagentRunViews(runs);
}

function stateTone(state: SubagentRunViewState): string {
  if (state === "failed") return "text-red";
  if (state === "timed_out" || state === "needs_attention") return "text-support-warning";
  return "text-tertiary";
}

const NAVIGATION_KEYS = new Set<SubagentTreeKey>([
  "ArrowUp",
  "ArrowDown",
  "ArrowRight",
  "ArrowLeft",
  "Home",
  "End",
]);

function RosterNode({
  node,
  expansion,
  focusedRunId,
  selectedRunId,
  onToggle,
  onFocusRun,
  onSelect,
  onKeyDown,
  presentationByRunId,
  contextUsageByRunId,
}: {
  node: SubagentTreeNode;
  expansion: Readonly<Record<string, boolean>>;
  focusedRunId: string | null;
  selectedRunId: string | null;
  onToggle: (runId: string, expanded: boolean) => void;
  onFocusRun: (runId: string) => void;
  onSelect: (runId: string, trigger: HTMLButtonElement) => void;
  onKeyDown: (event: React.KeyboardEvent<HTMLButtonElement>, runId: string) => void;
  presentationByRunId?: ReadonlyMap<string, SubagentRunPresentation>;
  contextUsageByRunId?: SubagentContextUsageByRunId;
}) {
  const run = node.run;
  const expanded = subagentTreeIsExpanded(node, expansion);
  const selected = run.runId === selectedRunId;
  const presentation = presentationByRunId?.get(run.runId);
  const displayState = presentation?.label ?? subagentStateLabel(run.state);
  const contextUsage = contextUsageByRunId?.get(run.runId);
  const contextLabels = contextUsage ? subagentContextUsageLabels(contextUsage) : undefined;
  const pendingQuestion = subagentPendingQuestion({
    state: run.state,
    activity: run.snapshot?.activity,
  });
  const recordedModel =
    run.snapshot?.modelSelection !== undefined ? subagentModelDisplay(run.snapshot) : undefined;
  const recordedModelLine = recordedModel
    ? [recordedModel.model, recordedModel.effort].filter(Boolean).join(" · ")
    : undefined;
  const hiddenCount = expanded ? 0 : node.descendantCount;
  const activeDescendantLabel = node.activeDescendantCount
    ? `${node.activeDescendantCount} active descendant${node.activeDescendantCount === 1 ? "" : "s"}`
    : null;
  return (
    <div data-subagent-tree-node={run.runId}>
      <div
        className={cn("flex min-w-0 items-center", node.level === 2 && "pl-5")}
      >
        {node.children.length > 0 ? (
          <button
            type="button"
            tabIndex={-1}
            aria-label={`${expanded ? "Collapse" : "Expand"} ${run.label}`}
            onClick={() => onToggle(run.runId, !expanded)}
            className="ml-1 grid size-6 shrink-0 place-items-center rounded-control text-tertiary outline-none hover:bg-list-hover focus-visible:bg-list-selection motion-reduce:transition-none"
          >
            <ChevronRight
              aria-hidden="true"
              className={cn(
                "size-3.5 transition-transform duration-(--motion-duration) ease-standard motion-reduce:transition-none",
                expanded && "rotate-90",
              )}
            />
          </button>
        ) : (
          <span aria-hidden="true" className="ml-1 size-6 shrink-0" />
        )}
        <button
          type="button"
          role="treeitem"
          aria-level={node.level}
          aria-posinset={node.position}
          aria-setsize={node.setSize}
          aria-expanded={node.children.length > 0 ? expanded : undefined}
          data-subagent-treeitem={run.runId}
          data-subagent-run-id={run.runId}
          tabIndex={focusedRunId === run.runId ? 0 : -1}
          aria-selected={selected}
          data-subagent-presentation={presentation?.state}
          aria-label={`${run.label}, ${run.role}, ${displayState}${pendingQuestion ? `: ${pendingQuestion}` : ""}${activeDescendantLabel ? `, ${activeDescendantLabel}` : ""}${recordedModel ? `, ${recordedModel.spoken}` : ""}${contextLabels ? `, ${contextLabels.spoken}` : ""}${hiddenCount ? `, ${hiddenCount} hidden descendant${hiddenCount === 1 ? "" : "s"}` : ""}`}
          onFocus={() => onFocusRun(run.runId)}
          onKeyDown={(event) => onKeyDown(event, run.runId)}
          onClick={(event) => onSelect(run.runId, event.currentTarget)}
          className={cn(
            "mr-1 flex min-w-0 flex-1 items-center gap-2 rounded-control px-2 py-2 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-selection active:bg-list-selection motion-reduce:transition-none",
            selected && "bg-list-selection",
          )}
        >
          <SubagentMark role={run.role} state={run.state} activity={run.snapshot?.activity} />
          <span className="min-w-0 flex-1">
            <Text as="span" variant="small-strong" truncate className="block">
              {run.label}
            </Text>
            {pendingQuestion ? (
              <Text
                as="span"
                variant="small"
                color="secondary"
                truncate
                className="mt-0.5 block"
                title={pendingQuestion}
                data-subagent-pending-question="true"
              >
                {pendingQuestion}
              </Text>
            ) : (
              <Text as="span" variant="small" color="secondary" truncate className="mt-0.5 block">
                {run.snapshot?.taskPreview ??
                  (run.role === "unknown" ? "Saved subagent result" : run.role)}
              </Text>
            )}
            {recordedModel?.childSpecific ? (
              <Text
                as="span"
                variant="small"
                color="tertiary"
                truncate
                className="mt-0.5 block"
                title={recordedModelLine}
                data-subagent-model={run.runId}
              >
                {recordedModelLine}
              </Text>
            ) : null}
            {run.snapshot?.version === 2 &&
            run.snapshot.usage &&
            subagentRunUsageTotalTokens(run.snapshot.usage) > 0 ? (
              <Text
                as="span"
                variant="small"
                color="tertiary"
                truncate
                className="mt-0.5 block tabular-nums"
                data-subagent-usage={run.runId}
              >
                {formatSubagentUsageSummaryLine(run.snapshot.usage)}
              </Text>
            ) : null}
          </span>
          {contextUsage && contextLabels ? (
            <Text
              as="span"
              variant="small"
              color="tertiary"
              data-subagent-context-usage={run.runId}
              title={`Context window: ${contextLabels.amount} (${contextLabels.percent})`}
              className={cn(
                "flex shrink-0 items-center gap-1 tabular-nums",
                subagentContextIsApproachingLimit(contextUsage) && "text-support-warning",
              )}
            >
              <CircleGauge aria-hidden="true" className="size-3.5" />
              {contextLabels.percent}
            </Text>
          ) : null}
          {hiddenCount > 0 ? (
            <Text as="span" variant="small" color="tertiary" className="shrink-0">
              +{hiddenCount}
            </Text>
          ) : null}
          <Text
            as="span"
            variant="small"
            color="tertiary"
            className={cn(
              "max-w-36 shrink truncate",
              stateTone(run.state),
              presentation?.state === "stale_active" && "text-support-warning",
            )}
            title={activeDescendantLabel ? `${activeDescendantLabel} · ${displayState}` : displayState}
          >
            {activeDescendantLabel ? `${node.activeDescendantCount} active · ${displayState}` : displayState}
          </Text>
        </button>
      </div>
      {node.children.length > 0 && expanded ? (
        <div role="group" aria-label={`Children of ${run.label}`}>
          {node.children.map((child) => (
            <RosterNode
              key={child.run.runId}
              node={child}
              expansion={expansion}
              focusedRunId={focusedRunId}
              selectedRunId={selectedRunId}
              onToggle={onToggle}
              onFocusRun={onFocusRun}
              onSelect={onSelect}
              onKeyDown={onKeyDown}
              presentationByRunId={presentationByRunId}
              contextUsageByRunId={contextUsageByRunId}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

function RosterGroup({
  label,
  nodes,
  ...props
}: {
  label: "Active" | "Done";
  nodes: readonly SubagentTreeNode[];
  expansion: Readonly<Record<string, boolean>>;
  focusedRunId: string | null;
  selectedRunId: string | null;
  onToggle: (runId: string, expanded: boolean) => void;
  onFocusRun: (runId: string) => void;
  onSelect: (runId: string, trigger: HTMLButtonElement) => void;
  onKeyDown: (event: React.KeyboardEvent<HTMLButtonElement>, runId: string) => void;
  presentationByRunId?: ReadonlyMap<string, SubagentRunPresentation>;
  contextUsageByRunId?: SubagentContextUsageByRunId;
}) {
  if (nodes.length === 0) return null;
  return (
    <div role="group" aria-label={`${label} subagents`}>
      <Text as="div" variant="small-strong" color="tertiary" className="px-3 pb-1 pt-3">
        {label} · {nodes.length}
      </Text>
      {nodes.map((node) => (
        <RosterNode key={node.run.runId} node={node} {...props} />
      ))}
    </div>
  );
}

export interface SubagentRosterProps {
  runs: readonly SubagentRunView[];
  selectedRunId: string | null;
  onSelect: (runId: string, trigger: HTMLButtonElement) => void;
  onResumeWorkflow?: (workflowId: string) => Promise<void> | void;
  resumingWorkflowIds?: ReadonlySet<string>;
  presentationByRunId?: ReadonlyMap<string, SubagentRunPresentation>;
  /** Live context readings; supply only for runs that are still active. */
  contextUsageByRunId?: SubagentContextUsageByRunId;
  className?: string;
}

const WORKFLOW_LANE_STATUS_PILL: Record<
  SubagentWorkflowLaneStatus,
  { readonly label: string; readonly className: string }
> = {
  running: {
    label: "Running",
    className: "bg-surface-secondary text-secondary",
  },
  blocked: {
    label: "Blocked",
    className: "bg-support-warning-surface text-support-warning",
  },
  failed: {
    label: "Failed",
    className: "bg-support-danger-surface text-support-danger",
  },
  skipped: {
    label: "Skipped",
    className: "bg-surface-secondary text-tertiary",
  },
  completed: {
    label: "Done",
    className: "bg-support-positive-surface text-support-positive",
  },
};

function WorkflowLaneRow({
  lane,
  expanded,
  selectedRunId,
  onToggleLane,
  onSelect,
}: {
  lane: SubagentWorkflowLaneNode;
  expanded: boolean;
  selectedRunId: string | null;
  onToggleLane: () => void;
  onSelect: (runId: string, trigger: HTMLButtonElement) => void;
}) {
  const pill = WORKFLOW_LANE_STATUS_PILL[lane.status];
  return (
    <div
      data-subagent-workflow-lane={lane.laneId}
      data-subagent-workflow-lane-status={lane.status}
      className="rounded-control"
    >
      <button
        type="button"
        aria-expanded={expanded}
        onClick={onToggleLane}
        className="flex w-full min-w-0 items-center gap-2 rounded-control px-2 py-1.5 text-left outline-none transition-colors duration-150 ease-out hover:bg-list-hover focus-visible:bg-list-selection motion-reduce:transition-none"
      >
        <ChevronRight
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 text-tertiary transition-transform duration-150 ease-out motion-reduce:transition-none",
            expanded && "rotate-90",
          )}
        />
        <span className="min-w-0 flex-1">
          <Text as="span" variant="small-strong" truncate className="block">
            {lane.label}
          </Text>
          {lane.blockedByStageKey ? (
            <Text as="span" variant="small" color="tertiary" truncate className="block">
              Blocked at {lane.blockedByStageKey}
            </Text>
          ) : null}
        </span>
        <Text
          as="span"
          variant="small"
          color="tertiary"
          className="shrink-0 tabular-nums"
          data-subagent-workflow-stepper={`${lane.currentStageNumber}/${lane.stageCount}`}
        >
          {lane.currentStageNumber}/{lane.stageCount}
        </Text>
        <span
          data-subagent-workflow-pill={lane.status}
          className={cn(
            "inline-flex shrink-0 items-center rounded-md px-1.5 py-0.5 text-xs font-medium",
            pill.className,
          )}
        >
          {pill.label}
        </span>
      </button>
      {expanded ? (
        <div
          role="group"
          aria-label={`Stages in ${lane.label}`}
          className="flex flex-col gap-0.5 pl-5"
        >
          {lane.stages.map((stage) => {
            const stagePill = WORKFLOW_LANE_STATUS_PILL[stage.status];
            const selected = stage.run.runId === selectedRunId;
            return (
              <button
                key={stage.run.runId}
                type="button"
                data-subagent-workflow-stage={stage.stageKey}
                data-subagent-run-id={stage.run.runId}
                aria-current={selected ? "true" : undefined}
                onClick={(event) => onSelect(stage.run.runId, event.currentTarget)}
                className={cn(
                  "flex min-w-0 items-center gap-2 rounded-control px-2 py-1.5 text-left outline-none transition-colors duration-150 ease-out hover:bg-list-hover focus-visible:bg-list-selection motion-reduce:transition-none",
                  selected && "bg-list-selection",
                )}
              >
                <SubagentMark
                  role={stage.run.role}
                  state={stage.run.state}
                  activity={stage.run.snapshot?.activity}
                  size={16}
                />
                <span className="min-w-0 flex-1">
                  <Text as="span" variant="small" truncate className="block text-primary">
                    {stage.run.label}
                  </Text>
                  <Text as="span" variant="small" color="tertiary" truncate className="block">
                    {stage.stageIndex + 1}/{stage.stageCount} · {stage.run.role}
                    {stage.status === "skipped" && stage.blockedByStageKey
                      ? ` · Skipped (${stage.blockedByStageKey})`
                      : ""}
                  </Text>
                </span>
                <span
                  className={cn(
                    "inline-flex shrink-0 items-center rounded-md px-1.5 py-0.5 text-xs font-medium",
                    stagePill.className,
                  )}
                >
                  {stagePill.label}
                </span>
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

function WorkflowSection({
  workflow,
  laneExpansion,
  selectedRunId,
  onToggleLane,
  onSelect,
  onResumeWorkflow,
  resumingWorkflowIds,
}: {
  workflow: SubagentWorkflowTreeNode;
  laneExpansion: Readonly<Record<string, boolean>>;
  selectedRunId: string | null;
  onToggleLane: (laneKey: string, expanded: boolean) => void;
  onSelect: (runId: string, trigger: HTMLButtonElement) => void;
  onResumeWorkflow?: (workflowId: string) => Promise<void> | void;
  resumingWorkflowIds?: ReadonlySet<string>;
}) {
  const resuming = resumingWorkflowIds?.has(workflow.workflowId) === true;
  return (
    <div
      role="group"
      aria-label={`Pipeline ${workflow.label}`}
      data-subagent-workflow={workflow.workflowId}
      className="mb-2 flex flex-col gap-1 px-1.5"
    >
      <div className="flex items-center justify-between gap-2 px-1.5 pb-0.5 pt-2">
        <Text as="span" variant="small-strong" color="tertiary" truncate>
          {workflow.label} · {workflow.lanes.length} lane{workflow.lanes.length === 1 ? "" : "s"}
        </Text>
        <div className="flex shrink-0 items-center gap-2">
          {workflow.canResumeWorkflow && onResumeWorkflow ? (
            <Button
              size="small"
              variant="muted"
              aria-label={`Resume workflow ${workflow.label}`}
              data-subagent-resume-workflow={workflow.workflowId}
              disabled={resuming}
              onClick={() => void onResumeWorkflow(workflow.workflowId)}
            >
              {resuming ? "Resuming…" : "Resume"}
            </Button>
          ) : null}
          <Text as="span" variant="small" color="tertiary" className="shrink-0 tabular-nums">
            {workflow.completedStages}/{workflow.totalStages}
          </Text>
        </div>
      </div>
      {workflow.lanes.map((lane) => {
        const laneKey = `${workflow.workflowId}:${lane.laneId}`;
        const expanded =
          laneExpansion[laneKey] ??
          (lane.status === "running" ||
            lane.status === "blocked" ||
            lane.status === "failed" ||
            lane.stages.some((stage) => stage.run.runId === selectedRunId));
        return (
          <WorkflowLaneRow
            key={laneKey}
            lane={lane}
            expanded={expanded}
            selectedRunId={selectedRunId}
            onToggleLane={() => onToggleLane(laneKey, !expanded)}
            onSelect={onSelect}
          />
        );
      })}
    </div>
  );
}

export function SubagentRoster({
  runs,
  selectedRunId,
  onSelect,
  onResumeWorkflow,
  resumingWorkflowIds,
  presentationByRunId,
  contextUsageByRunId,
  className,
}: SubagentRosterProps) {
  const treeRef = React.useRef<HTMLDivElement | null>(null);
  const { workflows, standaloneRuns } = React.useMemo(
    () => buildSubagentWorkflowTrees(runs),
    [runs],
  );
  const groups = React.useMemo<SubagentTreeGroups>(
    () => buildSubagentTree(standaloneRuns),
    [standaloneRuns],
  );
  const [expansion, setExpansion] = React.useState<Readonly<Record<string, boolean>>>({});
  const [laneExpansion, setLaneExpansion] = React.useState<Readonly<Record<string, boolean>>>({});
  const visible = React.useMemo(
    () => visibleSubagentTreeNodes(groups, expansion),
    [groups, expansion],
  );
  const [focusedRunId, setFocusedRunId] = React.useState<string | null>(
    selectedRunId ?? visible[0]?.run.runId ?? null,
  );

  React.useLayoutEffect(() => {
    if (visible.some(({ run }) => run.runId === focusedRunId)) return;
    const selected = visible.find(({ run }) => run.runId === selectedRunId);
    setFocusedRunId(selected?.run.runId ?? visible[0]?.run.runId ?? null);
  }, [focusedRunId, selectedRunId, visible]);

  const focusRun = (runId: string) => {
    setFocusedRunId(runId);
    if (typeof window === "undefined") return;
    window.requestAnimationFrame(() => {
      treeRef.current?.querySelector<HTMLButtonElement>(
        `[data-subagent-run-id="${runId}"]`,
      )?.focus();
    });
  };
  const handleKeyDown = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    runId: string,
  ) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      onSelect(runId, event.currentTarget);
      return;
    }
    if (!NAVIGATION_KEYS.has(event.key as SubagentTreeKey)) return;
    event.preventDefault();
    const result = subagentTreeKeyResult(
      groups,
      expansion,
      runId,
      event.key as SubagentTreeKey,
    );
    if (result.expansion) setExpansion(result.expansion);
    focusRun(result.focusRunId);
  };
  const shared = {
    expansion,
    focusedRunId,
    selectedRunId,
    onToggle: (runId: string, expanded: boolean) =>
      setExpansion((current) => ({ ...current, [runId]: expanded })),
    onFocusRun: setFocusedRunId,
    onSelect,
    onKeyDown: handleKeyDown,
    presentationByRunId,
    contextUsageByRunId,
  };
  return (
    <nav aria-label="Subagents" className={cn("min-h-0 overflow-y-auto pb-3", className)}>
      {workflows.map((workflow) => (
        <WorkflowSection
          key={workflow.workflowId}
          workflow={workflow}
          laneExpansion={laneExpansion}
          selectedRunId={selectedRunId}
          onToggleLane={(laneKey, expanded) =>
            setLaneExpansion((current) => ({ ...current, [laneKey]: expanded }))
          }
          onSelect={onSelect}
          onResumeWorkflow={onResumeWorkflow}
          resumingWorkflowIds={resumingWorkflowIds}
        />
      ))}
      {groups.active.length > 0 || groups.done.length > 0 ? (
        <div
          ref={treeRef}
          role="tree"
          aria-label="Subagent run hierarchy"
          className="flex flex-col gap-0.5 px-1.5"
        >
          <RosterGroup label="Active" nodes={groups.active} {...shared} />
          <RosterGroup label="Done" nodes={groups.done} {...shared} />
        </div>
      ) : null}
    </nav>
  );
}
