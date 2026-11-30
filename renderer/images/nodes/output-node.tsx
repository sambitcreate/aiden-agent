import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import {
  Badge,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
  Text,
} from "../../components/ui";
import { CanvasNodeChrome } from "../../canvas";
import type { OutputRef } from "../../shared/images/run-types";
import {
  areFlowNodePropsEqual,
  useWorkflowEditorActions,
  useWorkflowEditorRun,
  useWorkflowEditorUi,
} from "../editor-context";
import type { WorkflowFlowNode } from "../flow-adapter-core";
import { STALE_LABEL, ownValue } from "../run-view-core";
import { dispatchSendImageToChat } from "../viewer/use-image-actions";
import { EditableNodeTitle, ImageNodeFrame, NodeDeleteButton } from "./node-frame";
import { NodePorts } from "./node-ports";
import { openContextMenuFromKeyboard } from "../../lib/keyboard-context-menu";

const GALLERY_LIMIT = 4;

/** What a thumbnail can do: open the viewer, and the right-click actions on its image. */
export interface OutputImageActions {
  open(index: number): void;
  saveAs(assetId: string): void;
  copy(assetId: string): void;
  reveal(assetId: string): void;
  sendToChat?(assetId: string): void;
  deleteImage?(assetId: string): void;
  revealLabel: string;
}

function Thumbnail({ image, index, url, name, more, actions }: { image: OutputRef; index: number; url?: string; name: string; more: number; actions?: OutputImageActions }) {
  const media = url ? (
    <img src={url} alt={more > 0 ? "" : name} width={image.width} height={image.height} draggable={false} />
  ) : (
    <div className="image-gallery-placeholder" role="img" aria-label={`${name}, loading`} />
  );
  if (!actions) return media;
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild onKeyDown={openContextMenuFromKeyboard}>
        <button
          type="button"
          className="image-thumb nodrag"
          aria-label={more > 0 ? `${name} and ${more} more` : undefined}
          onClick={() => actions.open(index)}
          onContextMenu={(event) => event.stopPropagation()}
        >
          {media}
          {more > 0 ? <span className="image-thumb-more" aria-hidden="true">+{more}</span> : null}
        </button>
      </ContextMenuTrigger>
      <ContextMenuContent>
        <ContextMenuItem onSelect={() => actions.saveAs(image.assetId)}>Save…</ContextMenuItem>
        <ContextMenuItem onSelect={() => actions.copy(image.assetId)}>Copy Image</ContextMenuItem>
        <ContextMenuItem onSelect={() => actions.reveal(image.assetId)}>{actions.revealLabel}</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={() => (actions.sendToChat ?? dispatchSendImageToChat)(image.assetId)}>
          Send to Chat
        </ContextMenuItem>
        {actions.deleteImage ? (
          <>
            <ContextMenuSeparator />
            <ContextMenuItem color="status-red" onSelect={() => actions.deleteImage!(image.assetId)}>
              Delete Image
            </ContextMenuItem>
          </>
        ) : null}
      </ContextMenuContent>
    </ContextMenu>
  );
}

export function OutputNodeBody({
  images,
  urls,
  stale = false,
  actions,
}: {
  images: readonly OutputRef[];
  urls: Readonly<Record<string, string>>;
  stale?: boolean;
  actions?: OutputImageActions;
}) {
  if (images.length === 0) {
    return (
      <div className="image-node-body flex flex-col justify-center">
        <Text variant="small" color="secondary">Run the workflow to see images here.</Text>
      </div>
    );
  }
  const shown = images.slice(0, GALLERY_LIMIT);
  const hidden = images.length - shown.length;
  return (
    <div className="image-node-body flex flex-col gap-2">
      {stale ? <Badge color="warning" className="shrink-0 self-start">{STALE_LABEL}</Badge> : null}
      <div className="image-gallery image-node-fill-grid" role="list" aria-label="Generated images">
        {shown.map((image, index) => (
          <div role="listitem" key={`${image.assetId}:${index}`}>
            <Thumbnail
              image={image}
              index={index}
              url={ownValue(urls, image.assetId)}
              name={`Generated image ${index + 1}`}
              more={index === shown.length - 1 ? hidden : 0}
              actions={actions}
            />
          </div>
        ))}
      </div>
    </div>
  );
}

function OutputNodeComponent({ id, data, selected }: NodeProps<WorkflowFlowNode>) {
  const actions = useWorkflowEditorActions();
  const run = useWorkflowEditorRun();
  const ui = useWorkflowEditorUi();
  const node = data.node;
  const { openImage, imageActions } = actions;
  const outputActions = React.useMemo(
    () => ({ ...imageActions, open: (index: number) => openImage(id, index) }),
    [imageActions, openImage, id],
  );
  if (node.type !== "output") return null;
  const title = node.title ?? node.data.label ?? "Output";
  return (
    <ImageNodeFrame
      dimensions={node.dimensions}
      nodeType="output"
      selected={selected}
      onResize={(dimensions, position) => actions.apply({ type: "resize-node", nodeId: id, dimensions, position })}
    >
      <CanvasNodeChrome
        title={title}
        titleSlot={
          <EditableNodeTitle
            title={title}
            defaultTitle={node.data.label ?? "Output"}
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
        <OutputNodeBody
          images={run.outputsFor(id)}
          urls={run.assetUrls}
          stale={run.stale.has(id)}
          actions={outputActions}
        />
      </CanvasNodeChrome>
      <NodePorts type="output" />
    </ImageNodeFrame>
  );
}

export const OutputNode = React.memo(OutputNodeComponent, areFlowNodePropsEqual);
