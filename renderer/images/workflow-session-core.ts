// Pure editor state for one workflow: graph edits with bounded history, and a
// debounced autosave with one save in flight and optimistic revisions.
import {
  ANNOTATION_MODES,
  IMAGE_COMPARE_MODES,
  IMAGE_WORKFLOW_LIMITS,
  LLM_PROMPT_PRESETS,
  WORKFLOW_GROUP_COLORS,
  type AnnotationMode,
  type AnnotationNodeData,
  type GroupNode,
  type GroupNodeData,
  type ImageCompareMode,
  type ImageModelRef,
  type ImageNodeType,
  type LlmPromptNodeData,
  type LlmPromptPreset,
  type WorkflowDocV1,
  type WorkflowEdge,
  type WorkflowGroupColor,
  type WorkflowNode,
  type WorkflowNodeDimensions,
  type WorkflowPosition,
  type WorkflowViewport,
} from "../shared/images/schema";
import {
  applyGenerateImageParamsPatch,
  boundedCanvasPosition,
  boundedNodeLabel,
  boundedPromptText,
  boundedUtf8Text,
  boundedViewport,
  commitEditorHistory,
  createEditorHistory,
  decideCanvasConnection,
  decideCanvasMutationCapacity,
  redoEditorHistory,
  undoEditorHistory,
  type EditorHistory,
  type GenerateImageParamsPatch,
} from "./editor-core";
import { DEFAULT_NODE_DIMENSIONS, MIN_NODE_DIMENSIONS } from "./node-dimensions-core";

export interface LlmPromptPatch {
  preset?: LlmPromptPreset;
  systemPrompt?: string;
  model?: ImageModelRef;
  lastOutput?: string;
}

export interface GroupPatch {
  label?: string;
  color?: WorkflowGroupColor;
  collapsed?: boolean;
  locked?: boolean;
}

export type EditorOp =
  | { type: "add-node"; node: WorkflowNode }
  | { type: "add-fragment"; nodes: readonly WorkflowNode[]; edges: readonly WorkflowEdge[] }
  | { type: "move-nodes"; positions: readonly { id: string; position: WorkflowPosition }[] }
  | { type: "resize-node"; nodeId: string; dimensions: WorkflowNodeDimensions; position?: WorkflowPosition }
  | { type: "reset-node-dimensions"; nodeId: string }
  | { type: "rename-node"; nodeId: string; title: string }
  | { type: "remove"; nodeIds: readonly string[]; edgeIds: readonly string[] }
  | { type: "connect"; edgeId: string; source: string; sourcePort: string; target: string; targetPort: string }
  | { type: "reconnect-edge"; edgeId: string; source: string; sourcePort: string; target: string; targetPort: string }
  | {
      type: "split-edge";
      edgeId: string;
      node: WorkflowNode;
      incomingEdgeId: string;
      incomingPort: string;
      outgoingEdgeId: string;
      outgoingPort: string;
    }
  | {
      type: "group-nodes";
      groupId: string;
      nodeIds: readonly string[];
      label?: string;
      color?: WorkflowGroupColor;
      measured?: Readonly<Record<string, { width: number; height: number }>>;
    }
  | { type: "ungroup-nodes"; groupId: string }
  | {
      type: "set-node-parent";
      nodeId: string;
      parentId: string | null;
      position?: WorkflowPosition;
      coalesceWithMove?: boolean;
    }
  | { type: "nudge-nodes"; nodeIds: readonly string[]; dx: number; dy: number }
  | { type: "auto-arrange"; measured?: Readonly<Record<string, { width: number; height: number }>> }
  | { type: "set-prompt"; nodeId: string; text: string }
  | { type: "set-model"; nodeId: string; model: ImageModelRef }
  | { type: "set-node-params"; nodeId: string; params: GenerateImageParamsPatch }
  | { type: "set-image"; nodeId: string; assetId: string; dimensions?: WorkflowNodeDimensions }
  | { type: "clear-image"; nodeId: string }
  | { type: "set-compare-mode"; nodeId: string; mode: ImageCompareMode }
  | {
      type: "set-annotation";
      nodeId: string;
      annotatedAssetId?: string;
      strokesJson?: string;
      mode?: AnnotationMode;
      clearAsset?: boolean;
    }
  | { type: "set-llm-prompt"; nodeId: string; patch: LlmPromptPatch }
  | { type: "set-prompt-list"; nodeId: string; items: readonly string[]; coalesce?: boolean }
  | { type: "set-group"; nodeId: string; patch: GroupPatch; coalesce?: boolean }
  | { type: "set-title"; title: string };

type OpResult = { ok: true; doc: WorkflowDocV1 } | { ok: false; message: string };

export const AUTO_ARRANGE_HORIZONTAL_GAP = 460;
/** Clear horizontal gutter between a column's widest node and the next column (460 - 280 default width). */
export const AUTO_ARRANGE_COLUMN_GAP = 180;
export const AUTO_ARRANGE_VERTICAL_GAP = 36;
const GROUP_PAD_X = 28;
const GROUP_PAD_TOP = 56;
const GROUP_PAD_BOTTOM = 28;

function existingElementIds(doc: WorkflowDocV1): Set<string> {
  const ids = new Set<string>();
  for (const node of doc.nodes) ids.add(node.id);
  for (const edge of doc.edges) ids.add(edge.id);
  return ids;
}

function sanitizeInsertedNode(node: WorkflowNode): WorkflowNode {
  const position = boundedCanvasPosition(node.position);
  if (node.dimensions) {
    return { ...node, position, dimensions: clampNodeDimensions(node.dimensions, node.type) };
  }
  return { ...node, position };
}

