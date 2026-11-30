import {
  IMAGE_WORKFLOW_LIMITS,
  IMAGE_WORKFLOW_SCHEMA_VERSION,
  type ImageModelRef,
  type ImageNodeType,
  type WorkflowDocV1,
} from "./schema.js";

export const IMAGE_WORKFLOW_TEMPLATES = [
  "blank",
  "starter",
  "img2img-edit",
  "prompt-enhancer",
  "ab-model-compare",
  "prompt-batch-sweep",
  "annotate-and-edit",
] as const;

export type ImageWorkflowTemplate = (typeof IMAGE_WORKFLOW_TEMPLATES)[number];

export type WorkflowTemplateCategory = "starter" | "editing" | "prompting" | "compare" | "batch";

export interface WorkflowTemplatePreviewNode {
  type: ImageNodeType;
  label: string;
}

export interface WorkflowTemplateCatalogEntry {
  id: ImageWorkflowTemplate;
  name: string;
  description: string;
  category: WorkflowTemplateCategory;
  nodeCount: number;
  previewNodes: readonly WorkflowTemplatePreviewNode[];
}

export const WORKFLOW_TEMPLATES: readonly WorkflowTemplateCatalogEntry[] = Object.freeze([
  {
    id: "blank",
    name: "Blank canvas",
    description: "Start from an empty canvas and add nodes as you go.",
    category: "starter",
    nodeCount: 0,
    previewNodes: [],
  },
  {
    id: "starter",
    name: "Prompt to image",
    description: "Classic text-to-image flow with a prompt, generator, and output gallery.",
    category: "starter",
    nodeCount: 3,
    previewNodes: [
      { type: "prompt", label: "Prompt" },
      { type: "generate-image", label: "Generate Image" },
      { type: "output", label: "Output" },
    ],
  },
  {
    id: "img2img-edit",
    name: "Image-to-image edit",
    description: "Drop in a reference image and guide an edit with a text prompt.",
    category: "editing",
    nodeCount: 4,
    previewNodes: [
      { type: "image-input", label: "Image Input" },
      { type: "prompt", label: "Edit Prompt" },
      { type: "generate-image", label: "Generate Image" },
      { type: "output", label: "Output" },
    ],
  },
  {
    id: "prompt-enhancer",
    name: "LLM prompt enhancer",
    description: "Expand a short idea with a chat LLM before generating the final image.",
    category: "prompting",
    nodeCount: 4,
    previewNodes: [
      { type: "prompt", label: "Idea" },
      { type: "llm-prompt", label: "LLM Prompt" },
      { type: "generate-image", label: "Generate Image" },
      { type: "output", label: "Output" },
    ],
  },
  {
    id: "ab-model-compare",
    name: "A/B model compare",
    description: "Run the same prompt through two generators and inspect them side by side.",
    category: "compare",
    nodeCount: 4,
    previewNodes: [
      { type: "prompt", label: "Shared Prompt" },
      { type: "generate-image", label: "Model A" },
      { type: "generate-image", label: "Model B" },
      { type: "image-compare", label: "Image Compare" },
    ],
  },
  {
    id: "prompt-batch-sweep",
    name: "Prompt batch sweep",
    description: "Fan out a list of prompt variations into one generator and collect all outputs.",
    category: "batch",
    nodeCount: 3,
    previewNodes: [
      { type: "prompt-list", label: "Prompt List" },
      { type: "generate-image", label: "Generate Image" },
      { type: "output", label: "Output" },
    ],
  },
  {
    id: "annotate-and-edit",
    name: "Annotate and edit",
    description: "Sketch or mask regions on a source image, then generate guided edits.",
    category: "editing",
    nodeCount: 5,
    previewNodes: [
      { type: "image-input", label: "Source Image" },
      { type: "annotation", label: "Annotation" },
      { type: "prompt", label: "Edit Prompt" },
      { type: "generate-image", label: "Generate Image" },
      { type: "output", label: "Output" },
    ],
  },
]);

