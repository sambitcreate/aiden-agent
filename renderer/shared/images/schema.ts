// Create Images workflow document, schema v1. Types and limits only: the strict
// parser lives in main (main/services/create-images/workflow-schema.ts), so the
// renderer bundle carries no validation code it never runs.

export const IMAGE_WORKFLOW_SCHEMA_VERSION = 1 as const;

export const IMAGE_WORKFLOW_LIMITS = Object.freeze({
  maxNodes: 500,
  maxEdges: 2_000,
  /** Matches the chat `generate_image` prompt bound. */
  maxPromptBytes: 16 * 1024,
  maxTitleLength: 120,
  maxLabelLength: 120,
  maxDocumentBytes: 2 * 1024 * 1024,
  positionLimit: 1_000_000,
  minZoom: 0.1,
  maxZoom: 4,
  minNodeSize: 120,
  maxNodeSize: 1_600,
  minConcurrency: 1,
  maxConcurrency: 4,
  defaultConcurrency: 2,
  /** Maximum reference images per request (matches multi-reference image models). */
  maxReferences: 14,
  /** Max provider requests per run, widened for multi-node and batch runs. */
  maxRequestsPerRun: 32,
  minCount: 1,
  maxCount: 4,
  maxParamLabelLength: 32,
  maxSeed: 4_294_967_295,
  maxGuidanceScale: 50,
  minSteps: 1,
  maxSteps: 150,
  maxProviderIdLength: 128,
  maxModelIdLength: 256,
  maxGroupSize: 8_000,
  maxPromptListItems: 16,
  maxPromptListItemBytes: 4 * 1024,
  maxStrokesJsonBytes: 256 * 1024,
  maxLlmSystemPromptBytes: 8 * 1024,
  maxLlmLastOutputBytes: 16 * 1024,
  maxVariableConnections: 4,
} as const);

/** Maximum provider requests allowed in a single Create Images run. */
export const IMAGE_RUN_MAX_REQUESTS = IMAGE_WORKFLOW_LIMITS.maxRequestsPerRun;

export const IMAGE_GENERATION_COUNTS = [1, 2, 3, 4] as const;
export type ImageGenerationCount = (typeof IMAGE_GENERATION_COUNTS)[number];

export const IMAGE_OUTPUT_FORMATS = ["png", "jpeg", "webp"] as const;
export type ImageOutputFormat = (typeof IMAGE_OUTPUT_FORMATS)[number];

export const IMAGE_COMPARE_MODES = ["slider", "side-by-side"] as const;
export type ImageCompareMode = (typeof IMAGE_COMPARE_MODES)[number];

export const ANNOTATION_MODES = ["annotate", "mask"] as const;
export type AnnotationMode = (typeof ANNOTATION_MODES)[number];

export const LLM_PROMPT_PRESETS = ["expand", "style-transfer", "describe", "photorealistic", "custom"] as const;
export type LlmPromptPreset = (typeof LLM_PROMPT_PRESETS)[number];

export const WORKFLOW_GROUP_COLORS = ["neutral", "blue", "green", "amber", "purple"] as const;
export type WorkflowGroupColor = (typeof WORKFLOW_GROUP_COLORS)[number];

/** Built-in image providers supported by Create Images. */
export const IMAGE_PROVIDERS = ["openrouter", "replicate", "fal", "google", "openai"] as const;
export type ImageProviderId = (typeof IMAGE_PROVIDERS)[number];

export const IMAGE_NODE_TYPES = [
  "prompt",
  "image-input",
  "generate-image",
  "output",
  "image-compare",
  "annotation",
  "llm-prompt",
  "prompt-list",
  "group",
] as const;
export type ImageNodeType = (typeof IMAGE_NODE_TYPES)[number];

/**
 * Workflow, node, edge and run IDs. `crypto.randomUUID()` values match. IDs key plain objects
 * (latest outputs, output sequences, image counts), so the names `Object.prototype` already
 * carries are refused; the leading-character rule already refuses `__proto__` and the other
 * underscore names. Lowercase only: a workflow ID is a file name, and on a case-insensitive
 * volume (APFS) `ABC` and `abc` would name the same file while comparing as different IDs.
 */
