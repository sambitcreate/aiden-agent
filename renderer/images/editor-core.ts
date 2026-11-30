import { canConnectImagePorts, imageNodePorts, validateWorkflowGraph } from "../shared/images/ports";
import {
  IMAGE_OUTPUT_FORMATS,
  IMAGE_WORKFLOW_LIMITS,
  type GenerateImageNodeData,
  type ImageGenerationCount,
  type ImageOutputFormat,
  type WorkflowDocV1,
  type WorkflowEdge,
  type WorkflowPosition,
  type WorkflowViewport,
} from "../shared/images/schema";

export interface CanvasConnectionIntent {
  source: string | null;
  sourcePort: string | null;
  target: string | null;
  targetPort: string | null;
}

export type CanvasConnectionDecision =
  | { allowed: true; edge: WorkflowEdge }
  | { allowed: false; message: string };

export function decideCanvasMutationCapacity(
  nodeCount: number,
  edgeCount: number,
  addedNodes: number,
  addedEdges: number,
): { allowed: boolean; message?: string } {
  if (nodeCount + addedNodes > IMAGE_WORKFLOW_LIMITS.maxNodes) {
    return { allowed: false, message: `Workflows are limited to ${IMAGE_WORKFLOW_LIMITS.maxNodes} nodes.` };
  }
  if (edgeCount + addedEdges > IMAGE_WORKFLOW_LIMITS.maxEdges) {
    return {
      allowed: false,
      message: `Workflows are limited to ${IMAGE_WORKFLOW_LIMITS.maxEdges.toLocaleString("en-US")} connections.`,
    };
  }
  return { allowed: true };
}

export function boundedCanvasPosition(position: WorkflowPosition): WorkflowPosition {
  const limit = IMAGE_WORKFLOW_LIMITS.positionLimit;
  const coordinate = (value: number) => (Number.isFinite(value) ? Math.max(-limit, Math.min(limit, value)) : 0);
  return { x: coordinate(position.x), y: coordinate(position.y) };
}

/** The saved viewport stays inside the schema's bounds, so a far pan or zoom never makes saving fail. */
export function boundedViewport(viewport: WorkflowViewport): WorkflowViewport {
  const { positionLimit: limit, minZoom, maxZoom } = IMAGE_WORKFLOW_LIMITS;
  const clamp = (value: number, min: number, max: number, fallback: number) =>
    Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : fallback;
  return { x: clamp(viewport.x, -limit, limit, 0), y: clamp(viewport.y, -limit, limit, 0), zoom: clamp(viewport.zoom, minZoom, maxZoom, 1) };
}

export function decideCanvasConnection(
  document: WorkflowDocV1,
  intent: CanvasConnectionIntent,
  edgeId: string,
  options?: { ignoreEdgeId?: string },
): CanvasConnectionDecision {
  const baseEdges = options?.ignoreEdgeId
    ? document.edges.filter((candidate) => candidate.id !== options.ignoreEdgeId)
    : document.edges;
  const capacity = decideCanvasMutationCapacity(document.nodes.length, baseEdges.length, 0, 1);
  if (!capacity.allowed) return { allowed: false, message: capacity.message! };
  if (!intent.source || !intent.sourcePort || !intent.target || !intent.targetPort) {
    return { allowed: false, message: "Choose a source and destination port." };
  }
  const source = document.nodes.find((node) => node.id === intent.source);
  const target = document.nodes.find((node) => node.id === intent.target);
  if (!source || !target) return { allowed: false, message: "That node is no longer available." };
  const sourcePort = imageNodePorts(source, "outputs").find((port) => port.id === intent.sourcePort);
  const targetPort = imageNodePorts(target, "inputs").find((port) => port.id === intent.targetPort);
  if (!sourcePort || !targetPort) return { allowed: false, message: "Connect an output port to an input port." };
  if (!canConnectImagePorts(sourcePort, targetPort)) {
    return { allowed: false, message: `${sourcePort.label} cannot connect to ${targetPort.label}.` };
  }
  const edge: WorkflowEdge = {
    id: edgeId,
    source: source.id,
    sourcePort: sourcePort.id,
    target: target.id,
    targetPort: targetPort.id,
  };
  const issues = validateWorkflowGraph({ ...document, edges: [...baseEdges, edge] });
  const introduced = issues.find((issue) => issue.edgeId === edge.id || issue.code === "cycle");
  return introduced ? { allowed: false, message: introduced.message } : { allowed: true, edge };
}