function replaceNode(doc: WorkflowDocV1, nodeId: string, update: (node: WorkflowNode) => WorkflowNode | null): OpResult {
  const index = doc.nodes.findIndex((node) => node.id === nodeId);
  const next = index < 0 ? null : update(doc.nodes[index]!);
  if (!next) return { ok: false, message: "That node is no longer available." };
  const nodes = [...doc.nodes];
  nodes[index] = next;
  return { ok: true, doc: { ...doc, nodes } };
}

function clampNodeDimensions(dimensions: WorkflowNodeDimensions, type: ImageNodeType): WorkflowNodeDimensions {
  const minDims = MIN_NODE_DIMENSIONS[type];
  const minWidth = Math.max(IMAGE_WORKFLOW_LIMITS.minNodeSize, minDims.width);
  const minHeight = Math.max(IMAGE_WORKFLOW_LIMITS.minNodeSize, minDims.height);
  const max = type === "group" ? IMAGE_WORKFLOW_LIMITS.maxGroupSize : IMAGE_WORKFLOW_LIMITS.maxNodeSize;
  const clamp = (value: number, min: number) =>
    Number.isFinite(value) ? Math.round(Math.max(min, Math.min(max, value))) : min;
  return { width: clamp(dimensions.width, minWidth), height: clamp(dimensions.height, minHeight) };
}

function effectiveNodeSize(
  node: WorkflowNode,
  measured?: Readonly<Record<string, { width: number; height: number }>>,
): WorkflowNodeDimensions {
  if (node.dimensions) return node.dimensions;
  const reported = measured?.[node.id];
  if (reported && Number.isFinite(reported.width) && Number.isFinite(reported.height) && reported.width > 0 && reported.height > 0) {
    return reported;
  }
  return DEFAULT_NODE_DIMENSIONS[node.type];
}

function absoluteNodePosition(
  node: WorkflowNode,
  byId: ReadonlyMap<string, WorkflowNode>,
): WorkflowPosition {
  if (node.type !== "group" && node.parentId) {
    const parent = byId.get(node.parentId);
    if (parent && parent.type === "group") {
      return { x: parent.position.x + node.position.x, y: parent.position.y + node.position.y };
    }
  }
  return node.position;
}

export interface DragParentChange {
  nodeId: string;
  parentId: string | null;
  position: WorkflowPosition;
}

/**
 * After dragging nodes on the canvas, determines which non-group nodes should attach to
 * a Group (center dropped inside an expanded group's bounds) or detach from their parent
 * Group (bounding box dragged completely outside the parent group's bounds).
 */
export function computeDragParentChanges(
  doc: WorkflowDocV1,
  draggedPositions: ReadonlyMap<string, WorkflowPosition>,
  measured?: ReadonlyMap<string, { width: number; height: number }>,
): DragParentChange[] {
  if (draggedPositions.size === 0) return [];
  const measuredRecord: Record<string, { width: number; height: number }> = {};
  if (measured) {
    for (const [id, size] of measured) measuredRecord[id] = size;
  }
  const effectiveNodes = doc.nodes.map((node) => {
    const pos = draggedPositions.get(node.id);
    if (!pos || !Number.isFinite(pos.x) || !Number.isFinite(pos.y)) return node;
    return { ...node, position: boundedCanvasPosition(pos) } as WorkflowNode;
  });
  const byId = new Map(effectiveNodes.map((node) => [node.id, node]));
  const expandedGroups = effectiveNodes.filter(
    (node): node is GroupNode => node.type === "group" && node.data.collapsed !== true,
  );
  const groupBounds = (group: GroupNode) => {
    const size = effectiveNodeSize(group, measuredRecord);
    return {
      left: group.position.x,
      top: group.position.y,
      right: group.position.x + size.width,
      bottom: group.position.y + size.height,
    };
  };
  const findContainingGroup = (cx: number, cy: number): GroupNode | undefined => {
    for (let index = expandedGroups.length - 1; index >= 0; index -= 1) {
      const group = expandedGroups[index]!;
      const bounds = groupBounds(group);
      if (cx >= bounds.left && cx <= bounds.right && cy >= bounds.top && cy <= bounds.bottom) {
        return group;
      }
    }
    return undefined;
  };

  const changes: DragParentChange[] = [];
  for (const nodeId of draggedPositions.keys()) {
    const node = byId.get(nodeId);
    if (!node || node.type === "group") continue;
    // If the node's parent group was dragged alongside it, keep its membership unchanged.
    if (node.parentId && draggedPositions.has(node.parentId)) continue;
    const size = effectiveNodeSize(node, measuredRecord);
    const absPos = absoluteNodePosition(node, byId);
    const absLeft = absPos.x;
    const absTop = absPos.y;
    const absRight = absPos.x + size.width;
    const absBottom = absPos.y + size.height;
    const cx = absLeft + size.width / 2;
    const cy = absTop + size.height / 2;

    if (node.parentId) {
      const parent = byId.get(node.parentId);
      if (!parent || parent.type !== "group") continue;
      const bounds = groupBounds(parent);
      const completelyOutside =
        absRight < bounds.left || absLeft > bounds.right || absBottom < bounds.top || absTop > bounds.bottom;
      if (completelyOutside) {
        const nextGroup = findContainingGroup(cx, cy);
        if (nextGroup && nextGroup.id !== parent.id) {
          changes.push({
            nodeId: node.id,
            parentId: nextGroup.id,
            position: boundedCanvasPosition({ x: absLeft - nextGroup.position.x, y: absTop - nextGroup.position.y }),
          });
        } else {
          changes.push({
            nodeId: node.id,
            parentId: null,
            position: boundedCanvasPosition({ x: absLeft, y: absTop }),
          });
        }
      }
    } else {
      const targetGroup = findContainingGroup(cx, cy);
      if (targetGroup) {
        changes.push({
          nodeId: node.id,
          parentId: targetGroup.id,
          position: boundedCanvasPosition({ x: absLeft - targetGroup.position.x, y: absTop - targetGroup.position.y }),
        });
      }
    }
  }
  return changes;
}

