import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import { Button, Text } from "../../components/ui";
import { CanvasNodeChrome } from "../../canvas";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { ownValue } from "../run-view-core";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";

function firstImageFile(files: FileList | null | undefined): File | null {
  if (!files) return null;
  for (const file of Array.from(files)) {
    if (file.type.startsWith("image/") || /\.(?:png|jpe?g|webp)$/iu.test(file.name)) return file;
  }
  return null;
}

export function ImageInputNodeBody({
  hasAsset = false,
  url,
  label,
  onChoose,
  onClear,
}: {
  hasAsset?: boolean;
  url?: string;
  label: string;
  onChoose(): void;
  onClear?(): void;
}) {
  const occupied = hasAsset || Boolean(url);
  return (
    <div className="image-node-body flex flex-col gap-2">
      {url ? (
        <img className="image-node-media" src={url} alt={label} draggable={false} />
      ) : hasAsset ? (
        <div
          className="image-node-fill-slot image-gallery-placeholder flex items-center justify-center p-3 text-center"
          role="img"
          aria-label={`${label}, loading`}
        >
          <Text variant="small" color="secondary">Loading image…</Text>
        </div>
      ) : (
        <div className="image-node-fill-slot flex items-center">
          <Text variant="small" color="secondary">No image chosen</Text>
        </div>
      )}
      <div className="flex shrink-0 items-center gap-1.5">
        <Button size="small" variant="muted" className="nodrag min-w-0 flex-1" onClick={onChoose}>
          {occupied ? "Replace Image…" : "Choose Image…"}
        </Button>
        {occupied && onClear ? (
          <Button size="small" variant="transparent" className="nodrag shrink-0" onClick={onClear}>
            Clear
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function ImageInputNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const [dropActive, setDropActive] = React.useState(false);
  const node = data.node;
  if (node.type !== "image-input") return null;
  const title = node.title ?? "Image Input";
  const label = node.data.label ?? "Reference image";
  const hasAsset = Boolean(node.data.assetId);
  const url = node.data.assetId ? ownValue(run.assetUrls, node.data.assetId) : undefined;
  return (
    <div
      className="h-full w-full"
      data-drop-active={dropActive ? "true" : undefined}
      onDragOver={(event) => {
        if (!Array.from(event.dataTransfer.types).includes("Files")) return;
        event.preventDefault();
        event.stopPropagation();
        event.dataTransfer.dropEffect = "copy";
        if (!dropActive) setDropActive(true);
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDropActive(false);
      }}
      onDrop={(event) => {
        setDropActive(false);
        const file = firstImageFile(event.dataTransfer.files);
        if (!file) return;
        event.preventDefault();
        event.stopPropagation();
        actions.importImageFile(id, file);
      }}
    >
      <ImageNodeFrame
        dimensions={node.dimensions}
        nodeType="image-input"
        selected={selected}
        onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
      >
        <CanvasNodeChrome
          title={title}
          titleSlot={
            <EditableNodeTitle
              title={title}
              defaultTitle="Image Input"
              editing={ui.renamingNodeId === id}
              onEditingChange={(editing) => actions.requestRenameNode(editing ? id : null)}
              onCommit={(nextTitle) => actions.apply({ type: "rename-node", nodeId: id, title: nextTitle })}
            />
          }
          selected={selected}
          status={dropActive ? "Drop image" : undefined}
          toolbar={
            selected ? (
              <NodeDeleteButton
                title={title}
                onDelete={() => actions.apply({ type: "remove", nodeIds: [id], edgeIds: [] })}
              />
            ) : undefined
          }
        >
          <ImageInputNodeBody
            hasAsset={hasAsset}
            url={url}
            label={label}
            onChoose={() => actions.importImage(id)}
            onClear={hasAsset ? () => actions.apply({ type: "clear-image", nodeId: id }) : undefined}
          />
        </CanvasNodeChrome>
        <NodePorts type="image-input" />
      </ImageNodeFrame>
    </div>
  );
}

export const ImageInputNode = React.memo(ImageInputNodeComponent, areFlowNodePropsEqual);