export interface EditorHistory<T> {
  past: readonly T[];
  present: T;
  future: readonly T[];
}

export function createEditorHistory<T>(present: T): EditorHistory<T> {
  return { past: [], present, future: [] };
}

export function commitEditorHistory<T>(history: EditorHistory<T>, next: T, limit = 50): EditorHistory<T> {
  return { past: [...history.past, history.present].slice(-limit), present: next, future: [] };
}

export function undoEditorHistory<T>(history: EditorHistory<T>): EditorHistory<T> {
  if (history.past.length === 0) return history;
  return {
    past: history.past.slice(0, -1),
    present: history.past[history.past.length - 1]!,
    future: [history.present, ...history.future],
  };
}

export function redoEditorHistory<T>(history: EditorHistory<T>): EditorHistory<T> {
  if (history.future.length === 0) return history;
  return { past: [...history.past, history.present], present: history.future[0]!, future: history.future.slice(1) };
}

const encoder = new TextEncoder();

/** Truncates to a UTF-8 byte limit without splitting a code point. */
export function boundedUtf8Text(value: string, maxBytes: number): string {
  if (encoder.encode(value).byteLength <= maxBytes) return value;
  let bytes = 0;
  let output = "";
  for (const character of value) {
    const size = encoder.encode(character).byteLength;
    if (bytes + size > maxBytes) break;
    bytes += size;
    output += character;
  }
  return output;
}

/** Truncates to the 16 KiB UTF-8 prompt bound without splitting a code point. */
export function boundedPromptText(value: string): string {
  return boundedUtf8Text(value, IMAGE_WORKFLOW_LIMITS.maxPromptBytes);
}

/** Strips disallowed control characters and bounds a node label to the schema length limit. */
export function boundedNodeLabel(value: string, maxLength = IMAGE_WORKFLOW_LIMITS.maxLabelLength): string {
  let clean = "";
  for (const character of value) {
    const code = character.charCodeAt(0);
    if ((code < 32 && code !== 9 && code !== 10 && code !== 13) || code === 127) continue;
    clean += character;
    if (clean.length >= maxLength) break;
  }
  return clean;
}

/** Computes a cursor-anchored viewport zoom for mouse wheel navigation mode. */
export function computeMouseWheelViewport(
  viewport: WorkflowViewport,
  deltaY: number,
  cursor: { x: number; y: number },
  bounds: { minZoom?: number; maxZoom?: number } = {},
): WorkflowViewport {
  const minZoom = bounds.minZoom ?? IMAGE_WORKFLOW_LIMITS.minZoom;
  const maxZoom = bounds.maxZoom ?? IMAGE_WORKFLOW_LIMITS.maxZoom;
  const currentZoom = Number.isFinite(viewport.zoom) && viewport.zoom > 0 ? viewport.zoom : 1;
  const factor = Math.pow(2, -deltaY * 0.002);
  const nextZoom = Math.max(minZoom, Math.min(maxZoom, currentZoom * factor));
  if (nextZoom === currentZoom) return viewport;
  const flowX = (cursor.x - viewport.x) / currentZoom;
  const flowY = (cursor.y - viewport.y) / currentZoom;
  return boundedViewport({
    x: cursor.x - flowX * nextZoom,
    y: cursor.y - flowY * nextZoom,
    zoom: nextZoom,
  });
}

export const GENERATE_ASPECT_RATIOS = ["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3", "21:9", "4:5", "5:4"] as const;
export const GENERATE_RESOLUTIONS = ["1K", "2K", "4K", "1024x1024", "1536x1024", "1024x1536"] as const;
export const GENERATE_QUALITIES = ["low", "medium", "high"] as const;
export const GENERATE_GUIDANCE_BOUNDS = Object.freeze({ min: 1, max: 20 } as const);
export const GENERATE_STEPS_BOUNDS = Object.freeze({ min: 1, max: 50 } as const);