function layoutColumnCluster(
  nodeIds: readonly string[],
  edges: readonly WorkflowEdge[],
  sizeOf: (id: string) => WorkflowNodeDimensions,
  currentY: (id: string) => number,
  options: { startX: number; startY: number; horizontalGap: number; columnGap?: number; verticalGap: number },
): Map<string, WorkflowPosition> {
  const memberSet = new Set(nodeIds);
  const index = new Map(nodeIds.map((id, i) => [id, i]));
  const indegree = new Map(nodeIds.map((id) => [id, 0]));
  const outgoing = new Map(nodeIds.map((id) => [id, [] as string[]]));
  const col = new Map(nodeIds.map((id) => [id, 0]));
  const seenEdge = new Set<string>();
  for (const edge of edges) {
    if (!memberSet.has(edge.source) || !memberSet.has(edge.target) || edge.source === edge.target) continue;
    const key = `${edge.source}\u0000${edge.target}`;
    if (seenEdge.has(key)) continue;
    seenEdge.add(key);
    indegree.set(edge.target, (indegree.get(edge.target) ?? 0) + 1);
    outgoing.get(edge.source)?.push(edge.target);
  }

  const queue = nodeIds.filter((id) => indegree.get(id) === 0);
  const visited = new Set<string>();
  while (queue.length > 0) {
    queue.sort((a, b) => index.get(a)! - index.get(b)!);
    const id = queue.shift()!;
    visited.add(id);
    const nextCol = (col.get(id) ?? 0) + 1;
    for (const target of outgoing.get(id) ?? []) {
      if ((col.get(target) ?? 0) < nextCol) col.set(target, nextCol);
      const remaining = (indegree.get(target) ?? 1) - 1;
      indegree.set(target, remaining);
      if (remaining === 0) queue.push(target);
    }
  }
  // Any nodes left over (e.g. from an invalid cycle) are placed in the next column.
  let maxCol = 0;
  for (const value of col.values()) maxCol = Math.max(maxCol, value);
  for (const id of nodeIds) {
    if (!visited.has(id)) col.set(id, maxCol + 1);
  }

  const columns = new Map<number, string[]>();
  for (const id of nodeIds) {
    const c = col.get(id) ?? 0;
    const list = columns.get(c) ?? [];
    list.push(id);
    columns.set(c, list);
  }
  const sortedCols = [...columns.keys()].sort((a, b) => a - b);
  const positions = new Map<string, WorkflowPosition>();
  let cursorX = options.startX;
  for (const c of sortedCols) {
    const ids = columns.get(c)!;
    ids.sort((a, b) => currentY(a) - currentY(b) || index.get(a)! - index.get(b)!);
    let cursorY = options.startY;
    let colMaxWidth = 0;
    for (const id of ids) {
      const size = sizeOf(id);
      positions.set(id, boundedCanvasPosition({ x: Math.round(cursorX), y: Math.round(cursorY) }));
      cursorY += size.height + options.verticalGap;
      colMaxWidth = Math.max(colMaxWidth, size.width);
    }
    const columnGap = options.columnGap ?? AUTO_ARRANGE_COLUMN_GAP;
    cursorX += Math.max(options.horizontalGap, colMaxWidth + columnGap);
  }
  return positions;
}

