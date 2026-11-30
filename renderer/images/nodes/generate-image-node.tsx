import { useNavigate } from "@tanstack/react-router";
import type { NodeProps } from "@xyflow/react";
import { ChevronDown, ChevronLeft, ChevronRight, Dices, X } from "lucide-react";
import * as React from "react";
import { LiveGuard } from "../../components/live-guard";
import {
  Badge,
  Button,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Text,
  Textarea,
} from "../../components/ui";
import { CanvasNodeChrome } from "../../canvas";
import type { ImageModelOption } from "../../shared/images/port";
import type { AttemptSnapshot, OutputRef } from "../../shared/images/run-types";
import {
  IMAGE_GENERATION_COUNTS,
  IMAGE_WORKFLOW_LIMITS,
  type GenerateImageNodeData,
  type ImageGenerationCount,
  type ImageModelRef,
  type ImageOutputFormat,
} from "../../shared/images/schema";
import { AttemptBadge } from "../attempt-badge";
import {
  GENERATE_ASPECT_RATIOS,
  GENERATE_GUIDANCE_BOUNDS,
  GENERATE_QUALITIES,
  GENERATE_RESOLUTIONS,
  GENERATE_STEPS_BOUNDS,
  countNonDefaultAdvancedParams,
  randomSeed,
  type GenerateImageParamsPatch,
} from "../editor-core";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorCatalog,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { ModelPicker } from "../model-picker";
import { STALE_LABEL, ownValue } from "../run-view-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

const AUTO = "__auto__";

const OUTPUT_FORMAT_LABELS: Record<ImageOutputFormat, string> = {
  png: "PNG",
  jpeg: "JPEG",
  webp: "WebP",
};

const QUALITY_LABELS: Record<(typeof GENERATE_QUALITIES)[number], string> = {
  low: "Low",
  medium: "Medium",
  high: "High",
};

function parseClampedInt(raw: string, min: number, max: number): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const parsed = Number(trimmed);
  if (!Number.isFinite(parsed)) return undefined;
  return Math.max(min, Math.min(max, Math.trunc(parsed)));
}

function parseClampedFloat(raw: string, min: number, max: number): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const parsed = Number(trimmed);
  if (!Number.isFinite(parsed)) return undefined;
  return Math.max(min, Math.min(max, parsed));
}

