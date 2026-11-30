import { NodeResizer, type NodeProps } from "@xyflow/react";
import { Check, ChevronDown, ChevronRight, Lock, Palette, Play, Unlock } from "lucide-react";
import * as React from "react";
import { LiveGuard } from "../../components/live-guard";
import { Badge, Button, Input, Popover, PopoverContent, PopoverTrigger } from "../../components/ui";
import {
  IMAGE_WORKFLOW_LIMITS,
  WORKFLOW_GROUP_COLORS,
  type WorkflowGroupColor,
  type WorkflowNodeDimensions,
} from "../../shared/images/schema";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { MIN_NODE_DIMENSIONS } from "../node-dimensions-core";
import type { GroupPatch } from "../workflow-session-core";
import { NodeDeleteButton } from "./node-frame";

export const GROUP_COLOR_LABELS: Readonly<Record<WorkflowGroupColor, string>> = Object.freeze({
  neutral: "Neutral",
  blue: "Blue",
  green: "Green",
  amber: "Amber",
  purple: "Purple",
});

export interface GroupNodeBodyProps {
  label: string;
  color: WorkflowGroupColor;
  collapsed: boolean;
  /** Optional Lock/Skip flag: when true, group members are skipped during Run All. */
  locked?: boolean;
  memberCount: number;
  selected: boolean;
  running: boolean;
  dimensions?: WorkflowNodeDimensions;
  renaming?: boolean;
  onRenamingChange?(editing: boolean): void;
  onPatch(patch: GroupPatch, coalesce?: boolean): void;
  onToggleLock?(): void;
  onRunGroup(): void;
  onDelete?(): void;
}

export function GroupNodeBody({
  label,
  color,
  collapsed,
  locked = false,
  memberCount,
  selected,
  running,
  dimensions,
  renaming,
  onRenamingChange,
  onPatch,
  onToggleLock,
  onRunGroup,
  onDelete,
}: GroupNodeBodyProps) {
  const [localEditing, setLocalEditing] = React.useState(false);
  const editingLabel = renaming !== undefined ? renaming : localEditing;
  const setEditingLabel = React.useCallback(
    (next: boolean) => {
      setLocalEditing(next);
      onRenamingChange?.(next);
    },
    [onRenamingChange],
  );
  const [draftLabel, setDraftLabel] = React.useState(label);
  const [colorOpen, setColorOpen] = React.useState(false);
  const inputRef = React.useRef<HTMLInputElement>(null);

  React.useEffect(() => {
    if (!editingLabel) setDraftLabel(label);
  }, [label, editingLabel]);

  React.useEffect(() => {
    if (editingLabel) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editingLabel]);

  const commitLabel = () => {
    setEditingLabel(false);
    const trimmed = draftLabel.trim();
    if (trimmed && trimmed !== label) onPatch({ label: trimmed }, false);
    else setDraftLabel(label);
  };

  const width = dimensions?.width ?? 560;
  const height = collapsed ? undefined : (dimensions?.height ?? 360);

  return (
    <div
      role="group"
      aria-label={label}
      className="image-group-node"
      data-group-color={color}
      data-collapsed={collapsed ? "true" : "false"}
      data-locked={locked ? "true" : "false"}
      data-selected={selected ? "true" : "false"}
      style={{ width, ...(height !== undefined ? { height } : {}) }}
    >
      <div className="image-group-node-header">
        <Button
          size="small"
          variant="transparent"
          iconOnly
          className="nodrag shrink-0"
          aria-expanded={!collapsed}
          aria-label={collapsed ? `Expand ${label}` : `Collapse ${label}`}
          title={collapsed ? "Expand group" : "Collapse group"}
          onClick={() => onPatch({ collapsed: !collapsed }, false)}
        >
          {collapsed ? <ChevronRight aria-hidden="true" className="size-3.5" /> : <ChevronDown aria-hidden="true" className="size-3.5" />}
        </Button>

        {editingLabel ? (
          <Input
            ref={inputRef}
            aria-label="Group label"
            maxLength={IMAGE_WORKFLOW_LIMITS.maxLabelLength}
            className="nodrag nopan h-7 min-w-0 flex-1 px-2 text-small"
            value={draftLabel}
            onPointerDown={(event) => event.stopPropagation()}
            onChange={(event) => {
              setDraftLabel(event.target.value);
              onPatch({ label: event.target.value }, true);
            }}
            onBlur={commitLabel}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                event.stopPropagation();
                commitLabel();
              } else if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setDraftLabel(label);
                setEditingLabel(false);
              }
            }}
          />
        ) : (
          <button
            type="button"
            className="nodrag image-group-label-btn min-w-0 flex-1 truncate rounded-lg px-1.5 py-0.5 text-left text-strong text-primary"
            aria-label={`Group label: ${label}. Activate to rename`}
            title="Click to rename group"
            onClick={() => {
              setDraftLabel(label);
              setEditingLabel(true);
            }}
          >
            {label}
          </button>
        )}

        {collapsed ? (
          <Badge color="gray">{memberCount === 1 ? "1 node" : `${memberCount} nodes`}</Badge>
        ) : null}
        {locked ? <Badge color="warning">Skipped</Badge> : null}

        <div className="nodrag flex shrink-0 items-center gap-1">
          {onToggleLock ? (
            <Button
              size="small"
              variant={locked ? "muted" : "transparent"}
              iconOnly
              className="nodrag"
              aria-pressed={locked}
              aria-label={locked ? `Unlock ${label}` : `Lock ${label} (skip on Run All)`}
              title={locked ? "Unlock group" : "Lock group (skip on Run All)"}
              onClick={onToggleLock}
            >
              {locked ? <Lock aria-hidden="true" className="size-3.5" /> : <Unlock aria-hidden="true" className="size-3.5" />}
            </Button>
          ) : null}
          <Popover open={colorOpen} onOpenChange={setColorOpen}>
            <PopoverTrigger asChild>
              <Button
                size="small"
                variant="transparent"
                iconOnly
                className="nodrag"
                aria-label="Group color"
                title="Change group color"
              >
                <Palette aria-hidden="true" className="size-3.5" />
              </Button>
            </PopoverTrigger>
            <PopoverContent align="end" className="nodrag w-auto p-1.5">
              <div className="flex items-center gap-1.5" role="group" aria-label="Group colors">
                {WORKFLOW_GROUP_COLORS.map((swatch) => {
                  const active = color === swatch;
                  return (
                    <button
                      key={swatch}
                      type="button"
                      className="image-group-color-swatch"
                      data-swatch-color={swatch}
                      aria-label={GROUP_COLOR_LABELS[swatch]}
                      aria-pressed={active}
                      onClick={() => {
                        onPatch({ color: swatch }, false);
                        setColorOpen(false);
                      }}
                    >
                      {active ? <Check aria-hidden="true" className="size-3 text-primary" /> : null}
                    </button>
                  );
                })}
              </div>
            </PopoverContent>
          </Popover>

          <LiveGuard guard="you">
            <Button
              size="small"
              variant="muted"
              className="nodrag"
              disabled={running}
              onClick={onRunGroup}
            >
              <Play aria-hidden="true" className="size-3" />
              Run Group
            </Button>
          </LiveGuard>

          {selected && onDelete ? <NodeDeleteButton title={label} onDelete={onDelete} /> : null}
        </div>
      </div>
    </div>
  );
}

function GroupNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  if (node.type !== "group") return null;

  const label = node.data.label ?? node.title ?? "Group";
  const color: WorkflowGroupColor = node.data.color ?? "neutral";
  const collapsed = node.data.collapsed === true;
  const memberCount = run.groupMemberCount(id);

  return (
    <div className="relative h-full w-full">
      {selected && !collapsed ? (
        <NodeResizer
          isVisible={selected}
          minWidth={MIN_NODE_DIMENSIONS.group.width}
          minHeight={MIN_NODE_DIMENSIONS.group.height}
          maxWidth={IMAGE_WORKFLOW_LIMITS.maxGroupSize}
          maxHeight={IMAGE_WORKFLOW_LIMITS.maxGroupSize}
          lineClassName="image-group-resizer-line"
          handleClassName="image-group-resizer-handle"
          onResizeEnd={(_event, params) => {
            actions.apply({
              type: "resize-node",
              nodeId: id,
              dimensions: { width: params.width, height: params.height },
              position: { x: params.x, y: params.y },
            });
          }}
        />
      ) : null}
      <GroupNodeBody
        label={label}
        color={color}
        collapsed={collapsed}
        locked={node.data.locked === true}
        memberCount={memberCount}
        selected={selected}
        running={run.running}
        dimensions={node.dimensions}
        renaming={ui.renamingNodeId === id}
        onRenamingChange={(editing) => actions.requestRenameNode(editing ? id : null)}
        onPatch={(patch, coalesce) => actions.apply({ type: "set-group", nodeId: id, patch, coalesce })}
        onToggleLock={() => actions.apply({ type: "set-group", nodeId: id, patch: { locked: !node.data.locked }, coalesce: false })}
        onRunGroup={() => actions.runGroup(id)}
        onDelete={() => actions.apply({ type: "remove", nodeIds: [id], edgeIds: [] })}
      />
    </div>
  );
}

export const GroupNode = React.memo(GroupNodeComponent, areFlowNodePropsEqual);