export function applyEditorOp(doc: WorkflowDocV1, op: EditorOp): OpResult {
  switch (op.type) {
    case "add-node": {
      const capacity = decideCanvasMutationCapacity(doc.nodes.length, doc.edges.length, 1, 0);
      if (!capacity.allowed) return { ok: false, message: capacity.message! };
      const existingIds = existingElementIds(doc);
      if (existingIds.has(op.node.id)) return { ok: false, message: "A node with that id already exists." };
      if (op.node.parentId !== undefined) {
        if (op.node.type === "group") {
          return { ok: false, message: "Groups cannot be nested inside another group." };
        }
        const parent = doc.nodes.find((candidate) => candidate.id === op.node.parentId && candidate.type === "group");
        if (!parent) return { ok: false, message: "That group is no longer available." };
      }
      return { ok: true, doc: { ...doc, nodes: [...doc.nodes, sanitizeInsertedNode(op.node)] } };
    }
    case "add-fragment": {
      if (op.nodes.length === 0 && op.edges.length === 0) return { ok: true, doc };
      const capacity = decideCanvasMutationCapacity(doc.nodes.length, doc.edges.length, op.nodes.length, op.edges.length);
      if (!capacity.allowed) return { ok: false, message: capacity.message! };
      const seenIds = existingElementIds(doc);
      for (const node of op.nodes) {
        if (seenIds.has(node.id)) return { ok: false, message: "A node with that id already exists." };
        seenIds.add(node.id);
      }
      for (const edge of op.edges) {
        if (seenIds.has(edge.id)) return { ok: false, message: "A connection with that id already exists." };
        seenIds.add(edge.id);
      }
      const nextNodes = [...doc.nodes, ...op.nodes.map(sanitizeInsertedNode)];
      const groupIds = new Set(nextNodes.filter((node) => node.type === "group").map((node) => node.id));
      for (const node of op.nodes) {
        if (node.parentId === undefined) continue;
        if (node.type === "group") {
          return { ok: false, message: "Groups cannot be nested inside another group." };
        }
        if (!groupIds.has(node.parentId)) {
          return { ok: false, message: "That group is no longer available." };
        }
      }
      let working: WorkflowDocV1 = { ...doc, nodes: nextNodes };
      for (const edge of op.edges) {
        const decision = decideCanvasConnection(
          working,
          { source: edge.source, sourcePort: edge.sourcePort, target: edge.target, targetPort: edge.targetPort },
          edge.id,
        );
        if (!decision.allowed) return { ok: false, message: decision.message };
        working = { ...working, edges: [...working.edges, decision.edge] };
      }
      return { ok: true, doc: working };
    }
    case "move-nodes": {
      const moved = new Map(op.positions.map((entry) => [entry.id, boundedCanvasPosition(entry.position)]));
      return { ok: true, doc: { ...doc, nodes: doc.nodes.map((node) => (moved.has(node.id) ? { ...node, position: moved.get(node.id)! } : node)) } };
    }
    case "resize-node": {
      const target = doc.nodes.find((node) => node.id === op.nodeId);
      if (!target) return { ok: false, message: "That node is no longer available." };
      const nextDims = clampNodeDimensions(op.dimensions, target.type);
      const nextPos = op.position ? boundedCanvasPosition(op.position) : target.position;
      const dx = nextPos.x - target.position.x;
      const dy = nextPos.y - target.position.y;
      const nodes = doc.nodes.map((node) => {
        if (node.id === target.id) {
          return { ...node, dimensions: nextDims, position: nextPos };
        }
        // Keep grouped children visually stationary when resizing a group from its top or left edge.
        if (target.type === "group" && (dx !== 0 || dy !== 0) && node.parentId === target.id) {
          return {
            ...node,
            position: boundedCanvasPosition({ x: node.position.x - dx, y: node.position.y - dy }),
          };
        }
        return node;
      });
      return { ok: true, doc: { ...doc, nodes } };
    }
    case "reset-node-dimensions":
      return replaceNode(doc, op.nodeId, (node) => {
        const { dimensions: _removed, ...rest } = node;
        return rest as WorkflowNode;
      });
    case "rename-node":
      return replaceNode(doc, op.nodeId, (node) => {
        const clean = boundedNodeLabel(op.title, IMAGE_WORKFLOW_LIMITS.maxTitleLength).trim();
        const { title: _oldTitle, ...rest } = node;
        if (node.type === "group") {
          const nextData: GroupNodeData = { ...node.data };
          if (clean.length > 0) nextData.label = clean;
          else delete nextData.label;
          return {
            ...rest,
            ...(clean.length > 0 ? { title: clean } : {}),
            data: nextData,
          } as WorkflowNode;
        }
        return (clean.length > 0 ? { ...rest, title: clean } : rest) as WorkflowNode;
      });
    case "remove": {
      const removedNodes = new Set(op.nodeIds);
      const removedEdges = new Set(op.edgeIds);
      const removedGroups = new Map<string, WorkflowPosition>();
      for (const node of doc.nodes) {
        if (node.type === "group" && removedNodes.has(node.id)) {
          removedGroups.set(node.id, node.position);
        }
      }
      const remainingNodes = doc.nodes
        .filter((node) => !removedNodes.has(node.id))
        .map((node) => {
          if (!node.parentId || !removedGroups.has(node.parentId)) return node;
          const groupPos = removedGroups.get(node.parentId)!;
          const { parentId: _detached, ...rest } = node;
          return {
            ...rest,
            position: boundedCanvasPosition({
              x: node.position.x + groupPos.x,
              y: node.position.y + groupPos.y,
            }),
          } as WorkflowNode;
        });
      return {
        ok: true,
        doc: {
          ...doc,
          nodes: remainingNodes,
          edges: doc.edges.filter(
            (edge) => !removedEdges.has(edge.id) && !removedNodes.has(edge.source) && !removedNodes.has(edge.target),
          ),
        },
      };
    }
    case "connect": {
      const decision = decideCanvasConnection(doc, op, op.edgeId);
      return decision.allowed ? { ok: true, doc: { ...doc, edges: [...doc.edges, decision.edge] } } : { ok: false, message: decision.message };
    }
    case "reconnect-edge": {
      const edgeIndex = doc.edges.findIndex((edge) => edge.id === op.edgeId);
      if (edgeIndex < 0) return { ok: false, message: "That connection is no longer available." };
      const decision = decideCanvasConnection(doc, op, op.edgeId, { ignoreEdgeId: op.edgeId });
      if (!decision.allowed) return { ok: false, message: decision.message };
      const edges = [...doc.edges];
      edges[edgeIndex] = decision.edge;
      return { ok: true, doc: { ...doc, edges } };
    }
    case "split-edge": {
      const existing = doc.edges.find((edge) => edge.id === op.edgeId);
      if (!existing) return { ok: false, message: "That connection is no longer available." };
      // Removing 1 edge and adding 2 edges is a net +1 node, +1 edge change.
      const capacity = decideCanvasMutationCapacity(doc.nodes.length, doc.edges.length, 1, 1);
      if (!capacity.allowed) return { ok: false, message: capacity.message! };
      const existingIds = existingElementIds(doc);
      existingIds.delete(op.edgeId);
      if (
        existingIds.has(op.node.id) ||
        existingIds.has(op.incomingEdgeId) ||
        existingIds.has(op.outgoingEdgeId) ||
        op.node.id === op.incomingEdgeId ||
        op.node.id === op.outgoingEdgeId ||
        op.incomingEdgeId === op.outgoingEdgeId
      ) {
        return { ok: false, message: "Inserted node and connection ids must be unique." };
      }
      if (op.node.parentId !== undefined) {
        if (op.node.type === "group") {
          return { ok: false, message: "Groups cannot be nested inside another group." };
        }
        if (!doc.nodes.some((candidate) => candidate.id === op.node.parentId && candidate.type === "group")) {
          return { ok: false, message: "That group is no longer available." };
        }
      }
      const insertedNode = sanitizeInsertedNode(op.node);
      const baseWithoutEdge: WorkflowDocV1 = {
        ...doc,
        nodes: [...doc.nodes, insertedNode],
        edges: doc.edges.filter((edge) => edge.id !== op.edgeId),
      };
      const firstDecision = decideCanvasConnection(
        baseWithoutEdge,
        {
          source: existing.source,
          sourcePort: existing.sourcePort,
          target: insertedNode.id,
          targetPort: op.incomingPort,
        },
        op.incomingEdgeId,
      );
      if (!firstDecision.allowed) return { ok: false, message: firstDecision.message };
      const withFirst: WorkflowDocV1 = {
        ...baseWithoutEdge,
        edges: [...baseWithoutEdge.edges, firstDecision.edge],
      };
      const secondDecision = decideCanvasConnection(
        withFirst,
        {
          source: insertedNode.id,
          sourcePort: op.outgoingPort,
          target: existing.target,
          targetPort: existing.targetPort,
        },
        op.outgoingEdgeId,
      );
      if (!secondDecision.allowed) return { ok: false, message: secondDecision.message };
      return {
        ok: true,
        doc: {
          ...withFirst,
          edges: [...withFirst.edges, secondDecision.edge],
        },
      };
    }
    case "group-nodes": {
      const requested = new Set(op.nodeIds);
      const members = doc.nodes.filter((node) => requested.has(node.id) && node.type !== "group");
      if (members.length === 0) return { ok: false, message: "Select at least one node to group." };
      const capacity = decideCanvasMutationCapacity(doc.nodes.length, doc.edges.length, 1, 0);
      if (!capacity.allowed) return { ok: false, message: capacity.message! };
      if (existingElementIds(doc).has(op.groupId)) {
        return { ok: false, message: "A group with that id already exists." };
      }
      const byId = new Map(doc.nodes.map((node) => [node.id, node]));
      let minX = Infinity;
      let minY = Infinity;
      let maxX = -Infinity;
      let maxY = -Infinity;
      const memberAbs = new Map<string, WorkflowPosition>();
      for (const member of members) {
        const abs = absoluteNodePosition(member, byId);
        const size = effectiveNodeSize(member, op.measured);
        memberAbs.set(member.id, abs);
        minX = Math.min(minX, abs.x);
        minY = Math.min(minY, abs.y);
        maxX = Math.max(maxX, abs.x + size.width);
        maxY = Math.max(maxY, abs.y + size.height);
      }
      const groupPos = boundedCanvasPosition({ x: Math.round(minX - GROUP_PAD_X), y: Math.round(minY - GROUP_PAD_TOP) });
      const groupDims = clampNodeDimensions(
        {
          width: Math.round(maxX - minX + GROUP_PAD_X * 2),
          height: Math.round(maxY - minY + GROUP_PAD_TOP + GROUP_PAD_BOTTOM),
        },
        "group",
      );
      const cleanLabel = op.label ? boundedNodeLabel(op.label).trim() : "Group";
      const color: WorkflowGroupColor =
        op.color && (WORKFLOW_GROUP_COLORS as readonly string[]).includes(op.color) ? op.color : "neutral";
      const groupNode: GroupNode = {
        id: op.groupId,
        type: "group",
        position: groupPos,
        dimensions: groupDims,
        data: { label: cleanLabel || "Group", color },
      };
      const updatedNodes = doc.nodes.map((node) => {
        const abs = memberAbs.get(node.id);
        if (!abs) return node;
        return {
          ...node,
          parentId: op.groupId,
          position: boundedCanvasPosition({
            x: Math.round(abs.x - groupPos.x),
            y: Math.round(abs.y - groupPos.y),
          }),
        } as WorkflowNode;
      });
      return { ok: true, doc: { ...doc, nodes: [groupNode, ...updatedNodes] } };
    }
    case "ungroup-nodes": {
      const group = doc.nodes.find((node) => node.id === op.groupId && node.type === "group");
      if (!group) return { ok: false, message: "That group is no longer available." };
      const nodes = doc.nodes
        .filter((node) => node.id !== group.id)
        .map((node) => {
          if (node.parentId !== group.id) return node;
          const { parentId: _detached, ...rest } = node;
          return {
            ...rest,
            position: boundedCanvasPosition({
              x: node.position.x + group.position.x,
              y: node.position.y + group.position.y,
            }),
          } as WorkflowNode;
        });
      return { ok: true, doc: { ...doc, nodes } };
    }
    case "set-node-parent": {
      const byId = new Map(doc.nodes.map((node) => [node.id, node]));
      const target = byId.get(op.nodeId);
      if (!target) return { ok: false, message: "That node is no longer available." };
      if (target.type === "group") return { ok: false, message: "Groups cannot be nested inside another group." };
      if (op.parentId !== null) {
        const parent = byId.get(op.parentId);
        if (!parent || parent.type !== "group" || parent.id === target.id) {
          return { ok: false, message: "That group is no longer available." };
        }
        const abs = absoluteNodePosition(target, byId);
        const nextPos = op.position
          ? boundedCanvasPosition(op.position)
          : boundedCanvasPosition({ x: abs.x - parent.position.x, y: abs.y - parent.position.y });
        return replaceNode(doc, op.nodeId, (node) => ({ ...node, parentId: parent.id, position: nextPos }) as WorkflowNode);
      }
      const abs = absoluteNodePosition(target, byId);
      const nextPos = op.position ? boundedCanvasPosition(op.position) : boundedCanvasPosition(abs);
      return replaceNode(doc, op.nodeId, (node) => {
        const { parentId: _detached, ...rest } = node;
        return { ...rest, position: nextPos } as WorkflowNode;
      });
    }
    case "nudge-nodes": {
      if (!Number.isFinite(op.dx) || !Number.isFinite(op.dy) || (op.dx === 0 && op.dy === 0)) return { ok: true, doc };
      const selectedSet = new Set(op.nodeIds);
      const selectedGroups = new Set(
        doc.nodes.filter((node) => node.type === "group" && selectedSet.has(node.id)).map((node) => node.id),
      );
      let movedAny = false;
      const nodes = doc.nodes.map((node) => {
        if (!selectedSet.has(node.id)) return node;
        // Moving a parent group already moves its children; avoid double-nudging grouped children.
        if (node.parentId && selectedGroups.has(node.parentId)) return node;
        movedAny = true;
        return {
          ...node,
          position: boundedCanvasPosition({ x: node.position.x + op.dx, y: node.position.y + op.dy }),
        };
      });
      return movedAny ? { ok: true, doc: { ...doc, nodes } } : { ok: true, doc };
    }
    case "auto-arrange": {
      if (doc.nodes.length === 0) return { ok: true, doc };
      const byId = new Map(doc.nodes.map((node) => [node.id, node]));
      const groups = doc.nodes.filter((node): node is GroupNode => node.type === "group");
      const groupIds = new Set(groups.map((group) => group.id));
      const childrenByGroup = new Map<string, WorkflowNode[]>();
      for (const group of groups) childrenByGroup.set(group.id, []);
      for (const node of doc.nodes) {
        if (node.type !== "group" && node.parentId && groupIds.has(node.parentId)) {
          childrenByGroup.get(node.parentId)!.push(node);
        }
      }

      const childPositions = new Map<string, WorkflowPosition>();
      const groupDimensions = new Map<string, WorkflowNodeDimensions>();
      for (const group of groups) {
        const children = childrenByGroup.get(group.id)!;
        if (children.length === 0) {
          groupDimensions.set(group.id, effectiveNodeSize(group, op.measured));
          continue;
        }
        const arranged = layoutColumnCluster(
          children.map((child) => child.id),
          doc.edges,
          (id) => effectiveNodeSize(byId.get(id)!, op.measured),
          (id) => byId.get(id)!.position.y,
          {
            startX: GROUP_PAD_X,
            startY: GROUP_PAD_TOP,
            horizontalGap: AUTO_ARRANGE_HORIZONTAL_GAP,
            verticalGap: AUTO_ARRANGE_VERTICAL_GAP,
          },
        );
        let maxRight = 0;
        let maxBottom = 0;
        for (const child of children) {
          const pos = arranged.get(child.id)!;
          const size = effectiveNodeSize(child, op.measured);
          childPositions.set(child.id, pos);
          maxRight = Math.max(maxRight, pos.x + size.width);
          maxBottom = Math.max(maxBottom, pos.y + size.height);
        }
        groupDimensions.set(
          group.id,
          clampNodeDimensions(
            { width: maxRight + GROUP_PAD_X, height: maxBottom + GROUP_PAD_BOTTOM },
            "group",
          ),
        );
      }

      const topLevelIds = doc.nodes
        .filter((node) => node.type === "group" || !node.parentId || !groupIds.has(node.parentId))
        .map((node) => node.id);
      const ownerOf = (nodeId: string): string => {
        const candidate = byId.get(nodeId);
        if (candidate && candidate.type !== "group" && candidate.parentId && groupIds.has(candidate.parentId)) {
          return candidate.parentId;
        }
        return nodeId;
      };
      const liftedEdges: WorkflowEdge[] = doc.edges.map((edge) => ({
        ...edge,
        source: ownerOf(edge.source),
        target: ownerOf(edge.target),
      }));

      const topPositions = layoutColumnCluster(
        topLevelIds,
        liftedEdges,
        (id) => groupDimensions.get(id) ?? effectiveNodeSize(byId.get(id)!, op.measured),
        (id) => byId.get(id)!.position.y,
        {
          startX: 80,
          startY: 80,
          horizontalGap: AUTO_ARRANGE_HORIZONTAL_GAP,
          verticalGap: AUTO_ARRANGE_VERTICAL_GAP,
        },
      );

      const nodes = doc.nodes.map((node) => {
        if (node.type === "group") {
          const pos = topPositions.get(node.id) ?? node.position;
          const dims = groupDimensions.get(node.id);
          return { ...node, position: pos, ...(dims ? { dimensions: dims } : {}) };
        }
        const childPos = childPositions.get(node.id);
        if (childPos) return { ...node, position: childPos };
        const topPos = topPositions.get(node.id);
        return topPos ? { ...node, position: topPos } : node;
      });
      return { ok: true, doc: { ...doc, nodes } };
    }
    case "set-prompt":
      return replaceNode(doc, op.nodeId, (node) => (node.type === "prompt" ? { ...node, data: { text: boundedPromptText(op.text) } } : null));
    case "set-model":
      return replaceNode(doc, op.nodeId, (node) =>
        node.type === "generate-image" ? { ...node, data: { ...node.data, model: { ...op.model } } } : null,
      );
    case "set-node-params":
      return replaceNode(doc, op.nodeId, (node) =>
        node.type === "generate-image"
          ? { ...node, data: applyGenerateImageParamsPatch(node.data, op.params) }
          : null,
      );
    case "set-image":
      return replaceNode(doc, op.nodeId, (node) =>
        node.type === "image-input"
          ? { ...node, data: { ...node.data, assetId: op.assetId }, ...(op.dimensions ? { dimensions: op.dimensions } : {}) }
          : null,
      );
    case "clear-image":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "image-input") return null;
        const { assetId: _removed, ...restData } = node.data;
        const { dimensions: _dims, ...restNode } = node;
        return { ...restNode, data: restData };
      });
    case "set-compare-mode":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "image-compare") return null;
        if (!(IMAGE_COMPARE_MODES as readonly string[]).includes(op.mode)) return null;
        return { ...node, data: { ...node.data, mode: op.mode } };
      });
    case "set-annotation":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "annotation") return null;
        const next: AnnotationNodeData = { ...node.data };
        if (op.clearAsset) {
          delete next.annotatedAssetId;
          delete next.strokesJson;
        }
        if (op.annotatedAssetId !== undefined) {
          next.annotatedAssetId = op.annotatedAssetId;
        }
        if (op.strokesJson !== undefined) {
          const bounded = boundedUtf8Text(op.strokesJson, IMAGE_WORKFLOW_LIMITS.maxStrokesJsonBytes);
          if (bounded.length > 0) next.strokesJson = bounded;
          else delete next.strokesJson;
        }
        if (op.mode !== undefined && (ANNOTATION_MODES as readonly string[]).includes(op.mode)) {
          next.mode = op.mode;
        }
        return { ...node, data: next };
      });
    case "set-llm-prompt":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "llm-prompt") return null;
        const next: LlmPromptNodeData = { ...node.data };
        if ("preset" in op.patch) {
          if (op.patch.preset && (LLM_PROMPT_PRESETS as readonly string[]).includes(op.patch.preset)) {
            next.preset = op.patch.preset;
          } else {
            delete next.preset;
          }
        }
        if ("systemPrompt" in op.patch) {
          if (typeof op.patch.systemPrompt === "string" && op.patch.systemPrompt.length > 0) {
            next.systemPrompt = boundedUtf8Text(op.patch.systemPrompt, IMAGE_WORKFLOW_LIMITS.maxLlmSystemPromptBytes);
          } else {
            delete next.systemPrompt;
          }
        }
        if ("model" in op.patch) {
          if (op.patch.model) {
            next.model = { provider: op.patch.model.provider, id: op.patch.model.id };
          } else {
            delete next.model;
          }
        }
        if ("lastOutput" in op.patch) {
          if (typeof op.patch.lastOutput === "string" && op.patch.lastOutput.length > 0) {
            next.lastOutput = boundedUtf8Text(op.patch.lastOutput, IMAGE_WORKFLOW_LIMITS.maxLlmLastOutputBytes);
          } else {
            delete next.lastOutput;
          }
        }
        return { ...node, data: next };
      });
    case "set-prompt-list":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "prompt-list") return null;
        const clamped = op.items
          .slice(0, IMAGE_WORKFLOW_LIMITS.maxPromptListItems)
          .map((item) => boundedUtf8Text(item, IMAGE_WORKFLOW_LIMITS.maxPromptListItemBytes));
        const items = clamped.length > 0 ? clamped : [""];
        return { ...node, data: { ...node.data, items } };
      });
    case "set-group":
      return replaceNode(doc, op.nodeId, (node) => {
        if (node.type !== "group") return null;
        const next: GroupNodeData = { ...node.data };
        if ("label" in op.patch) {
          const clean = typeof op.patch.label === "string" ? boundedNodeLabel(op.patch.label) : "";
          if (clean.length > 0) next.label = clean;
          else delete next.label;
        }
        if ("color" in op.patch) {
          if (op.patch.color && (WORKFLOW_GROUP_COLORS as readonly string[]).includes(op.patch.color)) {
            next.color = op.patch.color;
          } else {
            delete next.color;
          }
        }
        if ("collapsed" in op.patch) {
          if (typeof op.patch.collapsed === "boolean") next.collapsed = op.patch.collapsed;
          else delete next.collapsed;
        }
        if ("locked" in op.patch) {
          if (op.patch.locked === true) next.locked = true;
          else delete next.locked;
        }
        return { ...node, data: next };
      });
    case "set-title": {
      const title = boundedNodeLabel(op.title, IMAGE_WORKFLOW_LIMITS.maxTitleLength);
      return title.trim() ? { ok: true, doc: { ...doc, title } } : { ok: false, message: "Give the workflow a name." };
    }
  }
}

