import type { NodeProps } from "@xyflow/react";
import { ArrowUpRight, Brush, Check, Eraser, Square, Type, Undo2 } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { Badge, Button, Dialog, Input, Text, toast } from "../../components/ui";
import { createImagesIpc } from "../../lib/create-images-ipc";
import type { AnnotationMode } from "../../shared/images/schema";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { ownValue, type ResolvedInputImage } from "../run-view-core";
import {
  ANNOTATION_STROKE_WIDTHS,
  ANNOTATION_SWATCHES,
  DEFAULT_ANNOTATION_CANVAS_SIZE,
  fitAnnotationCanvasDimensions,
  parseAnnotationStrokes,
  renderAnnotationCanvas,
  serializeAnnotationStrokes,
  type AnnotationPoint,
  type AnnotationStroke,
  type AnnotationTool,
} from "./annotation-canvas-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

export interface AnnotationSourceBytes {
  bytes: Uint8Array;
  mimeType: string;
}

export interface AnnotationEditorDialogProps {
  open: boolean;
  onOpenChange(open: boolean): void;
  sourceAssetId?: string;
  sourceUrl?: string;
  loadSourceBytes?: (assetId: string) => Promise<AnnotationSourceBytes | null>;
  initialMode: AnnotationMode;
  initialStrokesJson?: string;
  saving?: boolean;
  onSave(payload: { pngBytes: Uint8Array; strokesJson: string; mode: AnnotationMode }): Promise<void> | void;
}

async function defaultLoadSourceBytes(assetId: string): Promise<AnnotationSourceBytes | null> {
  const result = await createImagesIpc.imageAction({ op: "read-bytes", assetId });
  if (!result.ok || !result.bytes || !result.mimeType) return null;
  return { bytes: result.bytes, mimeType: result.mimeType };
}

const TOOL_ITEMS: readonly { id: AnnotationTool; label: string; icon: React.ComponentType<{ className?: string }> }[] = [
  { id: "brush", label: "Brush", icon: Brush },
  { id: "arrow", label: "Arrow", icon: ArrowUpRight },
  { id: "rect", label: "Rectangle", icon: Square },
  { id: "text", label: "Text", icon: Type },
];

function canvasToPngBytes(canvas: HTMLCanvasElement): Promise<Uint8Array> {
  return new Promise((resolve, reject) => {
    canvas.toBlob(
      (blob) => {
        if (!blob) {
          reject(new Error("Could not export the annotated image."));
          return;
        }
        void blob.arrayBuffer().then(
          (buffer) => resolve(new Uint8Array(buffer)),
          reject,
        );
      },
      "image/png",
    );
  });
}

