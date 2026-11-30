// External workflow JSON -> Aiden WorkflowDocV1 converter. Electron-free: extracts
// embedded data-URL images for the caller to import into StudioAssetStore.
import { isRecord } from "../../../main/shared/guards.js";
import { canConnectImagePorts, imageNodePorts, validateWorkflowGraph } from "./ports.js";
import { parsePromptListFromText, PROMPT_LIST_MAX_ITEM_BYTES, PROMPT_LIST_MAX_ITEMS, truncateUtf8, utf8ByteLength } from "./prompt-list.js";
import type { ImageMediaType } from "./run-types.js";
import {
  IMAGE_COMPARE_MODES,
  IMAGE_OUTPUT_FORMATS,
  IMAGE_WORKFLOW_ID_PATTERN,
  IMAGE_WORKFLOW_LIMITS,
  IMAGE_WORKFLOW_SCHEMA_VERSION,
  LLM_PROMPT_PRESETS,
  WORKFLOW_GROUP_COLORS,
  type GenerateImageNodeData,
  type ImageCompareMode,
  type ImageGenerationCount,
  type ImageModelRef,
  type ImageOutputFormat,
  type LlmPromptPreset,
  type WorkflowDocV1,
  type WorkflowEdge,
  type WorkflowGroupColor,
  type WorkflowNode,
  type WorkflowViewport,
} from "./schema.js";

export interface EmbeddedImportImage {
  nodeId: string;
  field: "assetId" | "annotatedAssetId";
  mimeType: ImageMediaType;
  base64: string;
}

export interface ExternalWorkflowImportOptions {
  /** Fallback image model when an imported generator node names no recognizable model. */
  defaultModel?: ImageModelRef;
  /** Deterministic ID generator for tests; defaults to sequential ids. */
  nextId?: () => string;
}

export type ExternalWorkflowImportResult =
  | {
      ok: true;
      document: Omit<WorkflowDocV1, "id" | "revision" | "createdAt" | "updatedAt">;
      embeddedImages: EmbeddedImportImage[];
      warnings: string[];
    }
  | { ok: false; message: string };

const DATA_URL_IMAGE = /^data:(image\/(?:png|jpeg|jpg|webp));base64,([A-Za-z0-9+/=\r\n]+)$/iu;

function cleanLabel(value: unknown, maxLength: number): string | undefined {
  if (typeof value !== "string") return undefined;
  let cleaned = "";
  for (const ch of value) {
    const code = ch.charCodeAt(0);
    if ((code < 32 && code !== 9) || code === 127) continue;
    cleaned += ch;
  }
  const trimmed = cleaned.trim();
  if (!trimmed) return undefined;
  return trimmed.slice(0, maxLength);
}

function clampFinite(value: unknown, min: number, max: number, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, value));
}

function parseDataUrl(value: unknown): { mimeType: ImageMediaType; base64: string } | undefined {
  if (typeof value !== "string") return undefined;
  const match = DATA_URL_IMAGE.exec(value.trim());
  if (!match) return undefined;
  const rawMime = match[1]!.toLowerCase();
  const mimeType: ImageMediaType = rawMime === "image/jpg" ? "image/jpeg" : (rawMime as ImageMediaType);
  return { mimeType, base64: match[2]!.replace(/\s+/gu, "") };
}

const FAL_OWNER_PREFIXES = [
  "fal-ai/",
  "blackforestlabs/",
  "alibaba/",
  "ideogram/",
  "krea/",
  "microsoft/",
  "meta/",
] as const;

const FAL_MULTISEGMENT_PREFIXES = [
  "bytedance/",
  "xai/",
  "bria/",
  "google/",
  "openai/",
] as const;

const REPLICATE_OWNER_PREFIXES = [
  "black-forest-labs/",
  "stability-ai/",
  "ideogram-ai/",
  "recraft-ai/",
  "bytedance/",
  "qwen/",
  "luma/",
  "minimax/",
  "bria/",
  "xai/",
  "tencent/",
  "nvidia/",
] as const;

function normalizeProviderId(raw: string): string {
  const lower = raw.toLowerCase();
  if (lower === "gemini") return "google";
  return raw;
}

function mapModelString(id: string): ImageModelRef | undefined {
  const lower = id.toLowerCase();

  // Exact aliases commonly found in external workflow JSON exports
  if (lower === "nano-banana" || lower === "nano-banana-1" || lower === "gemini-2.5-flash-image" || lower === "gemini-2.5-flash-image-preview") {
    return { provider: "google", id: "gemini-2.5-flash-image" };
  }
  if (lower === "nano-banana-2" || lower === "gemini-3.1-flash-image" || lower === "google/gemini-3.1-flash-image") {
    return { provider: "openrouter", id: "google/gemini-3.1-flash-image" };
  }
  if (lower === "nano-banana-pro" || lower === "gemini-3-pro-image" || lower === "gemini-3-pro-image-preview") {
    return { provider: "google", id: "gemini-3-pro-image-preview" };
  }
  if (lower.startsWith("gpt-image-") || lower === "dall-e-3" || lower === "dall-e-2") {
    return { provider: "openai", id };
  }
  if (lower.startsWith("imagen-")) {
    return { provider: "google", id };
  }
  if (lower === "flux-pro" || lower === "flux-2-pro") {
    return { provider: "fal", id: "fal-ai/flux-2-pro" };
  }
  if (lower === "flux-1.1-pro") {
    return { provider: "replicate", id: "black-forest-labs/flux-1.1-pro-ultra" };
  }
  if (lower === "flux-dev") {
    return { provider: "fal", id: "fal-ai/flux-2/klein/9b" };
  }
  if (lower === "flux-schnell") {
    return { provider: "fal", id: "fal-ai/flux/schnell" };
  }
  if (lower === "flux-2-max") {
    return { provider: "fal", id: "fal-ai/flux-2-max" };
  }
  if (lower === "flux-kontext-max") {
    return { provider: "fal", id: "fal-ai/flux-pro/kontext/max/text-to-image" };
  }
  if (FAL_OWNER_PREFIXES.some((prefix) => lower.startsWith(prefix))) {
    return { provider: "fal", id };
  }
  const segments = lower.split("/").length;
  if (segments >= 3 && FAL_MULTISEGMENT_PREFIXES.some((prefix) => lower.startsWith(prefix))) {
    return { provider: "fal", id };
  }
  if (REPLICATE_OWNER_PREFIXES.some((prefix) => lower.startsWith(prefix))) {
    return { provider: "replicate", id };
  }
  if (lower.startsWith("google/")) {
    return lower.startsWith("google/gemini-") ? { provider: "openrouter", id } : { provider: "replicate", id };
  }
  if (lower.startsWith("openai/")) {
    return { provider: "openrouter", id };
  }
  if (lower.startsWith("flux-") || lower.startsWith("flux/")) {
    return { provider: "fal", id: `fal-ai/${id}` };
  }
  return undefined;
}

