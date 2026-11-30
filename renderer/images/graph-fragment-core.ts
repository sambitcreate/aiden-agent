// Electron-free graph authoring helpers: copy/paste/duplicate fragments,
// drop-edge compatible node creation, and editor keyboard shortcut resolution.
import type { CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import { IMAGE_NODE_DEFINITIONS, canConnectImagePorts, imageNodePorts } from "../shared/images/ports";
import {
  IMAGE_NODE_TYPES,
  type ImageModelRef,
  type ImageNodeType,
  type WorkflowDocV1,
  type WorkflowEdge,
  type WorkflowNode,
  type WorkflowPosition,
} from "../shared/images/schema";
import { boundedCanvasPosition } from "./editor-core";
import { createWorkflowNode } from "./nodes/registry";

export interface GraphFragment {
  nodes: WorkflowNode[];
  edges: WorkflowEdge[];
}

export const PASTE_STEP_OFFSET: Readonly<WorkflowPosition> = Object.freeze({ x: 32, y: 32 });

function cloneNode(node: WorkflowNode): WorkflowNode {
  const base = {
    id: node.id,
    position: { ...node.position },
    ...(node.title !== undefined ? { title: node.title } : {}),
    ...(node.dimensions !== undefined ? { dimensions: { ...node.dimensions } } : {}),
    ...(node.parentId !== undefined ? { parentId: node.parentId } : {}),
  };
  switch (node.type) {
    case "prompt":
      return { ...base, type: "prompt", data: { text: node.data.text } };
    case "image-input":
      return { ...base, type: "image-input", data: { ...node.data } };
    case "generate-image":
      return {
        ...base,
        type: "generate-image",
        data: {
          ...node.data,
          ...(node.data.model ? { model: { ...node.data.model } } : {}),
        },
      };
    case "output":
      return { ...base, type: "output", data: { ...node.data } };
    case "image-compare":
      return { ...base, type: "image-compare", data: { ...node.data } };
    case "annotation":
      return { ...base, type: "annotation", data: { ...node.data } };
    case "llm-prompt":
      return {
        ...base,
        type: "llm-prompt",
        data: {
          ...node.data,
          ...(node.data.model ? { model: { ...node.data.model } } : {}),
        },
      };
    case "prompt-list":
      return { ...base, type: "prompt-list", data: { ...node.data, items: [...node.data.items] } };
    case "group":
      return { ...base, type: "group", data: { ...node.data } };
  }
}

/**
 * Extracts the selected nodes and every edge connecting two selected nodes into a
 * self-contained fragment. Returns null when no nodes are selected.
 * Selected children whose parent group is not also selected are detached and converted
 * to absolute canvas coordinates so pasting/duplicating them stays near the source node.
 */
export function extractGraphFragment(
  doc: WorkflowDocV1,
  selectedIds: ReadonlySet<string>,
): GraphFragment | null {
  const byId = new Map(doc.nodes.map((node) => [node.id, node]));
  const selectedNodes = doc.nodes.filter((node) => selectedIds.has(node.id));
  if (selectedNodes.length === 0) return null;
  const included = new Set(selectedNodes.map((node) => node.id));
  const nodes = selectedNodes.map((node) => {
    const cloned = cloneNode(node);
    if (cloned.type !== "group" && cloned.parentId && !included.has(cloned.parentId)) {
      const parent = byId.get(cloned.parentId);
      const { parentId: _detached, ...withoutParent } = cloned;
      if (parent && parent.type === "group") {
        return {
          ...withoutParent,
          position: boundedCanvasPosition({
            x: cloned.position.x + parent.position.x,
            y: cloned.position.y + parent.position.y,
          }),
        } as WorkflowNode;
      }
      return withoutParent as WorkflowNode;
    }
    return cloned;
  });
  const edges = doc.edges
    .filter((edge) => included.has(edge.source) && included.has(edge.target))
    .map((edge) => ({ ...edge }));
  return { nodes, edges };
}

/**
 * Materializes a copied fragment with fresh IDs and translated positions, remapping
 * all internal edges to the newly generated node IDs.
 */
export function instantiateGraphFragment(
  fragment: GraphFragment,
  options: { offset?: WorkflowPosition; nextId(): string },
): GraphFragment {
  const offset = options.offset ?? PASTE_STEP_OFFSET;
  const idMap = new Map<string, string>();
  for (const node of fragment.nodes) {
    idMap.set(node.id, options.nextId());
  }
  const nodes = fragment.nodes.map((node) => {
    const freshId = idMap.get(node.id)!;
    const cloned = cloneNode(node);
    const remappedParent = cloned.parentId ? idMap.get(cloned.parentId) : undefined;
    const { parentId: _oldParent, ...withoutParent } = cloned;
    return {
      ...withoutParent,
      id: freshId,
      ...(remappedParent ? { parentId: remappedParent } : {}),
      // Children inside a copied group already move with their parent group, so keep relative coords.
      position: remappedParent
        ? boundedCanvasPosition(cloned.position)
        : boundedCanvasPosition({
            x: cloned.position.x + offset.x,
            y: cloned.position.y + offset.y,
          }),
    } as WorkflowNode;
  });
  const edges: WorkflowEdge[] = [];
  for (const edge of fragment.edges) {
    const source = idMap.get(edge.source);
    const target = idMap.get(edge.target);
    if (!source || !target) continue;
    edges.push({
      id: options.nextId(),
      source,
      sourcePort: edge.sourcePort,
      target,
      targetPort: edge.targetPort,
    });
  }
  return { nodes, edges };
}

export interface DropEdgeOrigin {
  nodeId: string;
  portId: string;
  handleType: "source" | "target";
}

export interface DropNodeOption {
  nodeType: ImageNodeType;
  label: string;
  portId: string;
  portLabel: string;
}

/**
 * Returns every node type + port pair that can legally connect to an edge dragged from
 * `origin` and dropped onto empty canvas.
 */
export function compatibleDropNodeOptions(
  sourceNodeType: ImageNodeType,
  portId: string,
  handleType: "source" | "target",
): DropNodeOption[] {
  const originPorts = imageNodePorts({ type: sourceNodeType }, handleType === "source" ? "outputs" : "inputs");
  const originPort = originPorts.find((candidate) => candidate.id === portId);
  if (!originPort) return [];

  const options: DropNodeOption[] = [];
  for (const candidateType of IMAGE_NODE_TYPES) {
    const targetPorts = imageNodePorts({ type: candidateType }, handleType === "source" ? "inputs" : "outputs");
    for (const candidatePort of targetPorts) {
      const compatible =
        handleType === "source"
          ? canConnectImagePorts(originPort, candidatePort)
          : canConnectImagePorts(candidatePort, originPort);
      if (compatible) {
        options.push({
          nodeType: candidateType,
          label: IMAGE_NODE_DEFINITIONS[candidateType].title,
          portId: candidatePort.id,
          portLabel: candidatePort.label,
        });
      }
    }
  }
  return options;
}

/**
 * Builds the single-node + single-edge fragment to create and auto-wire a node chosen from
 * the drop-edge menu.
 */
export function buildDropNodeFragment(
  origin: DropEdgeOrigin,
  option: DropNodeOption,
  position: WorkflowPosition,
  defaultModel: ImageModelRef | undefined,
  nextId: () => string,
): GraphFragment {
  const nodeId = nextId();
  const node = createWorkflowNode(option.nodeType, nodeId, boundedCanvasPosition(position), defaultModel);
  const edge: WorkflowEdge =
    origin.handleType === "source"
      ? {
          id: nextId(),
          source: origin.nodeId,
          sourcePort: origin.portId,
          target: nodeId,
          targetPort: option.portId,
        }
      : {
          id: nextId(),
          source: nodeId,
          sourcePort: option.portId,
          target: origin.nodeId,
          targetPort: origin.portId,
        };
  return { nodes: [node], edges: [edge] };
}

/**
 * Computes the offset required to anchor a copied fragment's top-left corner at `target`.
 */
export function fragmentOffsetToPosition(
  fragment: GraphFragment,
  target: WorkflowPosition,
): WorkflowPosition {
  const includedIds = new Set(fragment.nodes.map((node) => node.id));
  const roots = fragment.nodes.filter((node) => !node.parentId || !includedIds.has(node.parentId));
  if (roots.length === 0) return PASTE_STEP_OFFSET;
  let minX = Infinity;
  let minY = Infinity;
  for (const node of roots) {
    minX = Math.min(minX, node.position.x);
    minY = Math.min(minY, node.position.y);
  }
  return { x: Math.round(target.x - minX), y: Math.round(target.y - minY) };
}

export interface EdgeInsertOption {
  nodeType: "llm-prompt" | "annotation";
  label: string;
  incomingPort: string;
  outgoingPort: string;
}

const EDGE_INSERT_CANDIDATES: readonly EdgeInsertOption[] = [
  { nodeType: "llm-prompt", label: "Insert LLM Prompt", incomingPort: "prompt", outgoingPort: "text" },
  { nodeType: "annotation", label: "Insert Annotation", incomingPort: "source", outgoingPort: "image" },
];

/**
 * Returns the compatible pass-through nodes that can split `edge` (Insert LLM Prompt for text
 * wires, Insert Annotation for image/images wires) based on live port compatibility.
 */
export function compatibleEdgeInsertOptions(doc: WorkflowDocV1, edge: WorkflowEdge): EdgeInsertOption[] {
  const sourceNode = doc.nodes.find((node) => node.id === edge.source);
  const targetNode = doc.nodes.find((node) => node.id === edge.target);
  if (!sourceNode || !targetNode) return [];
  const sourcePort = imageNodePorts(sourceNode, "outputs").find((port) => port.id === edge.sourcePort);
  const targetPort = imageNodePorts(targetNode, "inputs").find((port) => port.id === edge.targetPort);
  if (!sourcePort || !targetPort) return [];

  const options: EdgeInsertOption[] = [];
  for (const candidate of EDGE_INSERT_CANDIDATES) {
    const inPort = imageNodePorts({ type: candidate.nodeType }, "inputs").find((p) => p.id === candidate.incomingPort);
    const outPort = imageNodePorts({ type: candidate.nodeType }, "outputs").find((p) => p.id === candidate.outgoingPort);
    if (!inPort || !outPort) continue;
    if (canConnectImagePorts(sourcePort, inPort) && canConnectImagePorts(outPort, targetPort)) {
      options.push(candidate);
    }
  }
  return options;
}

export type EditorCanvasCommand = "undo" | "redo" | "copy" | "duplicate" | "select-all";

/**
 * Resolves workflow-editor keyboard shortcuts on the focused canvas region.
 * Never triggers while typing in an editable control or during IME composition.
 * Cmd/Ctrl+V is intentionally left to the native `paste` event so clipboard images
 * and copied node fragments share one paste pipeline.
 */
export function resolveEditorCanvasKey(
  event: CanvasKeyEvent,
  context: { editable: boolean; disabled?: boolean },
): EditorCanvasCommand | null {
  if (context.editable || context.disabled || event.isComposing || event.altKey) return null;
  const primary = event.metaKey || event.ctrlKey;
  if (!primary) return null;
  const lower = event.key.toLowerCase();
  if (lower === "z" || event.code === "KeyZ") {
    return event.shiftKey ? "redo" : "undo";
  }
  if ((lower === "y" || event.code === "KeyY") && event.ctrlKey && !event.metaKey && !event.shiftKey) {
    return "redo";
  }
  if (event.repeat || event.shiftKey) return null;
  if (lower === "c" || event.code === "KeyC") return "copy";
  if (lower === "d" || event.code === "KeyD") return "duplicate";
  if (lower === "a" || event.code === "KeyA") return "select-all";
  return null;
}

export const NUDGE_STEP = 12;
export const NUDGE_STEP_SHIFT = 48;

/**
 * Resolves arrow-key node nudging (`12px`, or `48px` with Shift) outside editable controls.
 */
export function resolveNudgeDelta(
  event: CanvasKeyEvent,
  context: { editable: boolean; disabled?: boolean },
): { dx: number; dy: number } | null {
  if (context.editable || context.disabled || event.isComposing || event.metaKey || event.ctrlKey || event.altKey) {
    return null;
  }
  const step = event.shiftKey ? NUDGE_STEP_SHIFT : NUDGE_STEP;
  switch (event.key) {
    case "ArrowUp":
      return { dx: 0, dy: -step };
    case "ArrowDown":
      return { dx: 0, dy: step };
    case "ArrowLeft":
      return { dx: -step, dy: 0 };
    case "ArrowRight":
      return { dx: step, dy: 0 };
    default:
      return null;
  }
}