export function AnnotationEditorDialog({
  open,
  onOpenChange,
  sourceAssetId,
  sourceUrl,
  loadSourceBytes = defaultLoadSourceBytes,
  initialMode,
  initialStrokesJson,
  saving = false,
  onSave,
}: AnnotationEditorDialogProps) {
  const [tool, setTool] = React.useState<AnnotationTool>("brush");
  const [mode, setMode] = React.useState<AnnotationMode>(initialMode);
  const [color, setColor] = React.useState<string>(ANNOTATION_SWATCHES[0]!.hex);
  const [strokeWidth, setStrokeWidth] = React.useState<number>(ANNOTATION_STROKE_WIDTHS[1]);
  const [strokes, setStrokes] = React.useState<AnnotationStroke[]>(() => parseAnnotationStrokes(initialStrokesJson));
  const [draftStroke, setDraftStroke] = React.useState<AnnotationStroke | null>(null);
  const [pendingText, setPendingText] = React.useState<{ at: AnnotationPoint; value: string } | null>(null);
  const [canvasSize, setCanvasSize] = React.useState<{ width: number; height: number }>({
    ...DEFAULT_ANNOTATION_CANVAS_SIZE,
  });
  const [sourceImage, setSourceImage] = React.useState<HTMLImageElement | null>(null);
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const drawingRef = React.useRef(false);
  const textInputRef = React.useRef<HTMLInputElement>(null);

  React.useEffect(() => {
    if (!open) return;
    setMode(initialMode);
    setStrokes(parseAnnotationStrokes(initialStrokesJson));
    setDraftStroke(null);
    setPendingText(null);
  }, [open, initialMode, initialStrokesJson]);

  React.useEffect(() => {
    if (!open || (!sourceAssetId && !sourceUrl)) {
      setSourceImage(null);
      setCanvasSize({ ...DEFAULT_ANNOTATION_CANVAS_SIZE });
      return;
    }
    let cancelled = false;
    let objectUrl: string | null = null;

    const loadIntoImage = (src: string) => {
      const img = new Image();
      img.onload = () => {
        if (cancelled) return;
        setSourceImage(img);
        setCanvasSize(fitAnnotationCanvasDimensions(img.naturalWidth, img.naturalHeight));
      };
      img.onerror = () => {
        if (cancelled) return;
        setSourceImage(null);
        setCanvasSize({ ...DEFAULT_ANNOTATION_CANVAS_SIZE });
      };
      img.src = src;
    };

    if (sourceAssetId) {
      void loadSourceBytes(sourceAssetId)
        .then((loaded) => {
          if (cancelled) return;
          if (!loaded) {
            setSourceImage(null);
            setCanvasSize({ ...DEFAULT_ANNOTATION_CANVAS_SIZE });
            return;
          }
          // Copy into a standalone Uint8Array so Blob gets an exact-bounds ArrayBuffer.
          const copy = new Uint8Array(loaded.bytes);
          objectUrl = URL.createObjectURL(new Blob([copy], { type: loaded.mimeType }));
          loadIntoImage(objectUrl);
        })
        .catch(() => {
          if (cancelled) return;
          setSourceImage(null);
          setCanvasSize({ ...DEFAULT_ANNOTATION_CANVAS_SIZE });
        });
    } else if (sourceUrl) {
      loadIntoImage(sourceUrl);
    }

    return () => {
      cancelled = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [open, sourceAssetId, sourceUrl, loadSourceBytes]);

  React.useEffect(() => {
    if (!open) return;
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const allStrokes = draftStroke ? [...strokes, draftStroke] : strokes;
    renderAnnotationCanvas(ctx, canvasSize, allStrokes, mode, sourceImage);
  }, [open, strokes, draftStroke, mode, sourceImage, canvasSize]);

  React.useEffect(() => {
    if (pendingText) {
      textInputRef.current?.focus();
    }
  }, [pendingText]);

  const toCanvasPoint = (event: React.PointerEvent<HTMLCanvasElement>): AnnotationPoint | null => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    return {
      x: ((event.clientX - rect.left) / rect.width) * canvasSize.width,
      y: ((event.clientY - rect.top) / rect.height) * canvasSize.height,
    };
  };

  const commitPendingText = () => {
    if (!pendingText) return;
    const trimmed = pendingText.value.trim();
    if (trimmed) {
      setStrokes((current) => [
        ...current,
        { kind: "text", color, width: strokeWidth, at: pendingText.at, text: trimmed.slice(0, 200) },
      ]);
    }
    setPendingText(null);
  };

  const handleSave = async () => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    const finalStrokes = pendingText?.value.trim()
      ? [
          ...strokes,
          { kind: "text" as const, color, width: strokeWidth, at: pendingText.at, text: pendingText.value.trim().slice(0, 200) },
        ]
      : strokes;
    if (ctx) {
      renderAnnotationCanvas(ctx, canvasSize, finalStrokes, mode, sourceImage);
    }
    const pngBytes = await canvasToPngBytes(canvas);
    await onSave({
      pngBytes,
      strokesJson: serializeAnnotationStrokes(finalStrokes),
      mode,
    });
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!saving) onOpenChange(next);
      }}
      title="Annotate image"
      description="Draw callouts or paint a mask region to guide image generation."
      confirmLabel="Save Annotation"
      cancelLabel="Cancel"
      busy={saving}
      size="large"
      onConfirm={handleSave}
    >
      <div className="flex flex-col gap-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1" role="toolbar" aria-label="Annotation tools">
            {TOOL_ITEMS.map(({ id, label, icon: Icon }) => (
              <Button
                key={id}
                size="small"
                variant={tool === id ? "muted" : "transparent"}
                aria-pressed={tool === id}
                onClick={() => {
                  commitPendingText();
                  setTool(id);
                }}
              >
                <Icon aria-hidden="true" className="size-3.5" />
                {label}
              </Button>
            ))}
          </div>

          <div className="flex items-center gap-0.5 rounded-control bg-well p-0.5" role="group" aria-label="Annotation mode">
            <Button
              size="small"
              variant={mode === "annotate" ? "muted" : "transparent"}
              aria-pressed={mode === "annotate"}
              onClick={() => setMode("annotate")}
            >
              Annotate
            </Button>
            <Button
              size="small"
              variant={mode === "mask" ? "muted" : "transparent"}
              aria-pressed={mode === "mask"}
              onClick={() => setMode("mask")}
            >
              Mask
            </Button>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 rounded-control bg-well px-2.5 py-2">
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Stroke color">
            {mode === "mask" ? (
              <Text variant="small" color="secondary">Mask paint highlights target areas</Text>
            ) : (
              ANNOTATION_SWATCHES.map((swatch) => {
                const selected = color === swatch.hex;
                return (
                  <button
                    key={swatch.id}
                    type="button"
                    className="image-annotation-swatch"
                    data-swatch-contrast={swatch.id === "white" || swatch.id === "amber" ? "dark" : "light"}
                    style={{ backgroundColor: swatch.hex }}
                    aria-label={`Color ${swatch.label}`}
                    aria-pressed={selected}
                    onClick={() => setColor(swatch.hex)}
                  >
                    {selected ? <Check aria-hidden="true" className="size-3" /> : null}
                  </button>
                );
              })
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <div className="flex items-center gap-1" role="group" aria-label="Stroke width">
              {ANNOTATION_STROKE_WIDTHS.map((width) => (
                <Button
                  key={width}
                  size="small"
                  variant={strokeWidth === width ? "muted" : "transparent"}
                  aria-label={`Stroke width ${width}px`}
                  aria-pressed={strokeWidth === width}
                  onClick={() => setStrokeWidth(width)}
                >
                  {width}px
                </Button>
              ))}
            </div>
            <Button
              size="small"
              variant="transparent"
              disabled={strokes.length === 0}
              onClick={() => setStrokes((current) => current.slice(0, -1))}
            >
              <Undo2 aria-hidden="true" className="size-3.5" />
              Undo stroke
            </Button>
            <Button
              size="small"
              variant="transparent"
              disabled={strokes.length === 0 && pendingText === null}
              onClick={() => {
                setStrokes([]);
                setDraftStroke(null);
                setPendingText(null);
              }}
            >
              <Eraser aria-hidden="true" className="size-3.5" />
              Clear
            </Button>
          </div>
        </div>

        {pendingText ? (
          <div className="flex items-center gap-1.5">
            <Input
              ref={textInputRef}
              aria-label="Annotation text label"
              placeholder="Type label and press Enter…"
              value={pendingText.value}
              maxLength={200}
              onChange={(event) => setPendingText((current) => (current ? { ...current, value: event.target.value } : null))}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  commitPendingText();
                } else if (event.key === "Escape") {
                  event.preventDefault();
                  event.stopPropagation();
                  setPendingText(null);
                }
              }}
            />
            <Button size="small" variant="muted" onClick={commitPendingText}>
              Place
            </Button>
            <Button size="small" variant="transparent" onClick={() => setPendingText(null)}>
              Cancel
            </Button>
          </div>
        ) : null}

        <div className="image-annotation-canvas-wrap">
          <canvas
            ref={canvasRef}
            width={canvasSize.width}
            height={canvasSize.height}
            aria-label="Annotation drawing canvas"
            className="image-annotation-canvas"
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              const point = toCanvasPoint(event);
              if (!point) return;
              if (tool === "text") {
                commitPendingText();
                setPendingText({ at: point, value: "" });
                return;
              }
              drawingRef.current = true;
              event.currentTarget.setPointerCapture?.(event.pointerId);
              if (tool === "brush") {
                setDraftStroke({ kind: "brush", color, width: strokeWidth, points: [point] });
              } else if (tool === "arrow") {
                setDraftStroke({ kind: "arrow", color, width: strokeWidth, start: point, end: point });
              } else if (tool === "rect") {
                setDraftStroke({ kind: "rect", color, width: strokeWidth, start: point, end: point });
              }
            }}
            onPointerMove={(event) => {
              if (!drawingRef.current) return;
              const point = toCanvasPoint(event);
              if (!point) return;
              setDraftStroke((current) => {
                if (!current) return current;
                if (current.kind === "brush") {
                  return { ...current, points: [...current.points, point] };
                }
                if (current.kind === "arrow" || current.kind === "rect") {
                  return { ...current, end: point };
                }
                return current;
              });
            }}
            onPointerUp={(event) => {
              if (!drawingRef.current) return;
              drawingRef.current = false;
              if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
                event.currentTarget.releasePointerCapture(event.pointerId);
              }
              setDraftStroke((current) => {
                if (current) setStrokes((list) => [...list, current]);
                return null;
              });
            }}
            onPointerCancel={() => {
              drawingRef.current = false;
              setDraftStroke(null);
            }}
          />
        </div>
      </div>
    </Dialog>
  );
}

