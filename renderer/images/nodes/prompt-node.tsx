import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import { Badge, Text, Textarea } from "../../components/ui";
import { CanvasNodeChrome } from "../../canvas";
import { extractPromptVariables } from "../../shared/images/prompt-variables";
import { IMAGE_WORKFLOW_LIMITS } from "../../shared/images/schema";
import { areFlowNodePropsEqual, useWorkflowEditorActions, useWorkflowEditorUi } from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

const encoder = new TextEncoder();
const LIMIT_WARNING_BYTES = Math.floor(IMAGE_WORKFLOW_LIMITS.maxPromptBytes * 0.85);

export function promptLimitCue(text: string): { label: string; atLimit: boolean } | null {
  const bytes = encoder.encode(text).byteLength;
  if (bytes < LIMIT_WARNING_BYTES) return null;
  const maxKb = Math.round(IMAGE_WORKFLOW_LIMITS.maxPromptBytes / 1024);
  if (bytes >= IMAGE_WORKFLOW_LIMITS.maxPromptBytes) {
    return { label: `At ${maxKb} KB limit`, atLimit: true };
  }
  return { label: `${(bytes / 1024).toFixed(1)} / ${maxKb} KB`, atLimit: false };
}

export function PromptNodeBody({ text, onChange }: { text: string; onChange(text: string): void }) {
  const cue = promptLimitCue(text);
  const variables = extractPromptVariables(text);
  return (
    <div className="image-node-body flex flex-col gap-1">
      <Textarea
        aria-label="Prompt text"
        className="image-node-fill-textarea nodrag nowheel"
        density="compact"
        rows={4}
        value={text}
        placeholder="Describe the image you want"
        onChange={(event) => onChange(event.target.value)}
      />
      {variables.length > 0 || cue ? (
        <div className="flex shrink-0 items-center justify-between gap-2">
          {variables.length > 0 ? (
            <Badge
              color="blue"
              title={`Variables: ${variables.map((name) => `\${${name}}`).join(", ")}`}
            >
              {variables.length === 1 ? `\${${variables[0]}}` : `\${var} · ${variables.length}`}
            </Badge>
          ) : (
            <span />
          )}
          {cue ? (
            <Text
              variant="small"
              color="secondary"
              className={cue.atLimit ? "text-mini text-status-warning tabular-nums" : "text-mini tabular-nums"}
            >
              {cue.label}
            </Text>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

function PromptNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  if (node.type !== "prompt") return null;
  const title = node.title ?? "Prompt";
  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      nodeType="prompt"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle="Prompt"
            editing={ui.renamingNodeId === id}
            onEditingChange={(editing) => actions.requestRenameNode(editing ? id : null)}
            onCommit={(nextTitle) => actions.apply({ type: "rename-node", nodeId: id, title: nextTitle })}
          />
        }
        selected={selected}
        toolbar={
          selected ? (
            <NodeDeleteButton
              title={title}
              onDelete={() => actions.apply({ type: "remove", nodeIds: [id], edgeIds: [] })}
            />
          ) : undefined
        }
      >
        <PromptNodeBody text={node.data.text} onChange={(text) => actions.apply({ type: "set-prompt", nodeId: id, text })} />
      </CanvasNodeChrome>
      <NodePorts type="prompt" />
    </ImageNodeFrame>
  );
}

export const PromptNode = React.memo(PromptNodeComponent, areFlowNodePropsEqual);