/**
 * Maps an external image model identifier (or `{ provider, id | modelId, displayName? }` object)
 * to an Aiden `ImageModelRef`. Returns `undefined` if unrecognized so the caller can fall back
 * to `defaultModel` and warn.
 */
export function mapExternalImageModel(raw: unknown): ImageModelRef | undefined {
  if (isRecord(raw)) {
    const rawId =
      typeof raw.id === "string"
        ? raw.id
        : typeof raw.modelId === "string"
          ? raw.modelId
          : undefined;
    if (rawId === undefined) return undefined;
    const id = cleanLabel(rawId, IMAGE_WORKFLOW_LIMITS.maxModelIdLength);
    if (!id) return undefined;
    if (typeof raw.provider === "string") {
      const cleanedProvider = cleanLabel(raw.provider, IMAGE_WORKFLOW_LIMITS.maxProviderIdLength);
      if (cleanedProvider) {
        if (!id.includes("/")) {
          const aliased = mapModelString(id);
          if (aliased) return aliased;
        }
        return { provider: normalizeProviderId(cleanedProvider), id };
      }
    }
    return mapModelString(id);
  }
  if (typeof raw !== "string") return undefined;
  const id = cleanLabel(raw, IMAGE_WORKFLOW_LIMITS.maxModelIdLength);
  if (!id) return undefined;
  return mapModelString(id);
}

function mapLlmModelRef(data: Record<string, unknown>): ImageModelRef | undefined {
  if (isRecord(data.model)) {
    const rawId =
      typeof data.model.id === "string"
        ? data.model.id
        : typeof data.model.modelId === "string"
          ? data.model.modelId
          : undefined;
    const rawProvider = typeof data.model.provider === "string" ? data.model.provider : undefined;
    const provider = rawProvider ? cleanLabel(rawProvider, IMAGE_WORKFLOW_LIMITS.maxProviderIdLength) : undefined;
    const id = rawId ? cleanLabel(rawId, IMAGE_WORKFLOW_LIMITS.maxModelIdLength) : undefined;
    if (provider && id) return { provider: normalizeProviderId(provider), id };
  }
  if (typeof data.model !== "string") return undefined;
  const id = cleanLabel(data.model, IMAGE_WORKFLOW_LIMITS.maxModelIdLength);
  if (!id) return undefined;
  if (typeof data.provider === "string") {
    const provider = cleanLabel(data.provider, IMAGE_WORKFLOW_LIMITS.maxProviderIdLength);
    if (provider) return { provider: normalizeProviderId(provider), id };
  }
  const lower = id.toLowerCase();
  if (lower.startsWith("gemini-")) return { provider: "google", id };
  if (lower.startsWith("gpt-") || lower.startsWith("o1") || lower.startsWith("o3") || lower.startsWith("o4")) {
    return { provider: "openai", id };
  }
  if (lower.startsWith("claude-")) return { provider: "anthropic", id };
  if (id.includes("/")) return { provider: "openrouter", id };
  return undefined;
}

function convertPromptConstructorTokens(template: string): string {
  return template.replace(/(?<![A-Za-z0-9_])@([A-Za-z_][A-Za-z0-9_-]{0,63})/gu, "${$1}");
}

function formatImageSizeParam(value: unknown): string | undefined {
  if (typeof value === "string") {
    return cleanLabel(value, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength);
  }
  if (isRecord(value) && typeof value.width === "number" && typeof value.height === "number") {
    if (Number.isFinite(value.width) && Number.isFinite(value.height) && value.width > 0 && value.height > 0) {
      return cleanLabel(`${Math.round(value.width)}x${Math.round(value.height)}`, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength);
    }
  }
  return undefined;
}

function normalizeOutputFormat(value: unknown): ImageOutputFormat | undefined {
  if (typeof value !== "string") return undefined;
  const lower = value.trim().toLowerCase();
  const mapped = lower === "jpg" ? "jpeg" : lower;
  return (IMAGE_OUTPUT_FORMATS as readonly string[]).includes(mapped)
    ? (mapped as ImageOutputFormat)
    : undefined;
}

type ImportedAnnotationPoint = { x: number; y: number };
type ImportedAnnotationStroke =
  | { kind: "brush"; color: string; width: number; points: ImportedAnnotationPoint[] }
  | { kind: "arrow"; color: string; width: number; start: ImportedAnnotationPoint; end: ImportedAnnotationPoint }
  | { kind: "rect"; color: string; width: number; start: ImportedAnnotationPoint; end: ImportedAnnotationPoint }
  | { kind: "text"; color: string; width: number; at: ImportedAnnotationPoint; text: string };

