import { NodeResizer } from "@xyflow/react";
import { Trash2 } from "lucide-react";
import * as React from "react";
import { Button, Input } from "../../components/ui";
import {
  IMAGE_WORKFLOW_LIMITS,
  type ImageNodeType,
  type WorkflowNodeDimensions,
  type WorkflowPosition,
} from "../../shared/images/schema";
import { IMAGE_NODE_WIDTH, MIN_NODE_DIMENSIONS } from "../node-dimensions-core";

/**
 * The box React Flow lays out and attaches edges to. A node with stored dimensions renders at
 * exactly that size (the same width and height the flow adapter hands React Flow); any other node
 * takes the shared width and its content's height, which React Flow measures.
 *
 * When `selected`, `nodeType`, and `onResize` are provided, renders subtle `<NodeResizer>` handles
 * that commit one undoable `resize-node` op on `onResizeEnd`.
 */
export function ImageNodeFrame({
  dimensions,
  defaultWidth = IMAGE_NODE_WIDTH,
  nodeType,
  selected = false,
  onResize,
  children,
}: React.PropsWithChildren<{
  dimensions?: WorkflowNodeDimensions;
  defaultWidth?: number;
  nodeType?: ImageNodeType;
  selected?: boolean;
  onResize?(dimensions: WorkflowNodeDimensions, position: WorkflowPosition): void;
}>) {
  const minDims = nodeType ? MIN_NODE_DIMENSIONS[nodeType] : undefined;
  const maxSize = nodeType === "group" ? IMAGE_WORKFLOW_LIMITS.maxGroupSize : IMAGE_WORKFLOW_LIMITS.maxNodeSize;
  return (
    <div
      className="image-node"
      data-sized={dimensions ? "true" : undefined}
      style={dimensions ? { width: dimensions.width, height: dimensions.height } : { width: defaultWidth }}
    >
      {selected && nodeType && onResize && minDims ? (
        <NodeResizer
          isVisible={selected}
          minWidth={minDims.width}
          minHeight={minDims.height}
          maxWidth={maxSize}
          maxHeight={maxSize}
          lineClassName="image-node-resizer-line"
          handleClassName="image-node-resizer-handle"
          onResizeEnd={(_event, params) => {
            onResize(
              { width: params.width, height: params.height },
              { x: params.x, y: params.y },
            );
          }}
        />
      ) : null}
      {children}
    </div>
  );
}

/**
 * Reusable inline node title editor for `CanvasNodeChrome`'s `titleSlot`.
 * Single-click-and-drag stays free on the title text so dragging nodes by their header works
 * naturally; double-clicking or choosing "Rename node…" from the context menu switches to an
 * inline input with `nodrag nopan` so typing never drags or pans the canvas.
 */
export function EditableNodeTitle({
  title,
  defaultTitle,
  editing,
  onEditingChange,
  onCommit,
}: {
  title: string;
  defaultTitle: string;
  editing: boolean;
  onEditingChange(next: boolean): void;
  onCommit(nextTitle: string): void;
}) {
  const [draft, setDraft] = React.useState(title);
  const inputRef = React.useRef<HTMLInputElement>(null);
  const cancelledRef = React.useRef(false);

  React.useEffect(() => {
    if (!editing) {
      setDraft(title);
      cancelledRef.current = false;
    }
  }, [title, editing]);

  React.useEffect(() => {
    if (editing) {
      setDraft(title);
      cancelledRef.current = false;
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editing, title]);

  const commit = () => {
    if (cancelledRef.current) {
      cancelledRef.current = false;
      return;
    }
    onEditingChange(false);
    const trimmed = draft.trim();
    if (trimmed === "") {
      if (title !== defaultTitle) onCommit("");
      else setDraft(title);
      return;
    }
    if (trimmed !== title) {
      onCommit(trimmed === defaultTitle ? "" : trimmed);
    } else {
      setDraft(title);
    }
  };

  if (editing) {
    return (
      <Input
        ref={inputRef}
        aria-label="Node title"
        placeholder={defaultTitle}
        maxLength={IMAGE_WORKFLOW_LIMITS.maxTitleLength}
        className="nodrag nopan h-6 min-w-0 flex-1 px-1.5 text-small"
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onPointerDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            event.stopPropagation();
            commit();
          } else if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            cancelledRef.current = true;
            setDraft(title);
            onEditingChange(false);
          }
        }}
      />
    );
  }

  return (
    <span
      className="image-node-title min-w-0 flex-1 truncate text-strong text-primary"
      title="Double-click to rename"
      onDoubleClick={(event) => {
        event.stopPropagation();
        onEditingChange(true);
      }}
    >
      {title}
    </span>
  );
}

/** Compact delete control shown in a selected node's header for pointer-only removal. */
export function NodeDeleteButton({ title, onDelete }: { title: string; onDelete(): void }) {
  return (
    <Button
      size="small"
      variant="transparent"
      iconOnly
      className="nodrag"
      aria-label={`Delete ${title}`}
      title="Delete node"
      onClick={(event) => {
        event.stopPropagation();
        onDelete();
      }}
    >
      <Trash2 aria-hidden="true" />
    </Button>
  );
}