const TEMPLATE_TITLES: Readonly<Record<ImageWorkflowTemplate, string>> = Object.freeze({
  blank: "Untitled image workflow",
  starter: "Prompt to image",
  "img2img-edit": "Image-to-image edit",
  "prompt-enhancer": "LLM prompt enhancer",
  "ab-model-compare": "A/B model compare",
  "prompt-batch-sweep": "Prompt batch sweep",
  "annotate-and-edit": "Annotate and edit",
});

export function isImageWorkflowTemplate(value: unknown): value is ImageWorkflowTemplate {
  return typeof value === "string" && (IMAGE_WORKFLOW_TEMPLATES as readonly string[]).includes(value);
}

function generateData(model: ImageModelRef | undefined) {
  return model ? { model: { ...model }, count: 1 as const } : { count: 1 as const };
}

export function workflowFromTemplate(input: {
  template: ImageWorkflowTemplate;
  workflowId: string;
  now: number;
  nextId(): string;
  title?: string;
  model?: ImageModelRef;
}): WorkflowDocV1 {
  const base: WorkflowDocV1 = {
    schemaVersion: IMAGE_WORKFLOW_SCHEMA_VERSION,
    id: input.workflowId,
    title: input.title ?? TEMPLATE_TITLES[input.template],
    revision: 1,
    createdAt: input.now,
    updatedAt: input.now,
    viewport: { x: 0, y: 0, zoom: 1 },
    nodes: [],
    edges: [],
    settings: { concurrency: IMAGE_WORKFLOW_LIMITS.defaultConcurrency },
  };

  switch (input.template) {
    case "blank":
      return base;

    case "starter": {
      const promptId = input.nextId();
      const generateId = input.nextId();
      const outputId = input.nextId();
      base.nodes = [
        { id: promptId, type: "prompt", position: { x: 80, y: 160 }, data: { text: "" } },
        { id: generateId, type: "generate-image", position: { x: 540, y: 140 }, data: generateData(input.model) },
        { id: outputId, type: "output", position: { x: 1000, y: 140 }, data: {} },
      ];
      base.edges = [
        { id: input.nextId(), source: promptId, sourcePort: "text", target: generateId, targetPort: "prompt" },
        { id: input.nextId(), source: generateId, sourcePort: "images", target: outputId, targetPort: "images" },
      ];
      return base;
    }

    case "img2img-edit": {
      const imageId = input.nextId();
      const promptId = input.nextId();
      const generateId = input.nextId();
      const outputId = input.nextId();
      base.nodes = [
        { id: imageId, type: "image-input", position: { x: 80, y: 80 }, title: "Reference Image", data: {} },
        {
          id: promptId,
          type: "prompt",
          position: { x: 80, y: 360 },
          title: "Edit Prompt",
          data: { text: "Keep the subject and composition, and transform the lighting into golden hour cinema." },
        },
        { id: generateId, type: "generate-image", position: { x: 540, y: 180 }, data: generateData(input.model) },
        { id: outputId, type: "output", position: { x: 1000, y: 180 }, data: {} },
      ];
      base.edges = [
        { id: input.nextId(), source: imageId, sourcePort: "image", target: generateId, targetPort: "references" },
        { id: input.nextId(), source: promptId, sourcePort: "text", target: generateId, targetPort: "prompt" },
        { id: input.nextId(), source: generateId, sourcePort: "images", target: outputId, targetPort: "images" },
      ];
      return base;
    }

    case "prompt-enhancer": {
      const promptId = input.nextId();
      const llmId = input.nextId();
      const generateId = input.nextId();
      const outputId = input.nextId();
      base.nodes = [
        {
          id: promptId,
          type: "prompt",
          position: { x: 80, y: 180 },
          title: "Idea",
          data: { text: "A ceramic teapot on a mossy stone table in a sunlit greenhouse" },
        },
        {
          id: llmId,
          type: "llm-prompt",
          position: { x: 540, y: 160 },
          title: "Prompt Enhancer",
          data: { preset: "expand" },
        },
        { id: generateId, type: "generate-image", position: { x: 1000, y: 160 }, data: generateData(input.model) },
        { id: outputId, type: "output", position: { x: 1460, y: 160 }, data: {} },
      ];
      base.edges = [
        { id: input.nextId(), source: promptId, sourcePort: "text", target: llmId, targetPort: "prompt" },
        { id: input.nextId(), source: llmId, sourcePort: "text", target: generateId, targetPort: "prompt" },
        { id: input.nextId(), source: generateId, sourcePort: "images", target: outputId, targetPort: "images" },
      ];
      return base;
    }

    case "ab-model-compare": {
      const promptId = input.nextId();
      const generateAId = input.nextId();
      const generateBId = input.nextId();
      const compareId = input.nextId();
      base.nodes = [
        {
          id: promptId,
          type: "prompt",
          position: { x: 80, y: 220 },
          title: "Shared Prompt",
          data: { text: "Minimalist architectural atrium with warm skylight shadows and travertine walls" },
        },
        {
          id: generateAId,
          type: "generate-image",
          position: { x: 540, y: 60 },
          title: "Model A",
          data: generateData(input.model),
        },
        {
          id: generateBId,
          type: "generate-image",
          position: { x: 540, y: 380 },
          title: "Model B",
          data: generateData(input.model),
        },
        {
          id: compareId,
          type: "image-compare",
          position: { x: 1000, y: 180 },
          title: "A/B Compare",
          data: { mode: "slider" },
        },
      ];
      base.edges = [
        { id: input.nextId(), source: promptId, sourcePort: "text", target: generateAId, targetPort: "prompt" },
        { id: input.nextId(), source: promptId, sourcePort: "text", target: generateBId, targetPort: "prompt" },
        { id: input.nextId(), source: generateAId, sourcePort: "images", target: compareId, targetPort: "imageA" },
        { id: input.nextId(), source: generateBId, sourcePort: "images", target: compareId, targetPort: "imageB" },
      ];
      return base;
    }

    case "prompt-batch-sweep": {
      const listId = input.nextId();
      const generateId = input.nextId();
      const outputId = input.nextId();
      base.nodes = [
        {
          id: listId,
          type: "prompt-list",
          position: { x: 80, y: 140 },
          title: "Lighting Variations",
          data: {
            items: [
              "Morning mist over an alpine pine forest, soft pastel dawn light",
              "Midday clear sky over an alpine pine forest, crisp shadows",
              "Golden hour sunset over an alpine pine forest, warm amber glow",
              "Starlit midnight over an alpine pine forest, subtle moonlight",
            ],
          },
        },
        { id: generateId, type: "generate-image", position: { x: 540, y: 160 }, data: generateData(input.model) },
        { id: outputId, type: "output", position: { x: 1000, y: 160 }, data: {} },
      ];
      base.edges = [
        { id: input.nextId(), source: listId, sourcePort: "text", target: generateId, targetPort: "prompt" },
        { id: input.nextId(), source: generateId, sourcePort: "images", target: outputId, targetPort: "images" },
      ];
      return base;
    }

    case "annotate-and-edit": {
      const imageId = input.nextId();
      const annotationId = input.nextId();
      const promptId = input.nextId();
      const generateId = input.nextId();
      const outputId = input.nextId();
      base.nodes = [
        { id: imageId, type: "image-input", position: { x: 80, y: 80 }, title: "Source Image", data: {} },
        {
          id: annotationId,
          type: "annotation",
          position: { x: 540, y: 80 },
          title: "Annotation",
          data: { mode: "annotate" },
        },
        {
          id: promptId,
          type: "prompt",
          position: { x: 540, y: 380 },
          title: "Edit Prompt",
          data: { text: "Follow the marked edits on the image while keeping surrounding details consistent." },
        },
        { id: generateId, type: "generate-image", position: { x: 1000, y: 180 }, data: generateData(input.model) },
        { id: outputId, type: "output", position: { x: 1460, y: 180 }, data: {} },
      ];
      base.edges = [
        { id: input.nextId(), source: imageId, sourcePort: "image", target: annotationId, targetPort: "source" },
        { id: input.nextId(), source: annotationId, sourcePort: "image", target: generateId, targetPort: "references" },
        { id: input.nextId(), source: promptId, sourcePort: "text", target: generateId, targetPort: "prompt" },
        { id: input.nextId(), source: generateId, sourcePort: "images", target: outputId, targetPort: "images" },
      ];
      return base;
    }
  }
}

export const createWorkflowFromTemplate = workflowFromTemplate;
