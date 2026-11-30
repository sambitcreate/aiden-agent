import type { NodeProps } from "@xyflow/react";
import { Columns2, GripVertical, SlidersHorizontal } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { Button, Text } from "../../components/ui";
import type { ImageCompareMode } from "../../shared/images/schema";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import type { ResolvedInputImage } from "../run-view-core";
import { clampSplitPercent } from "../viewer/viewer-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

export interface ImageCompareNodeBodyProps {
  mode: ImageCompareMode;
  imageA: ResolvedInputImage | null;
  imageB: ResolvedInputImage | null;
  onModeChange(mode: ImageCompareMode): void;
}

function ComparePlaceholder({ label }: { label: string }) {
  return (
    <div className="image-compare-node-empty flex h-full w-full items-center justify-center p-3 text-center">
      <Text variant="small" color="secondary">{label}</Text>
    </div>
  );
}

export function ImageCompareNodeBody({
  mode,
  imageA,
  imageB,
  onModeChange,
}: ImageCompareNodeBodyProps) {
  const [split, setSplit] = React.useState(50);
  const stageRef = React.useRef<HTMLDivElement>(null);
  const dragging = React.useRef(false);
  const clamped = clampSplitPercent(split);

  const updateFromClientX = (clientX: number) => {
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return;
    setSplit(clampSplitPercent(((clientX - rect.left) / rect.width) * 100));
  };

  const hasAny = imageA !== null || imageB !== null;
  const srcA = imageA?.url;
  const srcB = imageB?.url;

  return (
    <div className="image-node-body flex flex-col gap-2">
      <div className="nodrag flex shrink-0 items-center gap-1" role="group" aria-label="Compare mode">
        <Button
          size="small"
          variant={mode === "slider" ? "muted" : "transparent"}
          className="nodrag flex-1"
          aria-pressed={mode === "slider"}
          onClick={() => onModeChange("slider")}
        >
          <SlidersHorizontal aria-hidden="true" className="size-3.5" />
          Slider
        </Button>
        <Button
          size="small"
          variant={mode === "side-by-side" ? "muted" : "transparent"}
          className="nodrag flex-1"
          aria-pressed={mode === "side-by-side"}
          onClick={() => onModeChange("side-by-side")}
        >
          <Columns2 aria-hidden="true" className="size-3.5" />
          Side-by-Side
        </Button>
      </div>

      {!hasAny ? (
        <div className="image-compare-node-stage flex items-center justify-center p-4 text-center" data-compare-mode={mode}>
          <Text variant="small" color="secondary">
            Connect Image A and Image B to compare.
          </Text>
        </div>
      ) : mode === "side-by-side" ? (
        <div
          className="image-compare-node-stage image-compare-node-side nodrag"
          data-compare-mode="side-by-side"
        >
          <figure className="image-compare-node-pane">
            {srcA ? (
              <img src={srcA} alt="Image A" data-compare-slot="a" draggable={false} />
            ) : (
              <ComparePlaceholder label={imageA ? "Loading A…" : "Image A"} />
            )}
            <figcaption className="image-compare-node-pill">A</figcaption>
          </figure>
          <figure className="image-compare-node-pane">
            {srcB ? (
              <img src={srcB} alt="Image B" data-compare-slot="b" draggable={false} />
            ) : (
              <ComparePlaceholder label={imageB ? "Loading B…" : "Image B"} />
            )}
            <figcaption className="image-compare-node-pill">B</figcaption>
          </figure>
        </div>
      ) : (
        <div
          ref={stageRef}
          className="image-compare-node-stage image-compare-node-slider nodrag nowheel"
          data-compare-mode="slider"
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            event.stopPropagation();
            dragging.current = true;
            event.currentTarget.setPointerCapture?.(event.pointerId);
            updateFromClientX(event.clientX);
          }}
          onPointerMove={(event) => {
            if (!dragging.current) return;
            event.stopPropagation();
            updateFromClientX(event.clientX);
          }}
          onPointerUp={(event) => {
            dragging.current = false;
            if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
              event.currentTarget.releasePointerCapture(event.pointerId);
            }
          }}
          onPointerCancel={() => {
            dragging.current = false;
          }}
        >
          <div className="image-compare-node-layer">
            {srcB ? (
              <img src={srcB} alt="Image B" data-compare-slot="b" draggable={false} />
            ) : (
              <ComparePlaceholder label={imageB ? "Loading B…" : "Waiting for Image B"} />
            )}
          </div>
          <div
            className="image-compare-node-layer"
            style={{ clipPath: `inset(0 ${100 - clamped}% 0 0)` }}
          >
            {srcA ? (
              <img src={srcA} alt="Image A" data-compare-slot="a" draggable={false} />
            ) : (
              <ComparePlaceholder label={imageA ? "Loading A…" : "Waiting for Image A"} />
            )}
          </div>
          <span className="image-compare-node-pill image-compare-node-pill-left">A</span>
          <span className="image-compare-node-pill image-compare-node-pill-right">B</span>
          <div
            role="slider"
            tabIndex={0}
            aria-label="Compare split position"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(clamped)}
            className="image-compare-node-divider nodrag"
            style={{ left: `${clamped}%` }}
            onKeyDown={(event) => {
              const step = event.shiftKey ? 10 : 2;
              if (event.key === "ArrowLeft") {
                event.preventDefault();
                event.stopPropagation();
                setSplit(clampSplitPercent(clamped - step));
              } else if (event.key === "ArrowRight") {
                event.preventDefault();
                event.stopPropagation();
                setSplit(clampSplitPercent(clamped + step));
              } else if (event.key === "Home") {
                event.preventDefault();
                event.stopPropagation();
                setSplit(0);
              } else if (event.key === "End") {
                event.preventDefault();
                event.stopPropagation();
                setSplit(100);
              }
            }}
          >
            <span className="image-compare-node-handle" aria-hidden="true">
              <GripVertical className="size-3" />
            </span>
          </div>
        </div>
      )}
    </div>
  );
}

function ImageCompareNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  if (node.type !== "image-compare") return null;
  const title = node.title ?? node.data.label ?? "Image Compare";
  const mode: ImageCompareMode = node.data.mode ?? "slider";
  const imageA = run.inputImageFor(id, "imageA");
  const imageB = run.inputImageFor(id, "imageB");

  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      defaultWidth={320}
      nodeType="image-compare"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle={node.data.label ?? "Image Compare"}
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
        <ImageCompareNodeBody
          mode={mode}
          imageA={imageA}
          imageB={imageB}
          onModeChange={(nextMode) => actions.apply({ type: "set-compare-mode", nodeId: id, mode: nextMode })}
        />
      </CanvasNodeChrome>
      <NodePorts type="image-compare" />
    </ImageNodeFrame>
  );
}

export const ImageCompareNode = React.memo(ImageCompareNodeComponent, areFlowNodePropsEqual);