function isFinitePoint(value: unknown): value is ImportedAnnotationPoint {
  return (
    isRecord(value) &&
    typeof value.x === "number" &&
    typeof value.y === "number" &&
    Number.isFinite(value.x) &&
    Number.isFinite(value.y)
  );
}

function parseKonvaPoints(rawPoints: unknown, offsetX: number, offsetY: number): ImportedAnnotationPoint[] {
  if (!Array.isArray(rawPoints)) return [];
  if (rawPoints.length === 0) return [];
  if (typeof rawPoints[0] === "number") {
    const out: ImportedAnnotationPoint[] = [];
    for (let i = 0; i + 1 < rawPoints.length; i += 2) {
      const x = rawPoints[i];
      const y = rawPoints[i + 1];
      if (typeof x === "number" && typeof y === "number" && Number.isFinite(x) && Number.isFinite(y)) {
        out.push({ x: x + offsetX, y: y + offsetY });
      }
    }
    return out;
  }
  const out: ImportedAnnotationPoint[] = [];
  for (const pt of rawPoints) {
    if (isFinitePoint(pt)) {
      out.push({ x: pt.x + offsetX, y: pt.y + offsetY });
    }
  }
  return out;
}

function translateKonvaAnnotations(rawAnnotations: readonly unknown[]): ImportedAnnotationStroke[] {
  const strokes: ImportedAnnotationStroke[] = [];
  for (const entry of rawAnnotations) {
    if (!isRecord(entry)) continue;
    const rawKind =
      typeof entry.kind === "string"
        ? entry.kind
        : typeof entry.type === "string"
          ? entry.type
          : typeof entry.tool === "string"
            ? entry.tool
            : "";
    const kind = rawKind.trim().toLowerCase();
    const color =
      typeof entry.color === "string" && entry.color.trim().length > 0
        ? entry.color.trim()
        : typeof entry.stroke === "string" && entry.stroke.trim().length > 0
          ? entry.stroke.trim()
          : typeof entry.fill === "string" && entry.fill.trim().length > 0
            ? entry.fill.trim()
            : "#ef4444";
    const offsetX = typeof entry.x === "number" && Number.isFinite(entry.x) ? entry.x : 0;
    const offsetY = typeof entry.y === "number" && Number.isFinite(entry.y) ? entry.y : 0;
    const strokeWidthFromProp = (fallback: number, allowWidthProp: boolean) => {
      const candidate =
        typeof entry.strokeWidth === "number" && Number.isFinite(entry.strokeWidth)
          ? entry.strokeWidth
          : allowWidthProp && typeof entry.width === "number" && Number.isFinite(entry.width)
            ? entry.width
            : fallback;
      return clampFinite(candidate, 1, 64, fallback);
    };

    if (kind === "freehand" || kind === "line" || kind === "brush") {
      const points = parseKonvaPoints(entry.points, offsetX, offsetY);
      if (points.length > 0) {
        strokes.push({ kind: "brush", color, width: strokeWidthFromProp(6, true), points });
      }
      continue;
    }

    if (kind === "arrow") {
      const width = strokeWidthFromProp(6, true);
      if (isFinitePoint(entry.start) && isFinitePoint(entry.end)) {
        strokes.push({ kind: "arrow", color, width, start: entry.start, end: entry.end });
        continue;
      }
      const points = parseKonvaPoints(entry.points, offsetX, offsetY);
      if (points.length >= 2) {
        strokes.push({ kind: "arrow", color, width, start: points[0]!, end: points[points.length - 1]! });
        continue;
      }
      if (
        typeof entry.x1 === "number" &&
        typeof entry.y1 === "number" &&
        typeof entry.x2 === "number" &&
        typeof entry.y2 === "number" &&
        [entry.x1, entry.y1, entry.x2, entry.y2].every(Number.isFinite)
      ) {
        strokes.push({
          kind: "arrow",
          color,
          width,
          start: { x: entry.x1, y: entry.y1 },
          end: { x: entry.x2, y: entry.y2 },
        });
      }
      continue;
    }

    if (kind === "rect" || kind === "rectangle") {
      if (isFinitePoint(entry.start) && isFinitePoint(entry.end)) {
        strokes.push({ kind: "rect", color, width: strokeWidthFromProp(6, true), start: entry.start, end: entry.end });
        continue;
      }
      if (
        typeof entry.x === "number" &&
        typeof entry.y === "number" &&
        typeof entry.width === "number" &&
        typeof entry.height === "number" &&
        [entry.x, entry.y, entry.width, entry.height].every(Number.isFinite)
      ) {
        strokes.push({
          kind: "rect",
          color,
          width: strokeWidthFromProp(6, false),
          start: { x: entry.x, y: entry.y },
          end: { x: entry.x + entry.width, y: entry.y + entry.height },
        });
      }
      continue;
    }

    if (kind === "text") {
      if (typeof entry.text !== "string" || entry.text.trim().length === 0) continue;
      const text = entry.text.slice(0, 200);
      const textColor =
        typeof entry.fill === "string" && entry.fill.trim().length > 0
          ? entry.fill.trim()
          : color;
      const width =
        typeof entry.fontSize === "number" && Number.isFinite(entry.fontSize) && entry.fontSize > 0
          ? clampFinite(Math.round(entry.fontSize / 3.2), 1, 64, 6)
          : strokeWidthFromProp(6, true);
      if (isFinitePoint(entry.at)) {
        strokes.push({ kind: "text", color: textColor, width, at: entry.at, text });
      } else if (typeof entry.x === "number" && typeof entry.y === "number" && Number.isFinite(entry.x) && Number.isFinite(entry.y)) {
        strokes.push({ kind: "text", color: textColor, width, at: { x: entry.x, y: entry.y }, text });
      }
    }
  }
  return strokes;
}