export const IMAGE_WORKFLOW_ID_PATTERN =
  /^(?!(?:constructor|hasOwnProperty|isPrototypeOf|propertyIsEnumerable|toLocaleString|toString|valueOf)$)[a-z0-9][a-z0-9_-]{0,127}$/u;
/** Image Input assets are studio asset store content addresses (sha256 hex). */
export const IMAGE_ASSET_ID_PATTERN = /^[0-9a-f]{64}$/u;

export interface WorkflowPosition {
  x: number;
  y: number;
}

export interface WorkflowNodeDimensions {
  width: number;
  height: number;
}

export interface WorkflowViewport {
  x: number;
  y: number;
  zoom: number;
}

export interface ImageModelRef {
  provider: string;
  id: string;
}

interface WorkflowNodeBase<TType extends ImageNodeType, TData> {
  id: string;
  type: TType;
  position: WorkflowPosition;
  title?: string;
  dimensions?: WorkflowNodeDimensions;
  parentId?: string;
  data: TData;
}

export interface GenerateImageNodeData {
  model?: ImageModelRef;
  count?: ImageGenerationCount;
  aspectRatio?: string;
  resolution?: string;
  seed?: number;
  negativePrompt?: string;
  guidanceScale?: number;
  steps?: number;
  outputFormat?: ImageOutputFormat;
  quality?: string;
}

export interface ImageCompareNodeData {
  label?: string;
  mode?: ImageCompareMode;
}

export interface AnnotationNodeData {
  label?: string;
  annotatedAssetId?: string;
  strokesJson?: string;
  mode?: AnnotationMode;
}

export interface LlmPromptNodeData {
  systemPrompt?: string;
  preset?: LlmPromptPreset;
  model?: ImageModelRef;
  lastOutput?: string;
}

export interface PromptListNodeData {
  items: string[];
  label?: string;
}

export interface GroupNodeData {
  label?: string;
  color?: WorkflowGroupColor;
  collapsed?: boolean;
  locked?: boolean;
}

export type PromptNode = WorkflowNodeBase<"prompt", { text: string }>;
export type ImageInputNode = WorkflowNodeBase<"image-input", { assetId?: string; label?: string }>;
export type GenerateImageNode = WorkflowNodeBase<"generate-image", GenerateImageNodeData>;
export type OutputNode = WorkflowNodeBase<"output", { label?: string }>;
export type ImageCompareNode = WorkflowNodeBase<"image-compare", ImageCompareNodeData>;
export type AnnotationNode = WorkflowNodeBase<"annotation", AnnotationNodeData>;
export type LlmPromptNode = WorkflowNodeBase<"llm-prompt", LlmPromptNodeData>;
export type PromptListNode = WorkflowNodeBase<"prompt-list", PromptListNodeData>;
export type GroupNode = WorkflowNodeBase<"group", GroupNodeData>;
export type WorkflowNode =
  | PromptNode
  | ImageInputNode
  | GenerateImageNode
  | OutputNode
  | ImageCompareNode
  | AnnotationNode
  | LlmPromptNode
  | PromptListNode
  | GroupNode;

export interface WorkflowEdge {
  id: string;
  source: string;
  sourcePort: string;
  target: string;
  targetPort: string;
}

export interface WorkflowDocV1 {
  schemaVersion: typeof IMAGE_WORKFLOW_SCHEMA_VERSION;
  id: string;
  title: string;
  revision: number;
  createdAt: number;
  updatedAt: number;
  viewport?: WorkflowViewport;
  nodes: WorkflowNode[];
  edges: WorkflowEdge[];
  settings: { concurrency: number };
}

export interface WorkflowSummary {
  id: string;
  title: string;
  revision: number;
  updatedAt: number;
}

/** Owner decision Q1: Nano Banana 2 through OpenRouter when the user has it configured. */
export const DEFAULT_IMAGE_MODEL: Readonly<ImageModelRef> = Object.freeze({
  provider: "openrouter",
  id: "google/gemini-3.1-flash-image",
});