export interface EditorSession {
  history: EditorHistory<WorkflowDocV1>;
  viewport?: WorkflowViewport;
  message: string | null;
  /** Consecutive typing in one prompt coalesces into a single undo step. */
  lastEdit: string | null;
}

export type SessionAction =
  | { type: "op"; op: EditorOp }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "viewport"; viewport: WorkflowViewport }
  | { type: "dismiss" };

export function createSession(doc: WorkflowDocV1): EditorSession {
  return { history: createEditorHistory(doc), ...(doc.viewport ? { viewport: doc.viewport } : {}), message: null, lastEdit: null };
}

export function sessionReducer(state: EditorSession, action: SessionAction): EditorSession {
  switch (action.type) {
    case "op": {
      const result = applyEditorOp(state.history.present, action.op);
      if (!result.ok) return { ...state, message: result.message };
      if (result.doc === state.history.present) return { ...state, message: null };
      let edit: string | null = null;
      if (action.op.type === "set-prompt") {
        edit = `prompt:${action.op.nodeId}`;
      } else if (
        action.op.type === "set-node-params" &&
        Object.keys(action.op.params).length === 1 &&
        "negativePrompt" in action.op.params
      ) {
        edit = `neg-prompt:${action.op.nodeId}`;
      } else if (
        action.op.type === "set-llm-prompt" &&
        Object.keys(action.op.patch).length === 1 &&
        "systemPrompt" in action.op.patch
      ) {
        edit = `llm-system:${action.op.nodeId}`;
      } else if (action.op.type === "set-prompt-list" && action.op.coalesce) {
        edit = `prompt-list:${action.op.nodeId}`;
      } else if (
        action.op.type === "set-group" &&
        action.op.coalesce &&
        Object.keys(action.op.patch).length === 1 &&
        "label" in action.op.patch
      ) {
        edit = `group-label:${action.op.nodeId}`;
      } else if (action.op.type === "move-nodes") {
        edit = "move-nodes";
      } else if (action.op.type === "set-node-parent" && action.op.coalesceWithMove && state.lastEdit === "move-nodes") {
        edit = "move-nodes";
      }
      const coalesce =
        edit !== null &&
        edit === state.lastEdit &&
        !(action.op.type === "move-nodes");
      const history = coalesce ? { ...state.history, present: result.doc } : commitEditorHistory(state.history, result.doc);
      return { ...state, history, message: null, lastEdit: edit };
    }
    case "undo":
      return { ...state, history: undoEditorHistory(state.history), message: null, lastEdit: null };
    case "redo":
      return { ...state, history: redoEditorHistory(state.history), message: null, lastEdit: null };
    case "viewport":
      return { ...state, viewport: boundedViewport(action.viewport) };
    case "dismiss":
      return { ...state, message: null };
  }
}