function describeRawModel(raw: unknown): string {
  if (typeof raw === "string") return raw;
  if (isRecord(raw)) {
    if (typeof raw.displayName === "string" && raw.displayName.trim()) return raw.displayName.trim();
    if (typeof raw.modelId === "string" && raw.modelId.trim()) return raw.modelId.trim();
    if (typeof raw.id === "string" && raw.id.trim()) return raw.id.trim();
  }
  return "custom";
}

function normalizeColor(raw: unknown): WorkflowGroupColor | undefined {
  if (typeof raw !== "string") return undefined;
  const lower = raw.trim().toLowerCase();
  if ((WORKFLOW_GROUP_COLORS as readonly string[]).includes(lower)) {
    return lower as WorkflowGroupColor;
  }
  if (lower.includes("blue") || lower.includes("cyan") || lower.includes("indigo")) return "blue";
  if (lower.includes("green") || lower.includes("emerald") || lower.includes("teal")) return "green";
  if (lower.includes("amber") || lower.includes("yellow") || lower.includes("orange")) return "amber";
  if (lower.includes("purple") || lower.includes("violet") || lower.includes("pink")) return "purple";
  return "neutral";
}

function makeUniqueId(raw: unknown, prefix: string, used: Set<string>, nextSeq: () => string): string {
  if (typeof raw === "string") {
    const normalized = raw
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/gu, "-")
      .replace(/^[^a-z0-9]+/u, "")
      .slice(0, 64);
    if (normalized && IMAGE_WORKFLOW_ID_PATTERN.test(normalized) && !used.has(normalized)) {
      used.add(normalized);
      return normalized;
    }
  }
  while (true) {
    const candidate = `${prefix}-${nextSeq()}`;
    if (IMAGE_WORKFLOW_ID_PATTERN.test(candidate) && !used.has(candidate)) {
      used.add(candidate);
      return candidate;
    }
  }
}

function mapSourcePort(source: WorkflowNode, rawHandle: string | undefined): string | undefined {
  const outputs = imageNodePorts(source, "outputs");
  if (outputs.length === 0) return undefined;
  if (rawHandle) {
    const exact = outputs.find((port) => port.id === rawHandle);
    if (exact) return exact.id;
  }
  return outputs[0]!.id;
}

function mapTargetPort(
  source: WorkflowNode,
  sourcePortId: string,
  target: WorkflowNode,
  rawHandle: string | undefined,
  usedIncoming: ReadonlyMap<string, number>,
): string | undefined {
  const sourcePort = imageNodePorts(source, "outputs").find((port) => port.id === sourcePortId);
  if (!sourcePort) return undefined;
  const inputs = imageNodePorts(target, "inputs");
  if (inputs.length === 0) return undefined;

  if (rawHandle) {
    const exact = inputs.find((port) => port.id === rawHandle && canConnectImagePorts(sourcePort, port));
    if (exact) return exact.id;
    const lower = rawHandle.toLowerCase();
    if (target.type === "image-compare") {
      if (lower.includes("b") || lower.includes("right") || lower.includes("2") || lower.includes("after")) {
        const portB = inputs.find((port) => port.id === "imageB" && canConnectImagePorts(sourcePort, port));
        if (portB) return portB.id;
      }
      if (lower.includes("a") || lower.includes("left") || lower.includes("1") || lower.includes("before")) {
        const portA = inputs.find((port) => port.id === "imageA" && canConnectImagePorts(sourcePort, port));
        if (portA) return portA.id;
      }
    }
    if (target.type === "generate-image") {
      if (lower.includes("prompt") || lower.includes("text")) {
        const p = inputs.find((port) => port.id === "prompt" && canConnectImagePorts(sourcePort, port));
        if (p) return p.id;
      }
      if (lower.includes("image") || lower.includes("ref")) {
        const r = inputs.find((port) => port.id === "references" && canConnectImagePorts(sourcePort, port));
        if (r) return r.id;
      }
    }
  }

  // Fallback: first compatible input port that still has room.
  const compatible = inputs.filter((port) => canConnectImagePorts(sourcePort, port));
  if (compatible.length === 0) return undefined;
  for (const candidate of compatible) {
    const count = usedIncoming.get(`${target.id}\u0000${candidate.id}`) ?? 0;
    if (candidate.maxConnections === undefined || count < candidate.maxConnections) {
      return candidate.id;
    }
  }
  return compatible[0]!.id;
}

function createsCycle(edges: readonly WorkflowEdge[], source: string, target: string): boolean {
  const adjacency = new Map<string, string[]>();
  for (const edge of edges) {
    const list = adjacency.get(edge.source) ?? [];
    list.push(edge.target);
    adjacency.set(edge.source, list);
  }
  const stack = [target];
  const visited = new Set<string>();
  while (stack.length > 0) {
    const current = stack.pop()!;
    if (current === source) return true;
    if (visited.has(current)) continue;
    visited.add(current);
    for (const next of adjacency.get(current) ?? []) stack.push(next);
  }
  return false;
}

/**
 * Converts an external image-workflow JSON object into an Aiden `WorkflowDocV1` body
 * (minus storage-assigned `id`, `revision`, `createdAt`, `updatedAt`), along with any embedded
 * data-URL images and structured warnings for unrecognized node types or dropped edges.
 */
