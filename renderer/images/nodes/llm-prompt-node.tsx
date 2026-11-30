import type { NodeProps } from "@xyflow/react";
import { ChevronDown, ChevronRight, Sparkles } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { LiveGuard } from "../../components/live-guard";
import {
  Badge,
  Button,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Text,
  Textarea,
} from "../../components/ui";
import type { LlmModelOption } from "../../shared/images/port";
import type { AttemptSnapshot } from "../../shared/images/run-types";
import {
  LLM_PROMPT_PRESETS,
  type ImageModelRef,
  type LlmPromptPreset,
} from "../../shared/images/schema";
import { AttemptBadge } from "../attempt-badge";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorCatalog,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { STALE_LABEL } from "../run-view-core";
import type { LlmPromptPatch } from "../workflow-session-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

const DEFAULT_MODEL_VALUE = "__default__";

export const LLM_PROMPT_PRESET_LABELS: Readonly<Record<LlmPromptPreset, string>> = Object.freeze({
  expand: "Expand prompt",
  "style-transfer": "Style transfer",
  describe: "Describe image",
  photorealistic: "Photorealistic",
  custom: "Custom",
});

function modelValueOf(model: ImageModelRef | undefined): string {
  if (!model) return DEFAULT_MODEL_VALUE;
  return `${model.provider}\u0000${model.id}`;
}

function parseModelValue(raw: string): ImageModelRef | undefined {
  if (raw === DEFAULT_MODEL_VALUE) return undefined;
  const separator = raw.indexOf("\u0000");
  if (separator <= 0 || separator === raw.length - 1) return undefined;
  return { provider: raw.slice(0, separator), id: raw.slice(separator + 1) };
}

export interface LlmPromptNodeBodyProps {
  preset: LlmPromptPreset;
  systemPrompt?: string;
  model?: ImageModelRef;
  llmModels: readonly LlmModelOption[];
  lastOutput?: string;
  attempt?: AttemptSnapshot;
  attempts?: readonly AttemptSnapshot[];
  running: boolean;
  stale?: boolean;
  onPatch(patch: LlmPromptPatch): void;
  onRunFromHere(): void;
}