export function GenerateImageNodeBody({
  model,
  models,
  params,
  attempt,
  attempts,
  outputs = [],
  assetUrls = {},
  running,
  stale = false,
  onModel,
  onParams,
  onRunFromHere,
  onOpenImage,
  onOpenSettings,
}: {
  model: ImageModelRef | undefined;
  models: readonly ImageModelOption[];
  params?: GenerateImageNodeData;
  attempt: AttemptSnapshot | undefined;
  attempts?: readonly AttemptSnapshot[];
  outputs?: readonly OutputRef[];
  assetUrls?: Readonly<Record<string, string>>;
  running: boolean;
  stale?: boolean;
  onModel(model: ImageModelRef): void;
  onParams?(patch: GenerateImageParamsPatch): void;
  onRunFromHere(): void;
  onOpenImage?(index: number): void;
  onOpenSettings?: () => void;
}) {
  const [advancedOpen, setAdvancedOpen] = React.useState(false);
  const [previewIndex, setPreviewIndex] = React.useState(0);
  const advancedId = React.useId();
  const data = params ?? {};
  const count = data.count ?? 1;
  const aspectRatio = data.aspectRatio ?? AUTO;
  const resolution = data.resolution ?? AUTO;
  const outputFormat = data.outputFormat ?? AUTO;
  const quality = data.quality ?? AUTO;
  const advancedCount = countNonDefaultAdvancedParams(data);
  const update = (patch: GenerateImageParamsPatch) => onParams?.(patch);

  const firstAssetId = outputs[0]?.assetId;
  const previousFirstAssetId = React.useRef(firstAssetId);
  React.useEffect(() => {
    if (firstAssetId !== previousFirstAssetId.current) {
      previousFirstAssetId.current = firstAssetId;
      setPreviewIndex(0);
    }
  }, [firstAssetId]);

  const outputCount = outputs.length;
  const clampedIndex = outputCount > 0 ? Math.min(previewIndex, outputCount - 1) : 0;
  const activeOutput = outputCount > 0 ? outputs[clampedIndex] : undefined;
  const activeUrl = activeOutput ? ownValue(assetUrls, activeOutput.assetId) : undefined;
  const hasAttempts = (attempts && attempts.length > 0) || attempt !== undefined;

  return (
    <div className="image-node-body flex flex-col gap-2">
      <div className="image-node-scroll-content flex flex-col gap-2">
        <ModelPicker value={model} models={models} onChange={onModel} onOpenSettings={onOpenSettings} />

      <div className="nodrag grid grid-cols-[minmax(0,1fr)_5.5rem] gap-1.5">
        <div className="flex min-w-0 flex-col gap-0.5">
          <Text variant="small" color="secondary" className="text-mini">Aspect</Text>
          <Select
            value={aspectRatio}
            onValueChange={(value) => update({ aspectRatio: value === AUTO ? undefined : value })}
          >
            <SelectTrigger size="small" aria-label="Aspect ratio" className="nodrag w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={AUTO}>Auto</SelectItem>
              {GENERATE_ASPECT_RATIOS.map((ratio) => (
                <SelectItem key={ratio} value={ratio}>{ratio}</SelectItem>
              ))}
              {data.aspectRatio && !(GENERATE_ASPECT_RATIOS as readonly string[]).includes(data.aspectRatio) ? (
                <SelectItem value={data.aspectRatio}>{data.aspectRatio}</SelectItem>
              ) : null}
            </SelectContent>
          </Select>
        </div>

        <div className="flex min-w-0 flex-col gap-0.5">
          <Text variant="small" color="secondary" className="text-mini">Count</Text>
          <Select
            value={String(count)}
            onValueChange={(value) => {
              const parsed = Number(value) as ImageGenerationCount;
              if ((IMAGE_GENERATION_COUNTS as readonly number[]).includes(parsed)) {
                update({ count: parsed });
              }
            }}
          >
            <SelectTrigger size="small" aria-label="Image count" className="nodrag w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {IMAGE_GENERATION_COUNTS.map((option) => (
                <SelectItem key={option} value={String(option)}>{String(option)}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </div>

      <Button
        size="small"
        variant="transparent"
        className="nodrag w-full justify-between px-1.5 text-small text-secondary"
        aria-expanded={advancedOpen}
        aria-controls={advancedId}
        onClick={() => setAdvancedOpen((open) => !open)}
      >
        <span className="inline-flex items-center gap-1.5">
          {advancedOpen ? <ChevronDown aria-hidden="true" className="size-3.5" /> : <ChevronRight aria-hidden="true" className="size-3.5" />}
          <span>{advancedCount > 0 ? `Advanced · ${advancedCount}` : "Advanced"}</span>
        </span>
      </Button>

      {advancedOpen ? (
        <div
          id={advancedId}
          className="image-node-advanced nodrag nowheel flex flex-col gap-2 rounded-control bg-well p-2.5"
        >
          <div className="flex flex-col gap-0.5">
            <Text variant="small" color="secondary" className="text-mini">Resolution / Size</Text>
            <Select
              value={resolution}
              onValueChange={(value) => update({ resolution: value === AUTO ? undefined : value })}
            >
              <SelectTrigger size="small" aria-label="Resolution" className="nodrag w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={AUTO}>Auto</SelectItem>
                {GENERATE_RESOLUTIONS.map((option) => (
                  <SelectItem key={option} value={option}>{option}</SelectItem>
                ))}
                {data.resolution && !(GENERATE_RESOLUTIONS as readonly string[]).includes(data.resolution) ? (
                  <SelectItem value={data.resolution}>{data.resolution}</SelectItem>
                ) : null}
              </SelectContent>
            </Select>
          </div>

          <div className="flex flex-col gap-0.5">
            <Text variant="small" color="secondary" className="text-mini">Seed</Text>
            <div className="flex items-center gap-1">
              <Input
                type="number"
                inputMode="numeric"
                min={0}
                max={IMAGE_WORKFLOW_LIMITS.maxSeed}
                step={1}
                placeholder="Random"
                aria-label="Seed"
                className="image-numeric-input nodrag nowheel h-7 min-w-0 flex-1 px-2 text-small tabular-nums"
                value={data.seed === undefined ? "" : String(data.seed)}
                onChange={(event) => update({ seed: parseClampedInt(event.target.value, 0, IMAGE_WORKFLOW_LIMITS.maxSeed) })}
              />
              <Button
                size="small"
                variant="muted"
                iconOnly
                aria-label="Randomize seed"
                title="Randomize seed"
                className="nodrag"
                onClick={() => update({ seed: randomSeed() })}
              >
                <Dices aria-hidden="true" />
              </Button>
              <Button
                size="small"
                variant="transparent"
                iconOnly
                aria-label="Clear seed"
                title="Clear seed"
                className="nodrag"
                disabled={data.seed === undefined}
                onClick={() => update({ seed: undefined })}
              >
                <X aria-hidden="true" />
              </Button>
            </div>
          </div>

          <div className="flex flex-col gap-0.5">
            <Text variant="small" color="secondary" className="text-mini">Negative Prompt</Text>
            <Textarea
              aria-label="Negative prompt"
              className="nodrag nowheel px-2 py-1.5 text-small"
              density="compact"
              rows={2}
              placeholder="Things to avoid…"
              value={data.negativePrompt ?? ""}
              onChange={(event) => update({ negativePrompt: event.target.value || undefined })}
            />
          </div>

          <div className="grid grid-cols-2 gap-1.5">
            <div className="flex min-w-0 flex-col gap-0.5">
              <Text variant="small" color="secondary" className="text-mini">Guidance Scale</Text>
              <Input
                type="number"
                inputMode="decimal"
                min={GENERATE_GUIDANCE_BOUNDS.min}
                max={GENERATE_GUIDANCE_BOUNDS.max}
                step={0.5}
                placeholder="Auto"
                aria-label="Guidance scale"
                className="image-numeric-input nodrag nowheel h-7 px-2 text-small tabular-nums"
                value={data.guidanceScale === undefined ? "" : String(data.guidanceScale)}
                onChange={(event) =>
                  update({
                    guidanceScale: parseClampedFloat(
                      event.target.value,
                      GENERATE_GUIDANCE_BOUNDS.min,
                      GENERATE_GUIDANCE_BOUNDS.max,
                    ),
                  })
                }
              />
            </div>

            <div className="flex min-w-0 flex-col gap-0.5">
              <Text variant="small" color="secondary" className="text-mini">Steps</Text>
              <Input
                type="number"
                inputMode="numeric"
                min={GENERATE_STEPS_BOUNDS.min}
                max={GENERATE_STEPS_BOUNDS.max}
                step={1}
                placeholder="Auto"
                aria-label="Steps"
                className="image-numeric-input nodrag nowheel h-7 px-2 text-small tabular-nums"
                value={data.steps === undefined ? "" : String(data.steps)}
                onChange={(event) =>
                  update({
                    steps: parseClampedInt(event.target.value, GENERATE_STEPS_BOUNDS.min, GENERATE_STEPS_BOUNDS.max),
                  })
                }
              />
            </div>
          </div>

          <div className="grid grid-cols-2 gap-1.5">
            <div className="flex min-w-0 flex-col gap-0.5">
              <Text variant="small" color="secondary" className="text-mini">Format</Text>
              <Select
                value={outputFormat}
                onValueChange={(value) =>
                  update({ outputFormat: value === AUTO ? undefined : (value as ImageOutputFormat) })
                }
              >
                <SelectTrigger size="small" aria-label="Output format" className="nodrag w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={AUTO}>Auto</SelectItem>
                  {(Object.keys(OUTPUT_FORMAT_LABELS) as ImageOutputFormat[]).map((format) => (
                    <SelectItem key={format} value={format}>{OUTPUT_FORMAT_LABELS[format]}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>

            <div className="flex min-w-0 flex-col gap-0.5">
              <Text variant="small" color="secondary" className="text-mini">Quality</Text>
              <Select
                value={quality}
                onValueChange={(value) => update({ quality: value === AUTO ? undefined : value })}
              >
                <SelectTrigger size="small" aria-label="Quality" className="nodrag w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={AUTO}>Auto</SelectItem>
                  {GENERATE_QUALITIES.map((option) => (
                    <SelectItem key={option} value={option}>{QUALITY_LABELS[option]}</SelectItem>
                  ))}
                  {data.quality && !(GENERATE_QUALITIES as readonly string[]).includes(data.quality) ? (
                    <SelectItem value={data.quality}>{data.quality}</SelectItem>
                  ) : null}
                </SelectContent>
              </Select>
            </div>
          </div>
        </div>
      ) : null}

      {activeOutput ? (
        <div className="image-generate-preview nodrag flex flex-col overflow-hidden rounded-control bg-well">
          <button
            type="button"
            className="image-thumb image-generate-preview-trigger nodrag"
            aria-label={
              outputCount > 1
                ? `Open generated image ${clampedIndex + 1} of ${outputCount}`
                : "Open generated image"
            }
            onClick={() => onOpenImage?.(clampedIndex)}
          >
            {activeUrl ? (
              <img
                src={activeUrl}
                alt={`Generated image ${clampedIndex + 1}`}
                width={activeOutput.width}
                height={activeOutput.height}
                draggable={false}
              />
            ) : (
              <div
                className="image-gallery-placeholder"
                role="img"
                aria-label={`Generated image ${clampedIndex + 1}, loading`}
              />
            )}
          </button>
          {outputCount > 1 ? (
            <div className="image-generate-carousel nodrag flex items-center justify-between gap-1 px-1.5 py-1">
              <Button
                size="small"
                variant="transparent"
                iconOnly
                className="nodrag size-6"
                aria-label="Previous generated image"
                title="Previous image"
                onClick={() => setPreviewIndex((current) => (current - 1 + outputCount) % outputCount)}
              >
                <ChevronLeft aria-hidden="true" className="size-3.5" />
              </Button>
              <span className="text-mini font-medium text-secondary tabular-nums" aria-live="polite">
                {clampedIndex + 1} / {outputCount}
              </span>
              <Button
                size="small"
                variant="transparent"
                iconOnly
                className="nodrag size-6"
                aria-label="Next generated image"
                title="Next image"
                onClick={() => setPreviewIndex((current) => (current + 1) % outputCount)}
              >
                <ChevronRight aria-hidden="true" className="size-3.5" />
              </Button>
            </div>
          ) : null}
        </div>
      ) : null}

      {hasAttempts ? <AttemptBadge attempt={attempt} attempts={attempts} /> : null}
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

function GenerateImageNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const catalog = useWorkflowEditorCatalog();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const navigate = useNavigate();
  const node = data.node;
  if (node.type !== "generate-image") return null;
  const title = node.title ?? "Generate Image";
  const nodeAttempts = run.attemptsByNode.get(id);
  const outputs = run.outputsFor(id);
  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      nodeType="generate-image"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle="Generate Image"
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
        <GenerateImageNodeBody
          model={node.data.model}
          models={catalog.models}
          params={node.data}
          attempt={run.attempts.get(id)}
          attempts={nodeAttempts}
          outputs={outputs}
          assetUrls={run.assetUrls}
          running={run.running}
          stale={run.stale.has(id)}
          onModel={(model) => actions.apply({ type: "set-model", nodeId: id, model })}
          onParams={(params) => actions.apply({ type: "set-node-params", nodeId: id, params })}
          onRunFromHere={() => actions.runFromHere(id)}
          onOpenImage={(index) => actions.openImage(id, index)}
          onOpenSettings={() => void navigate({ to: "/settings", search: { section: "imageGeneration" } })}
        />
      </CanvasNodeChrome>
      <NodePorts type="generate-image" />
    </ImageNodeFrame>
  );
}

export const GenerateImageNode = React.memo(GenerateImageNodeComponent, areFlowNodePropsEqual);
