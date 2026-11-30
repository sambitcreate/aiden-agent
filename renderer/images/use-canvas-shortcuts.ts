import type { Edge, ReactFlowInstance } from "@xyflow/react";
import * as React from "react";
import type { CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import type { ImageNodeType, WorkflowDocV1, WorkflowNodeDimensions, WorkflowPosition } from "../shared/images/schema";
import type { WorkflowFlowNode } from "./flow-adapter-core";
import {
  PASTE_STEP_OFFSET,
  extractGraphFragment,
  fragmentOffsetToPosition,
  instantiateGraphFragment,
  resolveEditorCanvasKey,
  resolveNudgeDelta,
  type GraphFragment,
} from "./graph-fragment-core";
import { QUICK_ADD_NODE_SHORTCUTS } from "./quick-add-menu";
import type { EditorOp } from "./workflow-session-core";

const QUICK_ADD_BY_CODE = new Map<string, ImageNodeType>(
  (Object.entries(QUICK_ADD_NODE_SHORTCUTS) as [ImageNodeType, { key: string; code: string }][]).map(
    ([type, shortcut]) => [shortcut.code, type],
  ),
);

const QUICK_ADD_BY_KEY = new Map<string, ImageNodeType>(
  (Object.entries(QUICK_ADD_NODE_SHORTCUTS) as [ImageNodeType, { key: string; code: string }][]).map(
    ([type, shortcut]) => [shortcut.key, type],
  ),
);

export function isEditableElement(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))
  );
}

export function imageFilesFromList(files: FileList | null | undefined): File[] {
  if (!files) return [];
  return Array.from(files).filter(
    (file) => file.type.startsWith("image/") || /\.(?:png|jpe?g|webp)$/iu.test(file.name),
  );
}

export function imageFilesFromClipboard(clipboardData: DataTransfer | null | undefined): File[] {
  if (!clipboardData) return [];
  const fromItems: File[] = [];
  for (const item of Array.from(clipboardData.items ?? [])) {
    if (item.kind === "file" && item.type.startsWith("image/")) {
      const file = item.getAsFile();
      if (file) fromItems.push(file);
    }
  }
  if (fromItems.length > 0) return fromItems;
  return imageFilesFromList(clipboardData.files);
}

/**
 * Resolves `Cmd/Ctrl+Enter` to run the workflow from anywhere in the editor
 * (including while editing a prompt textarea), respecting disabled/composing/repeat guards.
 */
export function resolveRunWorkflowKey(
  event: CanvasKeyEvent,
  context: { disabled?: boolean },
): boolean {
  if (context.disabled || event.isComposing || event.repeat || event.altKey || event.shiftKey) {
    return false;
  }
  const primary = event.metaKey || event.ctrlKey;
  if (!primary) return false;
  return event.key === "Enter" || event.code === "Enter";
}

/**
 * Resolves `Shift+<letter>` quick-add node shortcuts when the canvas is focused outside editable inputs.
 */
export function resolveQuickAddNodeKey(
  event: CanvasKeyEvent,
  context: { editable: boolean; disabled?: boolean },
): ImageNodeType | null {
  if (
    context.editable ||
    context.disabled ||
    event.isComposing ||
    event.repeat ||
    !event.shiftKey ||
    event.metaKey ||
    event.ctrlKey ||
    event.altKey
  ) {
    return null;
  }
  return QUICK_ADD_BY_CODE.get(event.code) ?? QUICK_ADD_BY_KEY.get(event.key.toLowerCase()) ?? null;
}

export interface CanvasFlowStateRefValue {
  dragging: Map<string, WorkflowPosition>;
  selected: Set<string>;
  measured: Map<string, { width: number; height: number }>;
  resizing: Map<string, WorkflowNodeDimensions>;
}

export interface UseCanvasShortcutsOptions {
  docRef: React.RefObject<WorkflowDocV1 | null>;
  flowStateRef: React.RefObject<CanvasFlowStateRefValue>;
  flowInstanceRef: React.RefObject<ReactFlowInstance<WorkflowFlowNode, Edge> | null>;
  canvasPaneRef: React.RefObject<HTMLDivElement | null>;
  viewerOpenRef: React.RefObject<boolean>;
  runBlockedRef: React.RefObject<boolean>;
  apply(op: EditorOp): void;
  undo(): void;
  redo(): void;
  addNode(type: ImageNodeType, pane?: { width: number; height: number }, position?: WorkflowPosition): string | undefined;
  importImageFileAsNode(
    file: File,
    placement?: { pane?: { width: number; height: number }; position?: WorkflowPosition },
    cascadeIndex?: number,
  ): Promise<void>;
  selectIds(ids: Iterable<string>): void;
  onRunAll(): void;
}