export function LlmPromptNodeBody({
  preset,
  systemPrompt,
  model,
  llmModels,
  lastOutput,
  attempt,
  attempts,
  running,
  stale = false,
  onPatch,
  onRunFromHere,
}: LlmPromptNodeBodyProps) {
  const [instructionsOpen, setInstructionsOpen] = React.useState(preset === "custom" || Boolean(systemPrompt?.trim()));
  const instructionsId = React.useId();

  React.useEffect(() => {
    if (preset === "custom") setInstructionsOpen(true);
  }, [preset]);

  const selectedValue = modelValueOf(model);
  const hasMatchingOption =
    model === undefined ||
    llmModels.some((option) => option.provider === model.provider && option.model === model.id);
  const previewOutput = attempt?.textOutput ?? lastOutput;
  const hasSystemPrompt = Boolean(systemPrompt && systemPrompt.trim().length > 0);

  return (
    <div className="image-node-body flex flex-col gap-2">
      <div className="image-node-scroll-content flex flex-col gap-2">
        <div className="flex shrink-0 flex-col gap-0.5">
        <Text variant="small" color="secondary" className="text-mini">Preset</Text>
        <Select
          value={preset}
          onValueChange={(value) => {
            if ((LLM_PROMPT_PRESETS as readonly string[]).includes(value)) {
              onPatch({ preset: value as LlmPromptPreset });
            }
          }}
        >
          <SelectTrigger size="small" aria-label="Prompt preset" className="nodrag w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {LLM_PROMPT_PRESETS.map((entry) => (
              <SelectItem key={entry} value={entry}>{LLM_PROMPT_PRESET_LABELS[entry]}</SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      <div className="flex flex-col gap-0.5">
        <Text variant="small" color="secondary" className="text-mini">Chat model</Text>
        <Select
          value={selectedValue}
          onValueChange={(value) => onPatch({ model: parseModelValue(value) })}
        >
          <SelectTrigger size="small" aria-label="Chat model" className="nodrag w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={DEFAULT_MODEL_VALUE}>Default chat model</SelectItem>
            {llmModels.map((option) => {
              const key = `${option.provider}\u0000${option.model}`;
              return (
                <SelectItem key={key} value={key}>
                  {option.label}{option.supportsVision ? " · Vision" : ""}
                </SelectItem>
              );
            })}
            {model && !hasMatchingOption ? (
              <SelectItem value={selectedValue}>{model.id} (unavailable)</SelectItem>
            ) : null}
          </SelectContent>
        </Select>
      </div>

      <Button
        size="small"
        variant="transparent"
        className="nodrag w-full justify-between px-1.5 text-small text-secondary"
        aria-expanded={instructionsOpen}
        aria-controls={instructionsId}
        onClick={() => setInstructionsOpen((open) => !open)}
      >
        <span className="inline-flex items-center gap-1.5">
          {instructionsOpen ? <ChevronDown aria-hidden="true" className="size-3.5" /> : <ChevronRight aria-hidden="true" className="size-3.5" />}
          <span>{hasSystemPrompt ? "System instructions · set" : "System instructions"}</span>
        </span>
      </Button>

      {instructionsOpen ? (
        <div id={instructionsId} className="nodrag nowheel">
          <Textarea
            aria-label="System instructions"
            className="nodrag nowheel px-2 py-1.5 text-small"
            density="compact"
            rows={3}
            placeholder={preset === "custom" ? "Write custom instructions for the LLM…" : "Optional extra direction…"}
            value={systemPrompt ?? ""}
            onChange={(event) => onPatch({ systemPrompt: event.target.value })}
          />
        </div>
      ) : null}

      {previewOutput ? (
        <div className="image-llm-output-box nodrag nowheel flex flex-col gap-1 rounded-control bg-well p-2">
          <div className="flex shrink-0 items-center gap-1 text-mini font-medium text-tertiary">
            <Sparkles aria-hidden="true" className="size-3" />
            <span>Output</span>
          </div>
          <p className="image-llm-output m-0 text-small text-primary">{previewOutput}</p>
        </div>
      ) : null}

      {(attempts && attempts.length > 0) || attempt ? <AttemptBadge attempt={attempt} attempts={attempts} /> : null}
      {stale ? <Badge color="warning" className="self-start">{STALE_LABEL}</Badge> : null}
      </div>

      <LiveGuard guard="you">
        <Button size="small" variant="muted" className="nodrag shrink-0" disabled={running} onClick={onRunFromHere}>
          Run from Here
        </Button>
      </LiveGuard>
    </div>
  );
}

function LlmPromptNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const catalog = useWorkflowEditorCatalog();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  if (node.type !== "llm-prompt") return null;
  const title = node.title ?? "LLM Prompt";
  const preset: LlmPromptPreset = node.data.preset ?? "expand";

  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      nodeType="llm-prompt"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle="LLM Prompt"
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
        <LlmPromptNodeBody
          preset={preset}
          systemPrompt={node.data.systemPrompt}
          model={node.data.model}
          llmModels={catalog.llmModels}
          lastOutput={node.data.lastOutput}
          attempt={run.attempts.get(id)}
          attempts={run.attemptsByNode.get(id)}
          running={run.running}
          stale={run.stale.has(id)}
          onPatch={(patch) => actions.apply({ type: "set-llm-prompt", nodeId: id, patch })}
          onRunFromHere={() => actions.runFromHere(id)}
        />
      </CanvasNodeChrome>
      <NodePorts type="llm-prompt" />
    </ImageNodeFrame>
  );
}

export const LlmPromptNode = React.memo(LlmPromptNodeComponent, areFlowNodePropsEqual);
