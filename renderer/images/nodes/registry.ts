import type { NodeProps } from "@xyflow/react";
import type { ComponentType } from "react";
import { IMAGE_NODE_DEFINITIONS } from "../../shared/images/ports";
import type { ImageModelRef, ImageNodeType, WorkflowNode, WorkflowPosition } from "../../shared/images/schema";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { AnnotationNode } from "./annotation-node";
import { GenerateImageNode } from "./generate-image-node";
import { GroupNode } from "./group-node";
import { ImageCompareNode } from "./image-compare-node";
import { ImageInputNode } from "./image-input-node";
import { LlmPromptNode } from "./llm-prompt-node";
import { OutputNode } from "./output-node";
import { PromptListNode } from "./prompt-list-node";
import { PromptNode } from "./prompt-node";

/** Module-level and stable: React Flow re-mounts every node when nodeTypes changes identity. */
export const NODE_COMPONENTS: Record<ImageNodeType, ComponentType<NodeProps<WorkflowFlowNode>>> = {
  prompt: PromptNode,
  "image-input": ImageInputNode,
  "generate-image": GenerateImageNode,
  output: OutputNode,
  "image-compare": ImageCompareNode,
  annotation: AnnotationNode,
  "llm-prompt": LlmPromptNode,
  "prompt-list": PromptListNode,
  group: GroupNode,
};

export interface AddableNodeEntry {
  type: ImageNodeType;
  label: string;
}

export const PRIMARY_ADDABLE_NODES: readonly AddableNodeEntry[] = [
  { type: "prompt", label: "Prompt" },
  { type: "image-input", label: "Image" },
  { type: "generate-image", label: "Generate" },
  { type: "output", label: "Output" },
];

export const MORE_ADDABLE_NODES: readonly AddableNodeEntry[] = [
  { type: "prompt-list", label: "Prompt List" },
  { type: "llm-prompt", label: "LLM Prompt" },
  { type: "annotation", label: "Annotate" },
  { type: "image-compare", label: "Compare" },
  { type: "group", label: "Group" },
];

export const ADDABLE_NODES: readonly AddableNodeEntry[] = (Object.keys(IMAGE_NODE_DEFINITIONS) as ImageNodeType[]).map((type) => ({
  type,
  label: IMAGE_NODE_DEFINITIONS[type].title,
}));

export function createWorkflowNode(
  type: ImageNodeType,
  id: string,
  position: WorkflowPosition,
  defaultModel: ImageModelRef | undefined,
): WorkflowNode {
  switch (type) {
    case "prompt":
      return { id, type, position, data: { text: "" } };
    case "image-input":
      return { id, type, position, data: {} };
    case "generate-image":
      return { id, type, position, data: defaultModel ? { model: { ...defaultModel }, count: 1 } : { count: 1 } };
    case "output":
      return { id, type, position, data: {} };
    case "image-compare":
      return { id, type, position, data: { mode: "slider" } };
    case "annotation":
      return { id, type, position, data: { mode: "annotate" } };
    case "llm-prompt":
      return { id, type, position, data: { preset: "expand" } };
    case "prompt-list":
      return { id, type, position, data: { items: [""] } };
    case "group":
      return { id, type, position, dimensions: { width: 560, height: 360 }, data: { label: "Group", color: "neutral" } };
  }
}