export function useCanvasShortcuts({
  docRef,
  flowStateRef,
  flowInstanceRef,
  canvasPaneRef,
  viewerOpenRef,
  runBlockedRef,
  apply,
  undo,
  redo,
  addNode,
  importImageFileAsNode,
  selectIds,
  onRunAll,
}: UseCanvasShortcutsOptions) {
  const copiedFragment = React.useRef<GraphFragment | null>(null);
  const pasteCount = React.useRef(1);
  const onRunAllRef = React.useRef(onRunAll);
  onRunAllRef.current = onRunAll;

  const copySelected = React.useCallback(() => {
    const currentDoc = docRef.current;
    if (!currentDoc) return false;
    const fragment = extractGraphFragment(currentDoc, flowStateRef.current.selected);
    if (!fragment) return false;
    copiedFragment.current = fragment;
    pasteCount.current = 1;
    return true;
  }, [docRef, flowStateRef]);

  const pasteCopiedAt = React.useCallback(
    (position?: WorkflowPosition) => {
      const fragment = copiedFragment.current;
      if (!fragment) return false;
      const offset = position
        ? fragmentOffsetToPosition(fragment, position)
        : (() => {
            const step = pasteCount.current++;
            return { x: PASTE_STEP_OFFSET.x * step, y: PASTE_STEP_OFFSET.y * step };
          })();
      const materialized = instantiateGraphFragment(fragment, {
        offset,
        nextId: () => crypto.randomUUID(),
      });
      apply({ type: "add-fragment", nodes: materialized.nodes, edges: materialized.edges });
      selectIds(materialized.nodes.map((node) => node.id));
      return true;
    },
    [apply, selectIds],
  );

  const pasteCopied = React.useCallback(() => pasteCopiedAt(), [pasteCopiedAt]);

  const duplicateSelected = React.useCallback(() => {
    const currentDoc = docRef.current;
    if (!currentDoc) return false;
    const fragment = extractGraphFragment(currentDoc, flowStateRef.current.selected);
    if (!fragment) return false;
    const materialized = instantiateGraphFragment(fragment, {
      offset: PASTE_STEP_OFFSET,
      nextId: () => crypto.randomUUID(),
    });
    apply({ type: "add-fragment", nodes: materialized.nodes, edges: materialized.edges });
    selectIds(materialized.nodes.map((node) => node.id));
    return true;
  }, [apply, docRef, flowStateRef, selectIds]);

  const selectAllNodes = React.useCallback(() => {
    const currentDoc = docRef.current;
    if (!currentDoc || currentDoc.nodes.length === 0) return false;
    selectIds(currentDoc.nodes.map((node) => node.id));
    return true;
  }, [docRef, selectIds]);

  const measuredRecord = React.useCallback((): Record<string, { width: number; height: number }> => {
    const record: Record<string, { width: number; height: number }> = {};
    for (const [id, size] of flowStateRef.current.measured) record[id] = size;
    return record;
  }, [flowStateRef]);

  const groupSelected = React.useCallback(() => {
    const currentDoc = docRef.current;
    if (!currentDoc) return false;
    const groupable = currentDoc.nodes
      .filter((node) => flowStateRef.current.selected.has(node.id) && node.type !== "group")
      .map((node) => node.id);
    if (groupable.length === 0) return false;
    const groupId = crypto.randomUUID();
    apply({ type: "group-nodes", groupId, nodeIds: groupable, measured: measuredRecord() });
    selectIds([groupId]);
    return true;
  }, [apply, docRef, flowStateRef, measuredRecord, selectIds]);

  const autoArrange = React.useCallback(() => {
    const currentDoc = docRef.current;
    if (!currentDoc || currentDoc.nodes.length === 0) return;
    apply({ type: "auto-arrange", measured: measuredRecord() });
    requestAnimationFrame(() => {
      void flowInstanceRef.current?.fitView({ duration: 0, padding: 0.2 });
    });
  }, [apply, docRef, flowInstanceRef, measuredRecord]);

  const spawnNodeAtCenter = React.useCallback(
    (type: ImageNodeType) => {
      const rect = canvasPaneRef.current?.getBoundingClientRect();
      const createdId = addNode(type, rect ? { width: rect.width, height: rect.height } : undefined);
      if (createdId) selectIds([createdId]);
    },
    [addNode, canvasPaneRef, selectIds],
  );

  // Unified clipboard paste: image bytes create an Image Input node; otherwise paste copied nodes.
  React.useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      if (event.defaultPrevented || viewerOpenRef.current || !docRef.current) return;
      if (isEditableElement(event.target) || isEditableElement(document.activeElement)) return;
      const images = imageFilesFromClipboard(event.clipboardData);
      if (images.length > 0) {
        event.preventDefault();
        const rect = canvasPaneRef.current?.getBoundingClientRect();
        const pane = { width: rect?.width ?? 0, height: rect?.height ?? 0 };
        images.forEach((file, index) => {
          void importImageFileAsNode(file, { pane }, index);
        });
        return;
      }
      if (copiedFragment.current) {
        event.preventDefault();
        pasteCopied();
      }
    };
    document.addEventListener("paste", onPaste);
    return () => document.removeEventListener("paste", onPaste);
  }, [canvasPaneRef, docRef, importImageFileAsNode, pasteCopied, viewerOpenRef]);

  // Cmd/Ctrl+Enter runs the workflow from anywhere in the editor (including prompt textareas),
  // while respecting modal dialogs, open viewer, and active-run state.
  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || !docRef.current) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (target?.closest('[role="dialog"], [role="alertdialog"]')) return;
      const keyEvent: CanvasKeyEvent = {
        key: event.key,
        code: event.code,
        metaKey: event.metaKey,
        ctrlKey: event.ctrlKey,
        altKey: event.altKey,
        shiftKey: event.shiftKey,
        repeat: event.repeat,
        isComposing: event.isComposing,
      };
      if (!resolveRunWorkflowKey(keyEvent, { disabled: viewerOpenRef.current || runBlockedRef.current })) {
        return;
      }
      event.preventDefault();
      onRunAllRef.current();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [docRef, runBlockedRef, viewerOpenRef]);

  const resolveCanvasKey = React.useCallback(
    (key: CanvasKeyEvent, keyContext: { editable: boolean }): boolean => {
      const disabled = viewerOpenRef.current;
      if (resolveRunWorkflowKey(key, { disabled: disabled || runBlockedRef.current })) {
        onRunAllRef.current();
        return true;
      }
      const command = resolveEditorCanvasKey(key, { editable: keyContext.editable, disabled });
      if (command === "undo") {
        undo();
        return true;
      }
      if (command === "redo") {
        redo();
        return true;
      }
      if (command === "copy") {
        return copySelected();
      }
      if (command === "duplicate") {
        return duplicateSelected();
      }
      if (command === "select-all") {
        return selectAllNodes();
      }
      const quickAddType = resolveQuickAddNodeKey(key, { editable: keyContext.editable, disabled });
      if (quickAddType) {
        spawnNodeAtCenter(quickAddType);
        return true;
      }
      const nudge = resolveNudgeDelta(key, { editable: keyContext.editable, disabled });
      if (nudge) {
        const currentDoc = docRef.current;
        const selectedNodeIds = currentDoc
          ? currentDoc.nodes.filter((node) => flowStateRef.current.selected.has(node.id)).map((node) => node.id)
          : [];
        if (selectedNodeIds.length > 0) {
          apply({ type: "nudge-nodes", nodeIds: selectedNodeIds, dx: nudge.dx, dy: nudge.dy });
          return true;
        }
      }
      return false;
    },
    [apply, copySelected, docRef, duplicateSelected, flowStateRef, redo, runBlockedRef, selectAllNodes, spawnNodeAtCenter, undo, viewerOpenRef],
  );

  return {
    copiedFragment,
    copySelected,
    pasteCopied,
    pasteCopiedAt,
    duplicateSelected,
    selectAllNodes,
    groupSelected,
    autoArrange,
    spawnNodeAtCenter,
    resolveCanvasKey,
  };
}