export function documentToSave(state: EditorSession): WorkflowDocV1 {
  return { ...state.history.present, ...(state.viewport ? { viewport: state.viewport } : {}) };
}

export type SaveOutcome =
  | { ok: true; revision: number }
  | { ok: false; reason: "conflict" | "invalid" | "not-found"; issues?: string[] };

export interface AutosaveState {
  dirty: boolean;
  saving: boolean;
  conflict: boolean;
  /** The workflow no longer exists; nothing more can be saved to it. */
  deleted: boolean;
  error: string | null;
}

export interface Autosave {
  schedule(doc: WorkflowDocV1): void;
  flush(): Promise<{ ok: boolean; revision: number }>;
  dispose(): void;
}

export function createAutosave(options: {
  delayMs: number;
  baseRevision: number;
  save(document: WorkflowDocV1, baseRevision: number): Promise<SaveOutcome>;
  onState(state: AutosaveState): void;
  setTimer?: (callback: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}): Autosave {
  const setTimer = options.setTimer ?? ((callback: () => void, ms: number) => setTimeout(callback, ms));
  const clearTimer = options.clearTimer ?? ((handle: unknown) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  let base = options.baseRevision;
  let pending: WorkflowDocV1 | null = null;
  let timer: unknown = null;
  let inFlight: Promise<void> | null = null;
  let disposed = false;
  let state: AutosaveState = { dirty: false, saving: false, conflict: false, deleted: false, error: null };
  const publish = (patch: Partial<AutosaveState>) => {
    state = { ...state, ...patch };
    options.onState(state);
  };
  const cancelTimer = () => {
    if (timer === null) return;
    clearTimer(timer);
    timer = null;
  };

  const saveOnce = async (): Promise<void> => {
    while (inFlight) await inFlight;
    if (!pending || state.conflict || state.deleted || disposed) return;
    const document = pending;
    pending = null;
    // Claim the in-flight slot before calling save: a save that throws synchronously still
    // releases it, so later flushes never wait on a slot nobody will clear.
    let release!: () => void;
    const attempt = new Promise<void>((resolve) => (release = resolve));
    inFlight = attempt;
    // A retry starts clean; a failure publishes its reason again when it ends.
    publish({ saving: true, error: null });
    try {
      const result = await options.save({ ...document, revision: base }, base);
      if (result.ok) {
        base = result.revision;
        publish({ error: null });
      } else {
        // Keep the edit: closing now must still warn that it is unsaved.
        pending ??= document;
        if (result.reason === "invalid") publish({ error: result.issues?.[0] ?? "This workflow could not be saved." });
        else if (result.reason === "not-found") publish({ deleted: true });
        else publish({ conflict: true });
      }
    } catch (error) {
      pending ??= document;
      publish({ error: error instanceof Error && error.message ? error.message : "Saving failed." });
    } finally {
      if (inFlight === attempt) inFlight = null;
      publish({ saving: false, dirty: pending !== null });
      release();
    }
  };

  return {
    schedule(document) {
      if (state.conflict || state.deleted || disposed) return;
      pending = document;
      publish({ dirty: true });
      cancelTimer();
      timer = setTimer(() => {
        timer = null;
        void saveOnce();
      }, options.delayMs);
    },
    async flush() {
      cancelTimer();
      while (pending && !state.conflict && !state.deleted && !disposed) {
        await saveOnce();
        if (state.error !== null && pending) break; // a failing transport must not spin
      }
      while (inFlight) await inFlight;
      return { ok: !state.conflict && !state.deleted && !state.dirty && state.error === null, revision: base };
    },
    dispose() {
      disposed = true;
      cancelTimer();
    },
  };
}