export type GenerateImageParamsPatch = Partial<Omit<GenerateImageNodeData, "model">>;

function boundedParamLabel(value: string | undefined): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim().slice(0, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength);
  return trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Merges a parameter patch onto a Generate Image node's data while keeping every field inside
 * the strict workflow schema v1 bounds and omitting cleared optional fields.
 */
export function applyGenerateImageParamsPatch(
  current: GenerateImageNodeData,
  patch: GenerateImageParamsPatch,
): GenerateImageNodeData {
  const next: GenerateImageNodeData = { ...current };

  if ("count" in patch) {
    const raw = patch.count;
    if (typeof raw === "number" && Number.isFinite(raw)) {
      const clamped = Math.max(IMAGE_WORKFLOW_LIMITS.minCount, Math.min(IMAGE_WORKFLOW_LIMITS.maxCount, Math.trunc(raw)));
      next.count = clamped as ImageGenerationCount;
    } else {
      next.count = 1;
    }
  }

  if ("aspectRatio" in patch) {
    const value = boundedParamLabel(patch.aspectRatio);
    if (value !== undefined) next.aspectRatio = value;
    else delete next.aspectRatio;
  }

  if ("resolution" in patch) {
    const value = boundedParamLabel(patch.resolution);
    if (value !== undefined) next.resolution = value;
    else delete next.resolution;
  }

  if ("seed" in patch) {
    const raw = patch.seed;
    if (typeof raw === "number" && Number.isFinite(raw)) {
      next.seed = Math.max(0, Math.min(IMAGE_WORKFLOW_LIMITS.maxSeed, Math.trunc(raw)));
    } else {
      delete next.seed;
    }
  }

  if ("negativePrompt" in patch) {
    const raw = patch.negativePrompt;
    if (typeof raw === "string" && raw.length > 0) {
      next.negativePrompt = boundedPromptText(raw);
    } else {
      delete next.negativePrompt;
    }
  }

  if ("guidanceScale" in patch) {
    const raw = patch.guidanceScale;
    if (typeof raw === "number" && Number.isFinite(raw)) {
      next.guidanceScale = Math.max(0, Math.min(IMAGE_WORKFLOW_LIMITS.maxGuidanceScale, raw));
    } else {
      delete next.guidanceScale;
    }
  }

  if ("steps" in patch) {
    const raw = patch.steps;
    if (typeof raw === "number" && Number.isFinite(raw)) {
      next.steps = Math.max(IMAGE_WORKFLOW_LIMITS.minSteps, Math.min(IMAGE_WORKFLOW_LIMITS.maxSteps, Math.trunc(raw)));
    } else {
      delete next.steps;
    }
  }

  if ("outputFormat" in patch) {
    const raw = patch.outputFormat;
    if (raw !== undefined && (IMAGE_OUTPUT_FORMATS as readonly string[]).includes(raw)) {
      next.outputFormat = raw as ImageOutputFormat;
    } else {
      delete next.outputFormat;
    }
  }

  if ("quality" in patch) {
    const value = boundedParamLabel(patch.quality);
    if (value !== undefined) next.quality = value;
    else delete next.quality;
  }

  return next;
}

/** Counts how many advanced generation parameters differ from their Auto/unset defaults. */
export function countNonDefaultAdvancedParams(data: GenerateImageNodeData | undefined): number {
  if (!data) return 0;
  let count = 0;
  if (data.resolution !== undefined && data.resolution.trim().length > 0) count += 1;
  if (data.seed !== undefined) count += 1;
  if (data.negativePrompt !== undefined && data.negativePrompt.trim().length > 0) count += 1;
  if (data.guidanceScale !== undefined) count += 1;
  if (data.steps !== undefined) count += 1;
  if (data.outputFormat !== undefined) count += 1;
  if (data.quality !== undefined && data.quality.trim().length > 0) count += 1;
  return count;
}

/** Produces a uniform uint32 seed inside the workflow schema range. */
export function randomSeed(): number {
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buffer = new Uint32Array(1);
    crypto.getRandomValues(buffer);
    return buffer[0]!;
  }
  return Math.floor(Math.random() * (IMAGE_WORKFLOW_LIMITS.maxSeed + 1));
}
