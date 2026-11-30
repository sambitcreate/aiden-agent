import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import type { ImageModelOption, LlmModelOption } from "../shared/images/port";
import type { AttemptSnapshot, OutputRef } from "../shared/images/run-types";
import type { WorkflowFlowNode } from "./flow-adapter-core";
import type { OutputImageActions } from "./nodes/output-node";
import type { ResolvedInputImage } from "./run-view-core";
import type { EditorOp } from "./workflow-session-core";

/** Stable editor actions that do not change when typing in nodes, dragging, or running. */
export interface WorkflowEditorActionsValue {
  workflowId: string;
  apply(op: EditorOp): void;
  importImage(nodeId: string): void;
  importImageFile(nodeId: string, file: File): void;
  /** Persists composited annotation PNG bytes into the studio asset store and registers its URL. */
  importAnnotationBytes(bytes: Uint8Array, name?: string): Promise<{ assetId: string; url: string } | null>;
  runFromHere(nodeId: string): void;
  runGroup(groupId: string): void;
  requestRenameNode(nodeId: string | null): void;
  /** Opens the image viewer on a node's images, at the given one. */
  openImage(nodeId: string, index: number): void;
  /** Save, copy and reveal for a generated image, each followed by a toast. */
  imageActions: Omit<OutputImageActions, "open">;
}

/** Provider model catalogs (loaded once per session). */
export interface WorkflowEditorCatalogValue {
  models: readonly ImageModelOption[];
  llmModels: readonly LlmModelOption[];
}

/** Dynamic run, output, asset, and upstream-image state subscribed to only by nodes that display it. */
export interface WorkflowEditorRunValue {
  assetUrls: Readonly<Record<string, string>>;
  /** Latest single attempt per node (first/primary representative). */
  attempts: ReadonlyMap<string, AttemptSnapshot>;
  /** All variant attempts per node in variant order (for Prompt List fan-out aggregation). */
  attemptsByNode: ReadonlyMap<string, readonly AttemptSnapshot[]>;
  outputsFor(nodeId: string): readonly OutputRef[];
  /** Resolves the latest available image connected into `nodeId`'s input `portId`. */
  inputImageFor(nodeId: string, portId: string): ResolvedInputImage | null;
  /** Number of child nodes belonging to a given Group node. */
  groupMemberCount(groupId: string): number;
  running: boolean;
  /** Nodes whose output is older than a newer upstream result, e.g. after a node-only run. */
  stale: ReadonlySet<string>;
}

/** Lightweight transient editor UI state (inline rename target). */
export interface WorkflowEditorUiValue {
  /** Node currently showing an inline title input (triggered by double-click or context menu). */
  renamingNodeId: string | null;
}

export type WorkflowEditorContextValue = WorkflowEditorActionsValue &
  WorkflowEditorCatalogValue &
  WorkflowEditorRunValue &
  WorkflowEditorUiValue;

export const WorkflowEditorActionsContext = React.createContext<WorkflowEditorActionsValue | null>(null);
export const WorkflowEditorCatalogContext = React.createContext<WorkflowEditorCatalogValue | null>(null);
export const WorkflowEditorRunContext = React.createContext<WorkflowEditorRunValue | null>(null);
export const WorkflowEditorUiContext = React.createContext<WorkflowEditorUiValue | null>(null);

export function WorkflowEditorProviders({
  actions,
  catalog,
  run,
  ui,
  children,
}: React.PropsWithChildren<{
  actions: WorkflowEditorActionsValue;
  catalog: WorkflowEditorCatalogValue;
  run: WorkflowEditorRunValue;
  ui: WorkflowEditorUiValue;
}>) {
  return (
    <WorkflowEditorActionsContext.Provider value={actions}>
      <WorkflowEditorCatalogContext.Provider value={catalog}>
        <WorkflowEditorRunContext.Provider value={run}>
          <WorkflowEditorUiContext.Provider value={ui}>{children}</WorkflowEditorUiContext.Provider>
        </WorkflowEditorRunContext.Provider>
      </WorkflowEditorCatalogContext.Provider>
    </WorkflowEditorActionsContext.Provider>
  );
}

export function useWorkflowEditorActions(): WorkflowEditorActionsValue {
  const value = React.useContext(WorkflowEditorActionsContext);
  if (!value) throw new Error("Workflow nodes must render inside the workflow editor.");
  return value;
}

export function useWorkflowEditorCatalog(): WorkflowEditorCatalogValue {
  const value = React.useContext(WorkflowEditorCatalogContext);
  if (!value) throw new Error("Workflow nodes must render inside the workflow editor.");
  return value;
}

export function useWorkflowEditorRun(): WorkflowEditorRunValue {
  const value = React.useContext(WorkflowEditorRunContext);
  if (!value) throw new Error("Workflow nodes must render inside the workflow editor.");
  return value;
}

export function useWorkflowEditorUi(): WorkflowEditorUiValue {
  const value = React.useContext(WorkflowEditorUiContext);
  if (!value) throw new Error("Workflow nodes must render inside the workflow editor.");
  return value;
}

/** Combined hook for callers that need all editor slices; prefer the narrower slice hooks in memoized nodes. */
export function useWorkflowEditor(): WorkflowEditorContextValue {
  const actions = useWorkflowEditorActions();
  const catalog = useWorkflowEditorCatalog();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  return React.useMemo(
    () => ({ ...actions, ...catalog, ...run, ...ui }),
    [actions, catalog, run, ui],
  );
}

/**
 * Custom comparator for `React.memo` on workflow node components.
 * `toFlowNodes` wraps each `WorkflowNode` in a fresh `{ node }` shell, so comparing
 * `data.node` by identity prevents unrelated nodes from re-rendering while typing or dragging.
 */
export function areFlowNodePropsEqual(
  prev: NodeProps<WorkflowFlowNode>,
  next: NodeProps<WorkflowFlowNode>,
): boolean {
  return (
    prev.id === next.id &&
    prev.selected === next.selected &&
    prev.dragging === next.dragging &&
    prev.data.node === next.data.node
  );
}
