import type { Edge, EdgeChange, Node, NodeChange } from "@xyflow/react";
import type {
  ImageNodeType,
  WorkflowDocV1,
  WorkflowNode,
  WorkflowNodeDimensions,
  WorkflowPosition,
} from "../shared/images/schema";
import type { EditorOp } from "./workflow-session-core";

export type WorkflowFlowNode = Node<{ node: WorkflowNode }, ImageNodeType>;

export function toFlowNodes(
  doc: WorkflowDocV1,
  dragging: ReadonlyMap<string, WorkflowPosition>,
  selected: ReadonlySet<string>,
  measured: ReadonlyMap<string, { width: number; height: number }> = new Map(),
  resizing: ReadonlyMap<string, WorkflowNodeDimensions> = new Map(),
): WorkflowFlowNode[] {
  const groups = new Map<string, Extract<WorkflowNode, { type: "group" }>>();
  for (const node of doc.nodes) {
    if (node.type === "group") groups.set(node.id, node);
  }
  // React Flow requires parent group nodes to appear before their children in the array.
  const ordered = [
    ...doc.nodes.filter((node) => node.type === "group"),
    ...doc.nodes.filter((node) => node.type !== "group"),
  ];
  return ordered.map((node) => {
    const parentGroup = node.type !== "group" && node.parentId ? groups.get(node.parentId) : undefined;
    const isCollapsedGroup = node.type === "group" && node.data.collapsed === true;
    const hidden = parentGroup?.data.collapsed === true;
    const activeDimensions = resizing.get(node.id) ?? node.dimensions;
    const effectiveNode = resizing.has(node.id) ? ({ ...node, dimensions: activeDimensions } as WorkflowNode) : node;
    const dimensions = activeDimensions
      ? isCollapsedGroup
        ? { width: activeDimensions.width }
        : { width: activeDimensions.width, height: activeDimensions.height }
      : {};
    return {
      id: node.id,
      type: node.type,
      position: dragging.get(node.id) ?? node.position,
      data: { node: effectiveNode },
      selected: selected.has(node.id),
      ...(node.type === "group" ? { zIndex: -1 } : {}),
      ...(parentGroup ? { parentId: parentGroup.id } : {}),
      ...(hidden ? { hidden: true } : {}),
      ...dimensions,
      // React Flow reports rendered sizes as dimension changes; a controlled flow must hand them back.
      ...(measured.get(node.id) ? { measured: measured.get(node.id) } : {}),
    };
  });
}

export function toFlowEdges(doc: WorkflowDocV1, selected: ReadonlySet<string>): Edge[] {
  return doc.edges.map((edge) => ({
    id: edge.id,
    source: edge.source,
    sourceHandle: edge.sourcePort,
    target: edge.target,
    targetHandle: edge.targetPort,
    selected: selected.has(edge.id),
  }));
}

/**
 * Drags and resizes stay transient overlays; only the drop/end becomes an undoable op. Removals
 * only clear transient state here: React Flow reports a deletion as separate edge and node changes,
 * so the document edit comes once from `deletionOp` (its `onDelete`) and stays one undo step.
 */
export function interpretNodeChanges(
  changes: readonly NodeChange<WorkflowFlowNode>[],
  state: {
    dragging: ReadonlyMap<string, WorkflowPosition>;
    selected: ReadonlySet<string>;
    measured?: ReadonlyMap<string, { width: number; height: number }>;
    resizing?: ReadonlyMap<string, WorkflowNodeDimensions>;
  },
): {
  ops: EditorOp[];
  dragging: Map<string, WorkflowPosition>;
  selected: Set<string>;
  measured: Map<string, { width: number; height: number }>;
  resizing: Map<string, WorkflowNodeDimensions>;
} {
  const dragging = new Map(state.dragging);
  const selected = new Set(state.selected);
  const measured = new Map(state.measured ?? []);
  const resizing = new Map(state.resizing ?? []);
  const moves: { id: string; position: WorkflowPosition }[] = [];
  for (const change of changes) {
    if (change.type === "position") {
      if (change.dragging && change.position) {
        dragging.set(change.id, change.position);
      } else if (change.dragging === false) {
        const position = change.position ?? dragging.get(change.id);
        dragging.delete(change.id);
        if (position) moves.push({ id: change.id, position });
      } else if (change.dragging === undefined && change.position) {
        // NodeResizer emits position changes without `dragging` while resizing top/left edges.
        dragging.set(change.id, change.position);
      }
    } else if (change.type === "dimensions") {
      if (change.resizing === true && change.dimensions) {
        resizing.set(change.id, { width: change.dimensions.width, height: change.dimensions.height });
      } else if (change.resizing === false) {
        resizing.delete(change.id);
        dragging.delete(change.id);
      }
      if (change.dimensions) {
        measured.set(change.id, { width: change.dimensions.width, height: change.dimensions.height });
      }
    } else if (change.type === "remove") {
      selected.delete(change.id);
      dragging.delete(change.id);
      measured.delete(change.id);
      resizing.delete(change.id);
    } else if (change.type === "select") {
      if (change.selected) selected.add(change.id);
      else selected.delete(change.id);
    }
  }
  const ops: EditorOp[] = moves.length > 0 ? [{ type: "move-nodes", positions: moves }] : [];
  return { ops, dragging, selected, measured, resizing };
}

export function interpretEdgeChanges(
  changes: readonly EdgeChange[],
  selected: ReadonlySet<string>,
): Set<string> {
  const next = new Set(selected);
  for (const change of changes) {
    if (change.type === "remove") {
      next.delete(change.id);
    } else if (change.type === "select") {
      if (change.selected) next.add(change.id);
      else next.delete(change.id);
    }
  }
  return next;
}

/** One deletion (Backspace on a node, its edges, or a selection) is one undoable edit. */
export function deletionOp(deleted: { nodes: readonly { id: string }[]; edges: readonly { id: string }[] }): EditorOp | null {
  if (deleted.nodes.length === 0 && deleted.edges.length === 0) return null;
  return { type: "remove", nodeIds: deleted.nodes.map((node) => node.id), edgeIds: deleted.edges.map((edge) => edge.id) };
}