export function convertExternalWorkflowJson(
  raw: unknown,
  options: ExternalWorkflowImportOptions = {},
): ExternalWorkflowImportResult {
  if (!isRecord(raw) || !Array.isArray(raw.nodes)) {
    return { ok: false, message: "This file does not look like a supported image workflow." };
  }

  let seq = 0;
  const nextSeq = options.nextId ?? (() => String(++seq));
  const usedIds = new Set<string>();
  const idMap = new Map<string, string>();
  const warnings: string[] = [];
  const embeddedImages: EmbeddedImportImage[] = [];
  const nodes: WorkflowNode[] = [];
  const groupIds = new Set<string>();

  const title =
    cleanLabel(raw.name, IMAGE_WORKFLOW_LIMITS.maxTitleLength) ??
    cleanLabel(raw.title, IMAGE_WORKFLOW_LIMITS.maxTitleLength) ??
    "Imported workflow";

  let viewport: WorkflowViewport | undefined;
  if (isRecord(raw.viewport)) {
    const limit = IMAGE_WORKFLOW_LIMITS.positionLimit;
    viewport = {
      x: clampFinite(raw.viewport.x, -limit, limit, 0),
      y: clampFinite(raw.viewport.y, -limit, limit, 0),
      zoom: clampFinite(raw.viewport.zoom, IMAGE_WORKFLOW_LIMITS.minZoom, IMAGE_WORKFLOW_LIMITS.maxZoom, 1),
    };
  }

  // First pass: top-level `groups` array (external JSON stores groups either as `groups` or as `type: "group"` nodes).
  if (Array.isArray(raw.groups)) {
    for (const entry of raw.groups) {
      if (!isRecord(entry) || nodes.length >= IMAGE_WORKFLOW_LIMITS.maxNodes) continue;
      const rawId = typeof entry.id === "string" ? entry.id : undefined;
      const id = makeUniqueId(rawId, "group", usedIds, nextSeq);
      if (rawId) idMap.set(rawId, id);
      groupIds.add(id);
      const pos = isRecord(entry.position) ? entry.position : entry;
      const size = isRecord(entry.size) ? entry.size : isRecord(entry.dimensions) ? entry.dimensions : entry;
      const limit = IMAGE_WORKFLOW_LIMITS.positionLimit;
      const width = clampFinite(size.width, IMAGE_WORKFLOW_LIMITS.minNodeSize, IMAGE_WORKFLOW_LIMITS.maxGroupSize, 640);
      const height = clampFinite(size.height, IMAGE_WORKFLOW_LIMITS.minNodeSize, IMAGE_WORKFLOW_LIMITS.maxGroupSize, 420);
      const label = cleanLabel(entry.title ?? entry.name ?? entry.label, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
      const color = normalizeColor(entry.color);
      nodes.push({
        id,
        type: "group",
        position: {
          x: clampFinite(pos.x, -limit, limit, 0),
          y: clampFinite(pos.y, -limit, limit, 0),
        },
        ...(label ? { title: label } : {}),
        dimensions: { width, height },
        data: {
          ...(label ? { label } : {}),
          ...(color ? { color } : {}),
          ...(typeof entry.collapsed === "boolean" ? { collapsed: entry.collapsed } : {}),
          ...(typeof entry.locked === "boolean" ? { locked: entry.locked } : {}),
        },
      });
    }
  }

  // Pre-register any `type: "group"` entries in `raw.nodes` so child `parentId` references resolve regardless of order.
  for (const entry of raw.nodes) {
    if (!isRecord(entry) || entry.type !== "group") continue;
    const rawId = typeof entry.id === "string" ? entry.id : undefined;
    if (rawId && idMap.has(rawId)) continue;
    const id = makeUniqueId(rawId, "group", usedIds, nextSeq);
    if (rawId) idMap.set(rawId, id);
    groupIds.add(id);
  }

  const emittedNodeIds = new Set<string>(nodes.map((node) => node.id));

  // Second pass: convert nodes.
  for (const entry of raw.nodes) {
    if (!isRecord(entry)) continue;
    if (nodes.length >= IMAGE_WORKFLOW_LIMITS.maxNodes) {
      warnings.push(`Stopped importing after ${IMAGE_WORKFLOW_LIMITS.maxNodes} nodes (Aiden's workflow node limit).`);
      break;
    }
    const rawType = typeof entry.type === "string" ? entry.type.trim() : "";
    const rawId = typeof entry.id === "string" ? entry.id : undefined;
    const data = isRecord(entry.data) ? entry.data : {};
    const limit = IMAGE_WORKFLOW_LIMITS.positionLimit;
    const pos = isRecord(entry.position) ? entry.position : { x: 0, y: 0 };
    const position = {
      x: clampFinite(pos.x, -limit, limit, 0),
      y: clampFinite(pos.y, -limit, limit, 0),
    };
    const nodeTitle = cleanLabel(entry.title ?? data.title ?? data.customTitle ?? data.name, IMAGE_WORKFLOW_LIMITS.maxTitleLength);

    const rawParent = typeof entry.parentId === "string" ? entry.parentId : typeof entry.groupId === "string" ? entry.groupId : undefined;
    const mappedParent = rawParent ? idMap.get(rawParent) : undefined;
    const parentId = mappedParent && groupIds.has(mappedParent) ? mappedParent : undefined;

    const rawWidth =
      (isRecord(entry.dimensions) ? entry.dimensions.width : undefined) ??
      (isRecord(entry.measured) ? entry.measured.width : undefined) ??
      entry.width ??
      (isRecord(entry.style) ? entry.style.width : undefined);
    const rawHeight =
      (isRecord(entry.dimensions) ? entry.dimensions.height : undefined) ??
      (isRecord(entry.measured) ? entry.measured.height : undefined) ??
      entry.height ??
      (isRecord(entry.style) ? entry.style.height : undefined);

    const parseDims = (maxSize: number) =>
      typeof rawWidth === "number" &&
      typeof rawHeight === "number" &&
      Number.isFinite(rawWidth) &&
      Number.isFinite(rawHeight)
        ? {
            width: clampFinite(rawWidth, IMAGE_WORKFLOW_LIMITS.minNodeSize, maxSize, 320),
            height: clampFinite(rawHeight, IMAGE_WORKFLOW_LIMITS.minNodeSize, maxSize, 240),
          }
        : undefined;

    const allocateId = (prefix: string) => {
      if (rawId && idMap.has(rawId)) {
        const mapped = idMap.get(rawId)!;
        if (rawType === "group" && groupIds.has(mapped) && !emittedNodeIds.has(mapped)) {
          emittedNodeIds.add(mapped);
          return mapped;
        }
        const fresh = makeUniqueId(undefined, prefix, usedIds, nextSeq);
        emittedNodeIds.add(fresh);
        return fresh;
      }
      const id = makeUniqueId(rawId, prefix, usedIds, nextSeq);
      if (rawId) idMap.set(rawId, id);
      emittedNodeIds.add(id);
      return id;
    };

    switch (rawType) {
      case "group": {
        if (rawId && idMap.has(rawId) && emittedNodeIds.has(idMap.get(rawId)!)) break;
        const id = allocateId("group");
        const label = cleanLabel(data.label ?? data.title ?? nodeTitle, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const color = normalizeColor(data.color ?? entry.color);
        const locked =
          typeof data.locked === "boolean"
            ? data.locked
            : typeof entry.locked === "boolean"
              ? entry.locked
              : undefined;
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxGroupSize);
        nodes.push({
          id,
          type: "group",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          data: {
            ...(label ? { label } : {}),
            ...(color ? { color } : {}),
            ...(typeof data.collapsed === "boolean" ? { collapsed: data.collapsed } : {}),
            ...(locked !== undefined ? { locked } : {}),
          },
        });
        break;
      }

      case "promptConstructor":
      case "prompt-constructor": {
        const id = allocateId("prompt");
        const rawTemplate =
          typeof data.template === "string"
            ? data.template
            : typeof data.text === "string"
              ? data.text
              : typeof data.prompt === "string"
                ? data.prompt
                : typeof data.resolvedText === "string"
                  ? data.resolvedText
                  : "";
        const convertedText = convertPromptConstructorTokens(rawTemplate);
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "prompt",
          position,
          ...(nodeTitle ? { title: nodeTitle } : { title: "Prompt Constructor" }),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { text: truncateUtf8(convertedText, IMAGE_WORKFLOW_LIMITS.maxPromptBytes) },
        });
        break;
      }

      case "prompt":
      case "textInput":
      case "promptInput": {
        const id = allocateId("prompt");
        const rawText =
          typeof data.text === "string"
            ? data.text
            : typeof data.prompt === "string"
              ? data.prompt
              : typeof data.value === "string"
                ? data.value
                : "";
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "prompt",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { text: truncateUtf8(rawText, IMAGE_WORKFLOW_LIMITS.maxPromptBytes) },
        });
        break;
      }

      case "promptConcat":
      case "prompt-concat": {
        const id = allocateId("prompt");
        const parts = Array.isArray(data.prompts)
          ? data.prompts.filter((item): item is string => typeof item === "string" && item.trim().length > 0)
          : [];
        const separator = typeof data.separator === "string" ? data.separator : " ";
        const text =
          typeof data.text === "string"
            ? data.text
            : parts.length > 0
              ? parts.join(separator)
              : "";
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "prompt",
          position,
          ...(nodeTitle ? { title: nodeTitle } : { title: "Combined Prompt" }),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { text: truncateUtf8(text, IMAGE_WORKFLOW_LIMITS.maxPromptBytes) },
        });
        break;
      }

      case "promptList":
      case "prompt-list": {
        const id = allocateId("prompt-list");
        let items: string[] = [];
        if (Array.isArray(data.items)) {
          items = data.items
            .filter((item): item is string => typeof item === "string")
            .slice(0, PROMPT_LIST_MAX_ITEMS)
            .map((item) => truncateUtf8(item, PROMPT_LIST_MAX_ITEM_BYTES));
        } else if (Array.isArray(data.prompts)) {
          items = data.prompts
            .filter((item): item is string => typeof item === "string")
            .slice(0, PROMPT_LIST_MAX_ITEMS)
            .map((item) => truncateUtf8(item, PROMPT_LIST_MAX_ITEM_BYTES));
        } else if (typeof data.text === "string") {
          items = parsePromptListFromText(data.text);
        }
        if (items.length === 0) items = [""];
        const label = cleanLabel(data.label, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "prompt-list",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { items, ...(label ? { label } : {}) },
        });
        break;
      }

      case "imageInput":
      case "image-input":
      case "image": {
        const id = allocateId("image-input");
        const label = cleanLabel(data.label ?? data.filename ?? data.fileName, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const rawImage = data.image ?? data.imageUrl ?? data.dataUrl ?? data.src ?? data.base64;
        const embedded = parseDataUrl(rawImage);
        if (embedded) {
          embeddedImages.push({ nodeId: id, field: "assetId", ...embedded });
        } else if (typeof rawImage === "string" && rawImage.trim().length > 0) {
          warnings.push(
            `Image Input "${nodeTitle ?? label ?? id}" referenced an external image that was not embedded; choose the image again after import.`,
          );
        }
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "image-input",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { ...(label ? { label } : {}) },
        });
        break;
      }

      case "nanoBanana":
      case "generateImage":
      case "imageGen":
      case "generate-image": {
        const id = allocateId("generate");
        const rawModel = data.selectedModel ?? data.model ?? data.modelId;
        let model = mapExternalImageModel(rawModel);
        if (!model && data.selectedModel !== undefined && (data.model !== undefined || data.modelId !== undefined)) {
          model = mapExternalImageModel(data.model ?? data.modelId);
        }
        if (!model && rawModel !== undefined) {
          warnings.push(
            `Generate node "${nodeTitle ?? id}" used unrecognized model "${describeRawModel(rawModel)}"; fell back to your default image model.`,
          );
        }
        if (!model && options.defaultModel) model = { ...options.defaultModel };
        const params = isRecord(data.parameters) ? data.parameters : {};
        const pickFiniteNumber = (...candidates: unknown[]): number | undefined => {
          for (const candidate of candidates) {
            if (typeof candidate === "number" && Number.isFinite(candidate)) return candidate;
          }
          return undefined;
        };
        const rawCount = pickFiniteNumber(params.num_images, params.num_outputs, data.count, data.numImages) ?? 1;
        const count = Math.min(IMAGE_WORKFLOW_LIMITS.maxCount, Math.max(IMAGE_WORKFLOW_LIMITS.minCount, Math.round(rawCount))) as ImageGenerationCount;
        const aspectRatio = cleanLabel(
          params.aspect_ratio ?? params.aspectRatio ?? data.aspectRatio,
          IMAGE_WORKFLOW_LIMITS.maxParamLabelLength,
        );
        const resolution =
          cleanLabel(params.resolution, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength) ??
          formatImageSizeParam(params.image_size) ??
          cleanLabel(data.resolution ?? data.imageSize ?? data.size, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength);
        const quality = cleanLabel(params.quality ?? data.quality, IMAGE_WORKFLOW_LIMITS.maxParamLabelLength);
        const outputFormat = normalizeOutputFormat(params.output_format ?? params.outputFormat ?? data.outputFormat);
        const rawSeed = pickFiniteNumber(params.seed, data.seed);
        const seed =
          rawSeed !== undefined && Number.isSafeInteger(rawSeed) && rawSeed >= 0 && rawSeed <= IMAGE_WORKFLOW_LIMITS.maxSeed
            ? rawSeed
            : undefined;
        const rawNegativePrompt =
          typeof params.negative_prompt === "string"
            ? params.negative_prompt
            : typeof params.negativePrompt === "string"
              ? params.negativePrompt
              : typeof data.negativePrompt === "string"
                ? data.negativePrompt
                : undefined;
        const negativePrompt =
          rawNegativePrompt !== undefined && rawNegativePrompt.trim().length > 0
            ? truncateUtf8(rawNegativePrompt, IMAGE_WORKFLOW_LIMITS.maxPromptBytes)
            : undefined;
        const rawGuidance = pickFiniteNumber(params.guidance_scale, params.guidance, params.guidanceScale, data.guidanceScale);
        const guidanceScale =
          rawGuidance !== undefined && rawGuidance >= 0 && rawGuidance <= IMAGE_WORKFLOW_LIMITS.maxGuidanceScale
            ? rawGuidance
            : undefined;
        const rawSteps = pickFiniteNumber(params.num_inference_steps, params.steps, data.steps);
        const steps =
          rawSteps !== undefined && Number.isSafeInteger(rawSteps) && rawSteps >= IMAGE_WORKFLOW_LIMITS.minSteps && rawSteps <= IMAGE_WORKFLOW_LIMITS.maxSteps
            ? rawSteps
            : undefined;
        const genData: GenerateImageNodeData = {
          ...(model ? { model } : {}),
          count,
          ...(aspectRatio ? { aspectRatio } : {}),
          ...(resolution ? { resolution } : {}),
          ...(seed !== undefined ? { seed } : {}),
          ...(negativePrompt !== undefined ? { negativePrompt } : {}),
          ...(guidanceScale !== undefined ? { guidanceScale } : {}),
          ...(steps !== undefined ? { steps } : {}),
          ...(outputFormat ? { outputFormat } : {}),
          ...(quality ? { quality } : {}),
        };
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "generate-image",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: genData,
        });
        break;
      }

      case "llmGenerate":
      case "llm":
      case "llmPrompt":
      case "llm-prompt": {
        const id = allocateId("llm-prompt");
        const rawSystem =
          typeof data.systemPrompt === "string"
            ? data.systemPrompt
            : typeof data.instructions === "string"
              ? data.instructions
              : typeof data.prompt === "string"
                ? data.prompt
                : undefined;
        const systemPrompt =
          rawSystem && rawSystem.trim().length > 0
            ? truncateUtf8(rawSystem, IMAGE_WORKFLOW_LIMITS.maxLlmSystemPromptBytes)
            : undefined;
        const preset =
          typeof data.preset === "string" && (LLM_PROMPT_PRESETS as readonly string[]).includes(data.preset)
            ? (data.preset as LlmPromptPreset)
            : undefined;
        const llmModel = mapLlmModelRef(data);
        const rawLast =
          typeof data.lastOutput === "string"
            ? data.lastOutput
            : typeof data.outputText === "string"
              ? data.outputText
              : typeof data.output === "string"
                ? data.output
                : undefined;
        const lastOutput =
          rawLast && rawLast.trim().length > 0
            ? truncateUtf8(rawLast, IMAGE_WORKFLOW_LIMITS.maxLlmLastOutputBytes)
            : undefined;
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "llm-prompt",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: {
            ...(systemPrompt !== undefined ? { systemPrompt } : {}),
            ...(preset ? { preset } : {}),
            ...(llmModel ? { model: llmModel } : {}),
            ...(lastOutput !== undefined ? { lastOutput } : {}),
          },
        });
        break;
      }

      case "annotation": {
        const id = allocateId("annotation");
        const label = cleanLabel(data.label, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const mode = data.mode === "mask" || data.mode === "annotate" ? data.mode : undefined;
        const rawAnnotated = data.annotatedImage ?? data.outputImage ?? data.image;
        const embedded = parseDataUrl(rawAnnotated);
        if (embedded) {
          embeddedImages.push({ nodeId: id, field: "annotatedAssetId", ...embedded });
        }
        let strokesJson: string | undefined;
        if (typeof data.strokesJson === "string") {
          strokesJson = truncateUtf8(data.strokesJson, IMAGE_WORKFLOW_LIMITS.maxStrokesJsonBytes);
        } else if (Array.isArray(data.annotations)) {
          const translated = translateKonvaAnnotations(data.annotations);
          if (translated.length > 0) {
            const serialized = JSON.stringify(translated);
            if (utf8ByteLength(serialized) <= IMAGE_WORKFLOW_LIMITS.maxStrokesJsonBytes) {
              strokesJson = serialized;
            }
          }
        }
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "annotation",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: {
            ...(label ? { label } : {}),
            ...(strokesJson !== undefined ? { strokesJson } : {}),
            ...(mode ? { mode } : {}),
          },
        });
        break;
      }

      case "output":
      case "outputGallery": {
        const id = allocateId("output");
        const label = cleanLabel(data.label, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "output",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: { ...(label ? { label } : {}) },
        });
        break;
      }

      case "imageCompare":
      case "image-compare": {
        const id = allocateId("compare");
        const label = cleanLabel(data.label, IMAGE_WORKFLOW_LIMITS.maxLabelLength);
        const mode =
          typeof data.mode === "string" && (IMAGE_COMPARE_MODES as readonly string[]).includes(data.mode)
            ? (data.mode as ImageCompareMode)
            : undefined;
        const dims = parseDims(IMAGE_WORKFLOW_LIMITS.maxNodeSize);
        nodes.push({
          id,
          type: "image-compare",
          position,
          ...(nodeTitle ? { title: nodeTitle } : {}),
          ...(dims ? { dimensions: dims } : {}),
          ...(parentId ? { parentId } : {}),
          data: {
            ...(label ? { label } : {}),
            ...(mode ? { mode } : {}),
          },
        });
        break;
      }

      default: {
        warnings.push(
          `Skipped unsupported node type "${rawType || "unknown"}"${nodeTitle ? ` ("${nodeTitle}")` : rawId ? ` (${rawId})` : ""}.`,
        );
        break;
      }
    }
  }

  // Strip any dangling parentId whose pre-registered group was not emitted (e.g. truncated by maxNodes).
  const emittedGroupIds = new Set(nodes.filter((node) => node.type === "group").map((node) => node.id));
  for (const node of nodes) {
    if (node.parentId && !emittedGroupIds.has(node.parentId)) {
      delete node.parentId;
    }
  }

  // Third pass: convert edges, dropping connections to skipped nodes, incompatible ports, limits, and cycles.
  const nodeById = new Map(nodes.map((node) => [node.id, node]));
  const edges: WorkflowEdge[] = [];
  const seenEdges = new Set<string>();
  const incomingCounts = new Map<string, number>();

  if (Array.isArray(raw.edges)) {
    for (const entry of raw.edges) {
      if (!isRecord(entry)) continue;
      if (edges.length >= IMAGE_WORKFLOW_LIMITS.maxEdges) {
        warnings.push(`Stopped importing after ${IMAGE_WORKFLOW_LIMITS.maxEdges} connections.`);
        break;
      }
      const rawSource = typeof entry.source === "string" ? entry.source : "";
      const rawTarget = typeof entry.target === "string" ? entry.target : "";
      const sourceId = idMap.get(rawSource);
      const targetId = idMap.get(rawTarget);
      if (!sourceId || !targetId || sourceId === targetId) continue;
      const sourceNode = nodeById.get(sourceId);
      const targetNode = nodeById.get(targetId);
      if (!sourceNode || !targetNode) continue;

      const rawSourceHandle =
        typeof entry.sourcePort === "string"
          ? entry.sourcePort
          : typeof entry.sourceHandle === "string"
            ? entry.sourceHandle
            : undefined;
      const rawTargetHandle =
        typeof entry.targetPort === "string"
          ? entry.targetPort
          : typeof entry.targetHandle === "string"
            ? entry.targetHandle
            : undefined;

      const sourcePort = mapSourcePort(sourceNode, rawSourceHandle);
      if (!sourcePort) continue;
      const targetPort = mapTargetPort(sourceNode, sourcePort, targetNode, rawTargetHandle, incomingCounts);
      if (!targetPort) {
        warnings.push(`Dropped incompatible connection from "${sourceNode.id}" to "${targetNode.id}".`);
        continue;
      }
      const targetDef = imageNodePorts(targetNode, "inputs").find((port) => port.id === targetPort);
      const dedupeKey = `${sourceId}\u0000${sourcePort}\u0000${targetId}\u0000${targetPort}`;
      if (seenEdges.has(dedupeKey)) continue;
      const targetKey = `${targetId}\u0000${targetPort}`;
      const count = (incomingCounts.get(targetKey) ?? 0) + 1;
      if (targetDef?.maxConnections !== undefined && count > targetDef.maxConnections) {
        warnings.push(`Dropped extra connection into "${targetNode.id}.${targetPort}" (limit ${targetDef.maxConnections}).`);
        continue;
      }
      if (createsCycle(edges, sourceId, targetId)) {
        warnings.push(`Dropped cyclic connection from "${sourceNode.id}" to "${targetNode.id}".`);
        continue;
      }
      seenEdges.add(dedupeKey);
      incomingCounts.set(targetKey, count);
      const edgeId = makeUniqueId(entry.id, "edge", usedIds, nextSeq);
      edges.push({ id: edgeId, source: sourceId, sourcePort, target: targetId, targetPort });
    }
  }

  const document: Omit<WorkflowDocV1, "id" | "revision" | "createdAt" | "updatedAt"> = {
    schemaVersion: IMAGE_WORKFLOW_SCHEMA_VERSION,
    title,
    ...(viewport ? { viewport } : { viewport: { x: 0, y: 0, zoom: 1 } }),
    nodes,
    edges,
    settings: { concurrency: IMAGE_WORKFLOW_LIMITS.defaultConcurrency },
  };

  // Sanity-check structural validity.
  const structuralIssues = validateWorkflowGraph({
    ...document,
    id: "import-preview",
    revision: 1,
    createdAt: 0,
    updatedAt: 0,
  });
  if (structuralIssues.length > 0) {
    return { ok: false, message: structuralIssues[0]!.message };
  }

  return { ok: true, document, embeddedImages, warnings };
}