export interface AnnotationNodeBodyProps {
  mode: AnnotationMode;
  annotatedAssetId?: string;
  annotatedUrl?: string;
  sourceImage: ResolvedInputImage | null;
  onAnnotate(): void;
  onClear?(): void;
}

export function AnnotationNodeBody({
  mode,
  annotatedAssetId,
  annotatedUrl,
  sourceImage,
  onAnnotate,
  onClear,
}: AnnotationNodeBodyProps) {
  const previewUrl = annotatedUrl ?? sourceImage?.url;
  const hasAnnotated = Boolean(annotatedAssetId);
  const hasAnyAsset = hasAnnotated || sourceImage !== null;

  return (
    <div className="image-node-body flex flex-col gap-2">
      <div className="flex items-center justify-between gap-1.5">
        <Badge color={mode === "mask" ? "warning" : "blue"}>
          {mode === "mask" ? "Mask" : "Annotate"}
        </Badge>
        {hasAnnotated ? (
          <Text variant="small" color="secondary" className="text-mini">Saved</Text>
        ) : null}
      </div>

      {previewUrl ? (
        <img
          className="image-node-media"
          src={previewUrl}
          alt={hasAnnotated ? "Annotated image" : "Source image"}
          draggable={false}
        />
      ) : hasAnyAsset ? (
        <div
          className="image-node-fill-slot image-gallery-placeholder flex items-center justify-center p-3 text-center"
          role="img"
          aria-label="Annotation image, loading"
        >
          <Text variant="small" color="secondary">Loading image…</Text>
        </div>
      ) : (
        <div className="image-node-fill-slot flex items-center">
          <Text variant="small" color="secondary">
            Connect a source image or sketch an annotation.
          </Text>
        </div>
      )}

      <div className="flex shrink-0 items-center gap-1.5">
        <Button size="small" variant="muted" className="nodrag min-w-0 flex-1" onClick={onAnnotate}>
          Annotate…
        </Button>
        {hasAnnotated && onClear ? (
          <Button size="small" variant="transparent" className="nodrag shrink-0" onClick={onClear}>
            Clear
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function AnnotationNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const [dialogOpen, setDialogOpen] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const node = data.node;
  if (node.type !== "annotation") return null;

  const title = node.title ?? node.data.label ?? "Annotation";
  const mode: AnnotationMode = node.data.mode ?? "annotate";
  const annotatedAssetId = node.data.annotatedAssetId;
  const annotatedUrl = annotatedAssetId ? ownValue(run.assetUrls, annotatedAssetId) : undefined;
  const sourceImage = run.inputImageFor(id, "source");

  const handleSave = async (payload: { pngBytes: Uint8Array; strokesJson: string; mode: AnnotationMode }) => {
    setSaving(true);
    try {
      const imported = await actions.importAnnotationBytes(payload.pngBytes, `${title.toLowerCase().replace(/\s+/gu, "-") || "annotation"}.png`);
      if (!imported) return;
      actions.apply({
        type: "set-annotation",
        nodeId: id,
        annotatedAssetId: imported.assetId,
        strokesJson: payload.strokesJson,
        mode: payload.mode,
      });
      setDialogOpen(false);
      toast("Saved annotation");
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Could not save annotation.");
    } finally {
      setSaving(false);
    }
  };

  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      nodeType="annotation"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle={node.data.label ?? "Annotation"}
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
        <AnnotationNodeBody
          mode={mode}
          annotatedAssetId={annotatedAssetId}
          annotatedUrl={annotatedUrl}
          sourceImage={sourceImage}
          onAnnotate={() => setDialogOpen(true)}
          onClear={
            annotatedAssetId
              ? () => actions.apply({ type: "set-annotation", nodeId: id, clearAsset: true })
              : undefined
          }
        />
      </CanvasNodeChrome>
      <NodePorts type="annotation" />
      <AnnotationEditorDialog
        open={dialogOpen}
        onOpenChange={setDialogOpen}
        sourceAssetId={sourceImage?.assetId ?? annotatedAssetId}
        sourceUrl={sourceImage?.url ?? annotatedUrl}
        initialMode={mode}
        initialStrokesJson={node.data.strokesJson}
        saving={saving}
        onSave={handleSave}
      />
    </ImageNodeFrame>
  );
}

export const AnnotationNode = React.memo(AnnotationNodeComponent, areFlowNodePropsEqual);
