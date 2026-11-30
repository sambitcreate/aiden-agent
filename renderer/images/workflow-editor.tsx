import { useNavigate } from "@tanstack/react-router";
import type { Connection, Edge, ReactFlowInstance } from "@xyflow/react";
import { ArrowLeft, ChevronDown, Copy, Download, FolderPlus, ImagePlus, Plus, Redo2, Trash2, Undo2 } from "lucide-react";
import * as React from "react";
import { LiveGuard } from "../components/live-guard";
import {
  AlertDialog,
  Button,
  Callout,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  EmptyState,
  Input,
  Text,
  toast,
} from "../components/ui";
import { StudioCanvas, StudioSurface, type CanvasTool } from "../canvas";
import { createImagesIpc } from "../lib/create-images-ipc";
import { useLayer } from "../lib/layer-stack";
import {
  CREATE_IMAGES_PREF_STORAGE_KEYS,
  readMirroredNavPreset,
  type CanvasNavigationPreset,
} from "../shared/images-preferences";
import type { ExportArchiveResponse, ExportWorkflowFormat } from "../shared/images/ipc-types";
import { IMAGE_NODE_DEFINITIONS } from "../shared/images/ports";
import { pickDefaultImageModel } from "../shared/images/port";
import type { WorkflowNodeDimensions, WorkflowPosition } from "../shared/images/schema";
import { CanvasContextMenu, type CanvasContextMenuTarget } from "./canvas-context-menu";
import { ConsentSheet } from "./consent-sheet";
import { computeMouseWheelViewport, decideCanvasConnection } from "./editor-core";
import {
  WorkflowEditorProviders,
  type WorkflowEditorActionsValue,
  type WorkflowEditorCatalogValue,
  type WorkflowEditorRunValue,
  type WorkflowEditorUiValue,
} from "./editor-context";
import { viewerItemsForOutputs, viewerPosition, viewerTargetAt, type ViewerTarget } from "./gallery-core";
import {
  buildDropNodeFragment,
  compatibleDropNodeOptions,
  compatibleEdgeInsertOptions,
  type DropEdgeOrigin,
  type DropNodeOption,
  type EdgeInsertOption,
} from "./graph-fragment-core";
import { HistoryPanel } from "./history-panel";
import { deletionOp, interpretEdgeChanges, interpretNodeChanges, toFlowEdges, toFlowNodes, type WorkflowFlowNode } from "./flow-adapter-core";
import { LeaveGuard } from "./leave-guard";
import { IMAGE_NODE_WIDTH } from "./node-dimensions-core";
import { MORE_ADDABLE_NODES, NODE_COMPONENTS, PRIMARY_ADDABLE_NODES, createWorkflowNode } from "./nodes/registry";
import {
  QuickAddMenu,
  isEmptyCanvasPaneTarget,
  type QuickAddMenuState,
} from "./quick-add-menu";
import { RunPanel } from "./run-panel";
import { EditorSidePanel, type SidePanelTab } from "./side-panel";
import { useCanvasShortcuts, imageFilesFromList } from "./use-canvas-shortcuts";
import { useGallery } from "./use-gallery";
import { groupAttemptsByNode, issueNotices, outputsForNode, resolveInputImageForPort } from "./run-view-core";
import { useImageRun } from "./use-image-run";
import { useWorkflowController, type SaveState } from "./use-workflow-controller";
import { ImageViewer, type ViewerAction } from "./viewer/image-viewer";
import { useImageActions, useRevealLabel } from "./viewer/use-image-actions";
import { computeDragParentChanges } from "./workflow-session-core";

const SAVE_LABELS: Record<SaveState, string> = {
  saved: "Saved",
  saving: "Saving…",
  unsaved: "Unsaved changes",
  conflict: "Changed elsewhere",
  deleted: "Deleted",
  error: "Not saved",
};

/** What the viewer shows: one Output node's images or the whole history, at one specific entry. */
type ViewerState = { source: { kind: "node"; nodeId: string } | { kind: "history" }; target: ViewerTarget };

interface DropNodeMenuState {
  origin: DropEdgeOrigin;
  options: DropNodeOption[];
  x: number;
  y: number;
  flowPosition: WorkflowPosition;
}

const connectionOf = (connection: Connection | Edge) => ({
  source: connection.source,
  sourcePort: connection.sourceHandle ?? "",
  target: connection.target,
  targetPort: connection.targetHandle ?? "",
});

function pointerCoords(event: MouseEvent | TouchEvent): { clientX: number; clientY: number } | null {
  if ("changedTouches" in event && event.changedTouches.length > 0) {
    const touch = event.changedTouches[0]!;
    return { clientX: touch.clientX, clientY: touch.clientY };
  }
  if ("clientX" in event) {
    return { clientX: event.clientX, clientY: event.clientY };
  }
  return null;
}

function EditableWorkflowTitle({ title, onCommit }: { title: string; onCommit(next: string): void }) {
  const [editing, setEditing] = React.useState(false);
  const [draft, setDraft] = React.useState(title);
  const inputRef = React.useRef<HTMLInputElement>(null);

  React.useEffect(() => {
    if (!editing) setDraft(title);
  }, [title, editing]);

  React.useEffect(() => {
    if (editing) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editing]);

  const commit = () => {
    setEditing(false);
    const trimmed = draft.trim();
    if (trimmed && trimmed !== title) onCommit(trimmed);
    else setDraft(title);
  };

  if (editing) {
    return (
      <Input
        ref={inputRef}
        aria-label="Workflow name"
        maxLength={120}
        className="h-7 max-w-xs"
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            commit();
          } else if (event.key === "Escape") {
            event.preventDefault();
            setDraft(title);
            setEditing(false);
          }
        }}
      />
    );
  }

  return (
    <button
      type="button"
      className="min-w-0 max-w-full truncate rounded-lg px-1.5 py-1 text-left text-strong text-primary transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover motion-reduce:transition-none"
      aria-label={`Workflow name: ${title}. Activate to rename`}
      title="Click to rename workflow"
      onClick={() => {
        setDraft(title);
        setEditing(true);
      }}
    >
      {title}
    </button>
  );
}

export function formatExportToast(response: Extract<ExportArchiveResponse, { ok: true }>): string {
  const count = response.assetCount;
  if (count === 0) return "Exported workflow archive";
  return `Exported workflow archive with ${count} image${count === 1 ? "" : "s"}`;
}

export function WorkflowEditor({ workflowId }: { workflowId: string }) {
  const navigate = useNavigate();
  const controller = useWorkflowController(workflowId);
  const run = useImageRun(workflowId, controller);
  const [tool, setTool] = React.useState<CanvasTool>("select");
  const [minimap, setMinimap] = React.useState(false);
  const [snapToGrid, setSnapToGrid] = React.useState(false);
  const [navPreset, setNavPreset] = React.useState<CanvasNavigationPreset>(() => readMirroredNavPreset());
  const [exporting, setExporting] = React.useState(false);
  const exportingRef = React.useRef(false);
  const [dragging, setDragging] = React.useState<Map<string, WorkflowPosition>>(new Map());
  const [selected, setSelected] = React.useState<Set<string>>(new Set());
  const [measured, setMeasured] = React.useState<Map<string, { width: number; height: number }>>(new Map());
  const [resizing, setResizing] = React.useState<Map<string, WorkflowNodeDimensions>>(new Map());
  const [renamingNodeId, setRenamingNodeId] = React.useState<string | null>(null);
  const [confirmReload, setConfirmReload] = React.useState(false);
  const [pendingDeleteAssetId, setPendingDeleteAssetId] = React.useState<string | null>(null);
  const [deletingAsset, setDeletingAsset] = React.useState(false);
  const deletingAssetRef = React.useRef(false);
  const [sideTab, setSideTab] = React.useState<SidePanelTab>("run");
  const [viewer, setViewer] = React.useState<ViewerState | null>(null);
  const [dropMenu, setDropMenu] = React.useState<DropNodeMenuState | null>(null);
  const [contextMenu, setContextMenu] = React.useState<CanvasContextMenuTarget | null>(null);
  const [quickAddMenu, setQuickAddMenu] = React.useState<QuickAddMenuState | null>(null);
  const [fileDropActive, setFileDropActive] = React.useState(false);
  const gallery = useGallery(workflowId);
  const { refresh: refreshGallery } = gallery;
  const { refreshOutputs } = controller;
  const handleImageDeleted = React.useCallback(() => {
    refreshGallery();
    void refreshOutputs();
  }, [refreshGallery, refreshOutputs]);
  const imageActions = useImageActions({ onSaved: refreshGallery, onDeleted: handleImageDeleted });
  const fallbackRevealLabel = useRevealLabel();
  const canvasPane = React.useRef<HTMLDivElement>(null);
  const dropMenuRef = React.useRef<HTMLDivElement>(null);
  const flowInstance = React.useRef<ReactFlowInstance<WorkflowFlowNode, Edge> | null>(null);
  const connectOrigin = React.useRef<DropEdgeOrigin | null>(null);
  const didConnect = React.useRef(false);
  const reconnectingEdgeId = React.useRef<string | null>(null);
  // React Flow reports edge and node changes back to back in one tick; both read the latest transient state.
  const flowState = React.useRef({ dragging, selected, measured, resizing });
  flowState.current = { dragging, selected, measured, resizing };
  // Run All and Stop share one button so focus stays on it when a run starts or ends.
  const runAction = React.useRef<HTMLButtonElement>(null);
  const restoreRunFocus = React.useRef(false);
  const wasRunning = React.useRef(false);
  const doc = controller.doc;
  const docRef = React.useRef(doc);
  docRef.current = doc;

  // Automatically reveal live progress when a new run begins while viewing History.
  React.useEffect(() => {
    if (run.running && !wasRunning.current) setSideTab("run");
    wasRunning.current = run.running;
  }, [run.running]);

  const runActionDisabled = run.running ? run.stopping : run.busy;
  React.useEffect(() => {
    if (runActionDisabled || !restoreRunFocus.current) return;
    restoreRunFocus.current = false;
    if (document.activeElement === document.body || document.activeElement === null) {
      runAction.current?.focus();
    }
  }, [runActionDisabled]);

  const flowNodes = React.useMemo(
    () => (doc ? toFlowNodes(doc, dragging, selected, measured, resizing) : []),
    [doc, dragging, selected, measured, resizing],
  );
  const flowEdges = React.useMemo(() => (doc ? toFlowEdges(doc, selected) : []), [doc, selected]);
  const attemptsByNode = React.useMemo(
    () => groupAttemptsByNode(run.snapshot?.attempts ?? []),
    [run.snapshot],
  );
  const attempts = React.useMemo(() => {
    const map = new Map<string, NonNullable<typeof run.snapshot>["attempts"][number]>();
    for (const [nodeId, list] of attemptsByNode) {
      if (list.length > 0) map.set(nodeId, list[list.length - 1]!);
    }
    return map;
  }, [attemptsByNode]);
  // Sync canvas navigation preset preference (`aiden.createImages.navPreset`) across Settings changes.
  React.useEffect(() => {
    const syncPreset = () => setNavPreset(readMirroredNavPreset());
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === CREATE_IMAGES_PREF_STORAGE_KEYS.navPreset) syncPreset();
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener("focus", syncPreset);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("focus", syncPreset);
    };
  }, []);

  // Mouse preset: scroll wheel zooms anchored at cursor instead of panning (middle-drag or Hand pans).
  const { setViewport: saveViewport } = controller;
  React.useEffect(() => {
    if (navPreset !== "mouse") return;
    const pane = canvasPane.current;
    if (!pane) return;
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      if (event.target instanceof Element && event.target.closest(".nowheel")) return;
      const instance = flowInstance.current;
      if (!instance) return;
      const rect = pane.getBoundingClientRect();
      event.preventDefault();
      event.stopPropagation();
      const next = computeMouseWheelViewport(instance.getViewport(), event.deltaY, {
        x: event.clientX - rect.left,
        y: event.clientY - rect.top,
      });
      void instance.setViewport(next, { duration: 0 });
      saveViewport(next);
    };
    pane.addEventListener("wheel", onWheel, { capture: true, passive: false });
    return () => pane.removeEventListener("wheel", onWheel, { capture: true });
  }, [navPreset, saveViewport]);

  // Split context slices keep actions/catalogs/UI/run separate so typing in a prompt
  // or dragging a node never invalidates unrelated memoized nodes.
  const {
    apply,
    undo,
    redo,
    addNode,
    models,
    llmModels,
    assetUrls,
    latestOutputs,
    staleNodeIds,
    importImage,
    importImageFile,
    importImageFileAsNode,
    importAnnotationBytes,
  } = controller;
  const { snapshot, prepare, prepareAsync } = run;
  const running = run.running || run.busy;
  const outputsFor = React.useCallback((nodeId: string) => outputsForNode(snapshot, latestOutputs, nodeId), [snapshot, latestOutputs]);

  // Only re-key `inputImageFor` when wires or image-bearing nodes' assets change (not on prompt typing or dragging).
  const imageGraphSignature = React.useMemo(() => {
    if (!doc) return "";
    const edgesSig = doc.edges
      .map((edge) => `${edge.source}:${edge.sourcePort}->${edge.target}:${edge.targetPort}`)
      .join("|");
    const mediaSig = doc.nodes
      .filter((node) => node.type === "image-input" || node.type === "annotation")
      .map((node) =>
        node.type === "image-input"
          ? `${node.id}:${node.data.assetId ?? ""}`
          : `${node.id}:${node.data.annotatedAssetId ?? ""}`,
      )
      .join("|");
    return `${edgesSig}#${mediaSig}`;
  }, [doc]);

  const groupCountsSignature = React.useMemo(() => {
    if (!doc) return "";
    const counts = new Map<string, number>();
    for (const node of doc.nodes) {
      if (node.parentId) counts.set(node.parentId, (counts.get(node.parentId) ?? 0) + 1);
    }
    return [...counts.entries()].map(([groupId, count]) => `${groupId}:${count}`).join("|");
  }, [doc]);

  const inputImageFor = React.useCallback(
    (nodeId: string, portId: string) => {
      void imageGraphSignature;
      const current = docRef.current;
      return current ? resolveInputImageForPort(current, nodeId, portId, outputsFor, assetUrls) : null;
    },
    [imageGraphSignature, outputsFor, assetUrls],
  );
  const groupMemberCount = React.useCallback(
    (groupId: string) => {
      void groupCountsSignature;
      const current = docRef.current;
      return current ? current.nodes.filter((candidate) => candidate.parentId === groupId).length : 0;
    },
    [groupCountsSignature],
  );
  const runFromHere = React.useCallback((nodeId: string) => prepare({ kind: "from-node", nodeId }), [prepare]);
  const runNodeOnly = React.useCallback((nodeId: string) => prepare({ kind: "node-only", nodeId }), [prepare]);
  const runGroup = React.useCallback((groupId: string) => prepare({ kind: "group", groupId }), [prepare]);
  const requestRenameNode = React.useCallback((nodeId: string | null) => setRenamingNodeId(nodeId), []);

  // Keep `openImage` referentially stable so actions context never churns during runs or gallery updates.
  const openImageStateRef = React.useRef({ outputsFor, galleryItems: gallery.items, assetUrls, snapshot });
  openImageStateRef.current = { outputsFor, galleryItems: gallery.items, assetUrls, snapshot };
  const openImage = React.useCallback(
    (nodeId: string, index: number) => {
      const current = openImageStateRef.current;
      const items = viewerItemsForOutputs(current.outputsFor(nodeId), {
        gallery: current.galleryItems,
        workflowId,
        nodeId,
        assetUrls: current.assetUrls,
        attempts: current.snapshot?.attempts ?? [],
        runId: current.snapshot?.run.runId,
        runState: current.snapshot?.run.state,
      });
      const target = viewerTargetAt(items, index);
      if (target) setViewer({ source: { kind: "node", nodeId }, target });
    },
    [workflowId],
  );
  const { saveAs, copy, reveal, sendToChat } = imageActions;
  const revealLabelText = imageActions.revealLabel ?? fallbackRevealLabel;
  const requestDeleteOutputImage = React.useCallback((assetId: string) => {
    setPendingDeleteAssetId(assetId);
  }, []);
  const nodeImageActions = React.useMemo(
    () => ({
      saveAs,
      copy,
      reveal,
      sendToChat,
      deleteImage: requestDeleteOutputImage,
      revealLabel: revealLabelText,
    }),
    [saveAs, copy, reveal, sendToChat, requestDeleteOutputImage, revealLabelText],
  );
  const editorActions = React.useMemo<WorkflowEditorActionsValue>(
    () => ({
      workflowId,
      apply,
      importImage,
      importImageFile,
      importAnnotationBytes,
      runFromHere,
      runGroup,
      requestRenameNode,
      openImage,
      imageActions: nodeImageActions,
    }),
    [
      workflowId,
      apply,
      importImage,
      importImageFile,
      importAnnotationBytes,
      runFromHere,
      runGroup,
      requestRenameNode,
      openImage,
      nodeImageActions,
    ],
  );
  const editorCatalog = React.useMemo<WorkflowEditorCatalogValue>(
    () => ({ models, llmModels }),
    [models, llmModels],
  );
  const editorRun = React.useMemo<WorkflowEditorRunValue>(
    () => ({
      assetUrls,
      attempts,
      attemptsByNode,
      outputsFor,
      inputImageFor,
      groupMemberCount,
      running,
      stale: staleNodeIds,
    }),
    [assetUrls, attempts, attemptsByNode, outputsFor, inputImageFor, groupMemberCount, running, staleNodeIds],
  );
  const editorUi = React.useMemo<WorkflowEditorUiValue>(
    () => ({ renamingNodeId }),
    [renamingNodeId],
  );
  // Resolved on every render, so a gallery refresh fills in details while the viewer is open.
  const viewerItems = React.useMemo(() => {
    if (!viewer) return [];
    if (viewer.source.kind === "history") return gallery.items;
    return viewerItemsForOutputs(outputsFor(viewer.source.nodeId), {
      gallery: gallery.items, workflowId, nodeId: viewer.source.nodeId, assetUrls, attempts: snapshot?.attempts ?? [], runId: snapshot?.run.runId, runState: snapshot?.run.state,
    });
  }, [viewer, gallery.items, outputsFor, workflowId, assetUrls, snapshot]);
  const viewerIndex = viewerPosition(viewerItems, viewer?.target);
  const viewerOpen = viewerIndex !== null;
  const viewerOpenRef = React.useRef(viewerOpen);
  viewerOpenRef.current = viewerOpen;
  const runBlockedRef = React.useRef(running || run.plan !== null);
  runBlockedRef.current = running || run.plan !== null;
  // The viewed image left the list: close, so it does not reopen if the image comes back.
  React.useEffect(() => {
    if (viewer !== null && viewerIndex === null) setViewer(null);
  }, [viewer, viewerIndex]);
  const { addImageInput } = controller;
  const viewerActions = React.useMemo<ViewerAction[]>(
    () => [{
      id: "use-as-input",
      label: "Use as Input",
      icon: <ImagePlus aria-hidden="true" />,
      onSelect: (item) => {
        const pane = canvasPane.current?.getBoundingClientRect();
        addImageInput(item, item.thumbUrl || undefined, { width: pane?.width ?? 0, height: pane?.height ?? 0 });
        setViewer(null);
      },
    }],
    [addImageInput],
  );

  const selectIds = React.useCallback((ids: Iterable<string>) => {
    const next = new Set(ids);
    flowState.current = { ...flowState.current, selected: next };
    setSelected(next);
  }, []);

  const triggerRunAll = React.useCallback(() => {
    void prepareAsync({ kind: "all" }).then((started) => {
      if (started) setSideTab("run");
    });
  }, [prepareAsync]);

  const {
    copiedFragment,
    copySelected,
    pasteCopiedAt,
    duplicateSelected,
    selectAllNodes,
    groupSelected,
    autoArrange,
    resolveCanvasKey,
  } = useCanvasShortcuts({
    docRef,
    flowStateRef: flowState,
    flowInstanceRef: flowInstance,
    canvasPaneRef: canvasPane,
    viewerOpenRef,
    runBlockedRef,
    apply,
    undo,
    redo,
    addNode,
    importImageFileAsNode,
    selectIds,
    onRunAll: triggerRunAll,
  });

  // Register the drop-edge menu on Aiden's layer stack for Escape, focus first item, and dismiss on outside click.
  useLayer(dropMenu !== null, "menu", {
    onEscape: (event) => {
      event.preventDefault();
      setDropMenu(null);
    },
  });

  React.useEffect(() => {
    if (!dropMenu) return;
    const firstItem = dropMenuRef.current?.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)');
    firstItem?.focus();
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target?.closest("[data-drop-node-menu]")) setDropMenu(null);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [dropMenu]);

  const exportWorkflow = React.useCallback(async (format: ExportWorkflowFormat = "archive") => {
    if (exportingRef.current) return;
    exportingRef.current = true;
    setExporting(true);
    try {
      const savedRevision = await controller.flush();
      if (savedRevision === null) {
        toast.error("Save your latest changes before exporting this workflow.");
        return;
      }
      const result = await createImagesIpc.exportArchive({ workflowId, format });
      if (!result.ok) {
        if (result.reason !== "cancelled") {
          toast.error(result.message ?? "Aiden couldn't export that workflow.");
        }
        return;
      }
      const savedId = result.savedId;
      toast(format === "json" ? "Exported workflow JSON" : formatExportToast(result), {
        action: {
          label: revealLabelText,
          onClick: () => void createImagesIpc.imageAction({ op: "reveal-saved", savedId }),
        },
      });
    } catch (failure) {
      toast.error(failure instanceof Error ? failure.message : "Aiden couldn't export that workflow.");
    } finally {
      exportingRef.current = false;
      setExporting(false);
    }
  }, [controller, revealLabelText, workflowId]);

  if (controller.status !== "ready" || !doc) {
    return (
      <StudioSurface
        title="Images"
        leading={
          <Button variant="bar" size="small" iconOnly aria-label="Back to Images" onClick={() => void navigate({ to: "/images" })}>
            <ArrowLeft aria-hidden="true" />
          </Button>
        }
      >
        {controller.status === "error" ? (
          <EmptyState
            role="alert"
            title="This workflow could not be opened"
            description={controller.error ?? undefined}
            action={<Button onClick={() => void navigate({ to: "/images" })}>Back to Images</Button>}
          />
        ) : (
          <EmptyState placement="inline" role="status" title="Opening workflow…" />
        )}
      </StudioSurface>
    );
  }

  const nodeTitles = new Map(doc.nodes.map((node) => [node.id, node.title ?? IMAGE_NODE_DEFINITIONS[node.type].title]));
  const selectedNodeIds = doc.nodes.filter((node) => selected.has(node.id)).map((node) => node.id);
  const selectedGroupableNodeIds = doc.nodes
    .filter((node) => selected.has(node.id) && node.type !== "group")
    .map((node) => node.id);
  const selectedEdgeIds = doc.edges.filter((edge) => selected.has(edge.id)).map((edge) => edge.id);
  const hasSelection = selectedNodeIds.length > 0 || selectedEdgeIds.length > 0;
  const notices = [
    ...(controller.message ? [{ key: "message", text: controller.message }] : []),
    ...issueNotices(run.issues, nodeTitles),
  ];
  const saveError = controller.saveState === "error" ? controller.saveError : null;
  const conflict = controller.saveState === "conflict";
  const deleted = controller.saveState === "deleted";
  const dismissNotices = () => {
    controller.dismissMessage();
    controller.dismissSaveError();
    run.clearIssues();
  };

  const resetTransientCanvasState = () => {
    const emptyDragging = new Map<string, WorkflowPosition>();
    const emptySelected = new Set<string>();
    const emptyMeasured = new Map<string, { width: number; height: number }>();
    const emptyResizing = new Map<string, WorkflowNodeDimensions>();
    flowState.current = { dragging: emptyDragging, selected: emptySelected, measured: emptyMeasured, resizing: emptyResizing };
    setDragging(emptyDragging);
    setSelected(emptySelected);
    setMeasured(emptyMeasured);
    setResizing(emptyResizing);
    setRenamingNodeId(null);
    setDropMenu(null);
    setContextMenu(null);
    setQuickAddMenu(null);
  };

  const deleteSelection = () => {
    if (!hasSelection) return;
    apply({ type: "remove", nodeIds: selectedNodeIds, edgeIds: selectedEdgeIds });
    selectIds([]);
  };

  const insertNodeOnEdge = (edgeId: string, option: EdgeInsertOption, at: WorkflowPosition) => {
    const nodeId = crypto.randomUUID();
    const node = createWorkflowNode(
      option.nodeType,
      nodeId,
      { x: Math.round(at.x - IMAGE_NODE_WIDTH / 2), y: Math.round(at.y - 100) },
      pickDefaultImageModel(models),
    );
    apply({
      type: "split-edge",
      edgeId,
      node,
      incomingEdgeId: crypto.randomUUID(),
      incomingPort: option.incomingPort,
      outgoingEdgeId: crypto.randomUUID(),
      outgoingPort: option.outgoingPort,
    });
    selectIds([nodeId]);
  };

  const contextMenuNode =
    contextMenu?.kind === "node" ? doc.nodes.find((candidate) => candidate.id === contextMenu.nodeId) : undefined;
  const contextMenuEdge =
    contextMenu?.kind === "edge" ? doc.edges.find((candidate) => candidate.id === contextMenu.edgeId) : undefined;
  const paneRect = canvasPane.current?.getBoundingClientRect();
  const paneSize = { width: paneRect?.width ?? 960, height: paneRect?.height ?? 640 };

  const chooseDropMenuOption = (option: DropNodeOption) => {
    if (!dropMenu) return;
    const fragment = buildDropNodeFragment(
      dropMenu.origin,
      option,
      dropMenu.flowPosition,
      pickDefaultImageModel(models),
      () => crypto.randomUUID(),
    );
    apply({ type: "add-fragment", nodes: fragment.nodes, edges: fragment.edges });
    selectIds(fragment.nodes.map((node) => node.id));
    setDropMenu(null);
  };

  return (
    <WorkflowEditorProviders
      actions={editorActions}
      catalog={editorCatalog}
      run={editorRun}
      ui={editorUi}
    >
      <StudioSurface
        title={doc.title}
        leading={
          <Button
            variant="bar"
            size="small"
            iconOnly
            aria-label="Back to Images"
            onClick={() => void navigate({ to: "/images" })}
          >
            <ArrowLeft aria-hidden="true" />
          </Button>
        }
        titleSlot={
          <EditableWorkflowTitle
            title={doc.title}
            onCommit={(next) => controller.apply({ type: "set-title", title: next })}
          />
        }
        actions={
          <>
            <Text variant="small" color="secondary">{SAVE_LABELS[controller.saveState]}</Text>
            <Button variant="transparent" iconOnly aria-label="Undo" disabled={!controller.canUndo} onClick={controller.undo}><Undo2 aria-hidden="true" /></Button>
            <Button variant="transparent" iconOnly aria-label="Redo" disabled={!controller.canRedo} onClick={controller.redo}><Redo2 aria-hidden="true" /></Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="muted" size="small" disabled={exporting}>
                  <Download aria-hidden="true" className="size-3.5" />
                  Export…
                  <ChevronDown aria-hidden="true" className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem onSelect={() => void exportWorkflow("archive")}>
                  Export .aiden-images…
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => void exportWorkflow("json")}>
                  Export .json…
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
            <LiveGuard guard="you">
              <Button
                ref={runAction}
                variant={run.running ? "muted" : "accent"}
                disabled={runActionDisabled}
                onClick={
                  run.running
                    ? () => {
                        restoreRunFocus.current = document.activeElement === runAction.current;
                        run.stop();
                      }
                    : () => {
                        restoreRunFocus.current = document.activeElement === runAction.current;
                        void run.prepareAsync({ kind: "all" }).then((started) => {
                          if (started) setSideTab("run");
                        });
                      }
                }
              >
                {run.running ? (run.stopping ? "Stopping…" : "Stop") : "Run All"}
              </Button>
            </LiveGuard>
          </>
        }
      >
        <div className="flex h-full min-h-0">
          <div
            ref={canvasPane}
            data-nav-preset={navPreset}
            className="relative min-w-0 flex-1"
            onDoubleClick={(event) => {
              if (!isEmptyCanvasPaneTarget(event.target)) return;
              event.preventDefault();
              setContextMenu(null);
              setDropMenu(null);
              setRenamingNodeId(null);
              const rect = canvasPane.current?.getBoundingClientRect();
              const flowPosition = flowInstance.current?.screenToFlowPosition({
                x: event.clientX,
                y: event.clientY,
              }) ?? { x: 160, y: 120 };
              setQuickAddMenu({
                x: event.clientX - (rect?.left ?? 0),
                y: event.clientY - (rect?.top ?? 0),
                flowPosition,
              });
            }}
            onDragOver={(event) => {
              if (!Array.from(event.dataTransfer.types).includes("Files")) return;
              event.preventDefault();
              event.dataTransfer.dropEffect = "copy";
              if (!fileDropActive) setFileDropActive(true);
            }}
            onDragLeave={(event) => {
              if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setFileDropActive(false);
            }}
            onDrop={(event) => {
              setFileDropActive(false);
              const images = imageFilesFromList(event.dataTransfer.files);
              if (images.length === 0) return;
              event.preventDefault();
              const flowPosition = flowInstance.current?.screenToFlowPosition({
                x: event.clientX,
                y: event.clientY,
              });
              const rect = canvasPane.current?.getBoundingClientRect();
              const placement = flowPosition
                ? { position: flowPosition }
                : { pane: { width: rect?.width ?? 0, height: rect?.height ?? 0 } };
              images.forEach((file, index) => {
                void importImageFileAsNode(file, placement, index);
              });
            }}
          >
            <StudioCanvas<WorkflowFlowNode, Edge>
              label="Images canvas"
              nodes={flowNodes}
              edges={flowEdges}
              nodeTypes={NODE_COMPONENTS}
              tool={tool}
              onToolChange={setTool}
              minimap={minimap}
              onMinimapChange={setMinimap}
              snapToGrid={snapToGrid}
              snapGrid={[16, 16]}
              onToggleSnapToGrid={() => setSnapToGrid((current) => !current)}
              onAutoArrange={autoArrange}
              edgesReconnectable
              zoomOnDoubleClick={false}
              onInit={(instance) => {
                flowInstance.current = instance;
              }}
              defaultViewport={controller.viewport ?? doc.viewport ?? { x: 0, y: 0, zoom: 1 }}
              onMoveStart={(event) => {
                // Ignore programmatic viewport moves (e.g. deferred fitView after auto-arrange)
                // so they cannot dismiss a menu the user just opened.
                if (!event) return;
                setContextMenu(null);
                setDropMenu(null);
                setQuickAddMenu(null);
              }}
              onMoveEnd={(_event, viewport) => controller.setViewport(viewport)}
              onPaneClick={() => {
                setContextMenu(null);
                setDropMenu(null);
                setQuickAddMenu(null);
                setRenamingNodeId(null);
              }}
              onPaneContextMenu={(event) => {
                event.preventDefault();
                setDropMenu(null);
                setQuickAddMenu(null);
                setRenamingNodeId(null);
                const rect = canvasPane.current?.getBoundingClientRect();
                const flowPosition = flowInstance.current?.screenToFlowPosition({
                  x: event.clientX,
                  y: event.clientY,
                }) ?? { x: 160, y: 120 };
                setContextMenu({
                  kind: "pane",
                  x: event.clientX - (rect?.left ?? 0),
                  y: event.clientY - (rect?.top ?? 0),
                  flowPosition,
                });
              }}
              onNodeContextMenu={(event, node) => {
                event.preventDefault();
                setDropMenu(null);
                setQuickAddMenu(null);
                setRenamingNodeId(null);
                if (!flowState.current.selected.has(node.id)) {
                  selectIds([node.id]);
                }
                const rect = canvasPane.current?.getBoundingClientRect();
                setContextMenu({
                  kind: "node",
                  x: event.clientX - (rect?.left ?? 0),
                  y: event.clientY - (rect?.top ?? 0),
                  nodeId: node.id,
                });
              }}
              onEdgeContextMenu={(event, edge) => {
                event.preventDefault();
                setDropMenu(null);
                setQuickAddMenu(null);
                setRenamingNodeId(null);
                selectIds([edge.id]);
                const rect = canvasPane.current?.getBoundingClientRect();
                const flowPosition = flowInstance.current?.screenToFlowPosition({
                  x: event.clientX,
                  y: event.clientY,
                }) ?? { x: 240, y: 160 };
                setContextMenu({
                  kind: "edge",
                  x: event.clientX - (rect?.left ?? 0),
                  y: event.clientY - (rect?.top ?? 0),
                  edgeId: edge.id,
                  flowPosition,
                });
              }}
              onNodeDragStop={(_event, draggedNode, allDraggedNodes) => {
                const currentDoc = docRef.current;
                if (!currentDoc) return;
                const draggedList = allDraggedNodes.length > 0 ? allDraggedNodes : [draggedNode];
                const draggedPositions = new Map<string, WorkflowPosition>(
                  draggedList.map((entry) => [entry.id, entry.position]),
                );
                const parentChanges = computeDragParentChanges(
                  currentDoc,
                  draggedPositions,
                  flowState.current.measured,
                );
                for (const change of parentChanges) {
                  controller.apply({
                    type: "set-node-parent",
                    nodeId: change.nodeId,
                    parentId: change.parentId,
                    position: change.position,
                    coalesceWithMove: true,
                  });
                }
              }}
              // React Flow's deletion listener is document-wide; it must not delete nodes behind the viewer.
              deleteKeyCode={viewerOpen ? null : ["Backspace", "Delete"]}
              resolveKey={resolveCanvasKey}
              onNodesChange={(changes) => {
                const result = interpretNodeChanges(changes, flowState.current);
                flowState.current = {
                  dragging: result.dragging,
                  selected: result.selected,
                  measured: result.measured,
                  resizing: result.resizing,
                };
                setDragging(result.dragging);
                setSelected(result.selected);
                setMeasured(result.measured);
                setResizing(result.resizing);
                for (const op of result.ops) controller.apply(op);
              }}
              onEdgesChange={(changes) => {
                const next = interpretEdgeChanges(changes, flowState.current.selected);
                flowState.current = { ...flowState.current, selected: next };
                setSelected(next);
              }}
              onDelete={(deletedElements) => {
                const op = deletionOp(deletedElements);
                if (op) controller.apply(op);
              }}
              isValidConnection={(connection) =>
                decideCanvasConnection(
                  doc,
                  connectionOf(connection),
                  "probe",
                  reconnectingEdgeId.current ? { ignoreEdgeId: reconnectingEdgeId.current } : undefined,
                ).allowed
              }
              onReconnectStart={(_event, edge) => {
                reconnectingEdgeId.current = edge.id;
                setContextMenu(null);
                setDropMenu(null);
                setQuickAddMenu(null);
              }}
              onReconnect={(oldEdge, newConnection) => {
                reconnectingEdgeId.current = null;
                controller.apply({
                  type: "reconnect-edge",
                  edgeId: oldEdge.id,
                  ...connectionOf(newConnection),
                });
              }}
              onReconnectEnd={() => {
                reconnectingEdgeId.current = null;
              }}
              onConnectStart={(_event, params) => {
                didConnect.current = false;
                setDropMenu(null);
                setContextMenu(null);
                setQuickAddMenu(null);
                if (params.nodeId && params.handleId && (params.handleType === "source" || params.handleType === "target")) {
                  connectOrigin.current = {
                    nodeId: params.nodeId,
                    portId: params.handleId,
                    handleType: params.handleType,
                  };
                } else {
                  connectOrigin.current = null;
                }
              }}
              onConnect={(connection) => {
                didConnect.current = true;
                connectOrigin.current = null;
                controller.apply({ type: "connect", edgeId: crypto.randomUUID(), ...connectionOf(connection) });
              }}
              onConnectEnd={(event, connectionState) => {
                const origin = connectOrigin.current;
                const connected = didConnect.current;
                connectOrigin.current = null;
                didConnect.current = false;
                if (connected || !origin || connectionState.isValid) return;
                const originNode = doc.nodes.find((node) => node.id === origin.nodeId);
                if (!originNode) return;
                const options = compatibleDropNodeOptions(originNode.type, origin.portId, origin.handleType);
                if (options.length === 0) return;
                const coords = pointerCoords(event);
                const rect = canvasPane.current?.getBoundingClientRect();
                if (!coords || !rect) return;
                const flowPosition = flowInstance.current?.screenToFlowPosition({
                  x: coords.clientX,
                  y: coords.clientY,
                }) ?? { x: originNode.position.x + 320, y: originNode.position.y };
                const menuWidth = 220;
                const menuHeight = Math.min(240, 44 + options.length * 36);
                const x = Math.max(8, Math.min(rect.width - menuWidth - 8, coords.clientX - rect.left));
                const y = Math.max(8, Math.min(rect.height - menuHeight - 8, coords.clientY - rect.top));
                setDropMenu({ origin, options, x, y, flowPosition });
              }}
              emptyState={<EmptyState placement="inline" title="Add a node to start" description="Add a Prompt, a Generate Image and an Output node, then connect them." />}
            />
            <div className="pointer-events-none absolute inset-x-3 top-3 flex flex-col items-center gap-1.5">
              <div
                role="toolbar"
                aria-label="Add node"
                className="glass-surface pointer-events-auto flex max-w-full flex-wrap items-center justify-center gap-1 rounded-button p-1 shadow-control"
              >
                {PRIMARY_ADDABLE_NODES.map((entry) => (
                  <Button
                    key={entry.type}
                    size="small"
                    variant="transparent"
                    onClick={() => {
                      const rect = canvasPane.current?.getBoundingClientRect();
                      controller.addNode(entry.type, rect ? { width: rect.width, height: rect.height } : undefined);
                    }}
                  >
                    <Plus aria-hidden="true" />
                    {entry.label}
                  </Button>
                ))}
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button size="small" variant="transparent" aria-label="More node types">
                      More
                      <ChevronDown aria-hidden="true" className="size-3.5" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="center">
                    {MORE_ADDABLE_NODES.map((entry) => (
                      <DropdownMenuItem
                        key={entry.type}
                        onSelect={() => {
                          const rect = canvasPane.current?.getBoundingClientRect();
                          controller.addNode(entry.type, rect ? { width: rect.width, height: rect.height } : undefined);
                        }}
                      >
                        <Plus aria-hidden="true" className="size-3.5" />
                        {entry.label}
                      </DropdownMenuItem>
                    ))}
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
              {hasSelection && !dropMenu ? (
                <div
                  role="toolbar"
                  aria-label="Selection actions"
                  className="glass-surface pointer-events-auto flex items-center gap-1 rounded-button p-1 shadow-control"
                >
                  {selectedGroupableNodeIds.length >= 2 ? (
                    <Button size="small" variant="transparent" onClick={groupSelected}>
                      <FolderPlus aria-hidden="true" />
                      Group
                    </Button>
                  ) : null}
                  {selectedNodeIds.length > 0 ? (
                    <Button size="small" variant="transparent" onClick={duplicateSelected}>
                      <Copy aria-hidden="true" />
                      Duplicate
                    </Button>
                  ) : null}
                  <Button size="small" variant="transparent" onClick={deleteSelection}>
                    <Trash2 aria-hidden="true" />
                    Delete
                  </Button>
                </div>
              ) : null}
            </div>
            {fileDropActive ? (
              <div className="pointer-events-none absolute inset-3 flex items-center justify-center rounded-card bg-status-accent-surface">
                <Text variant="strong" className="text-accent-text">Drop image to add Image Input</Text>
              </div>
            ) : null}
            {contextMenu ? (
              <CanvasContextMenu
                target={contextMenu}
                paneSize={paneSize}
                onClose={() => setContextMenu(null)}
                canPaste={copiedFragment.current !== null}
                snapToGrid={snapToGrid}
                hasNodes={doc.nodes.length > 0}
                onAddNode={(type, at) => controller.addNode(type, undefined, at)}
                onPasteAt={(at) => void pasteCopiedAt(at)}
                onSelectAll={() => void selectAllNodes()}
                onAutoArrange={autoArrange}
                onFitView={() => void flowInstance.current?.fitView({ duration: 0, padding: 0.2 })}
                onResetZoom={() => void flowInstance.current?.zoomTo(1, { duration: 0 })}
                onToggleSnapToGrid={() => setSnapToGrid((current) => !current)}
                nodeInfo={
                  contextMenuNode
                    ? {
                        id: contextMenuNode.id,
                        type: contextMenuNode.type,
                        hasParent: Boolean(contextMenuNode.parentId),
                        hasDimensions: Boolean(contextMenuNode.dimensions),
                        edgeCount: doc.edges.filter(
                          (edge) => edge.source === contextMenuNode.id || edge.target === contextMenuNode.id,
                        ).length,
                        canGroupSelected: selectedGroupableNodeIds.length >= 1,
                        running,
                        locked: contextMenuNode.type === "group" && contextMenuNode.data.locked === true,
                      }
                    : undefined
                }
                onRenameNode={(nodeId) => setRenamingNodeId(nodeId)}
                onRunFromHere={runFromHere}
                onRunNodeOnly={runNodeOnly}
                onRunGroup={runGroup}
                onToggleGroupLock={(groupId) => {
                  const target = doc.nodes.find((node) => node.id === groupId);
                  if (target?.type === "group") {
                    apply({ type: "set-group", nodeId: groupId, patch: { locked: !target.data.locked }, coalesce: false });
                  }
                }}
                onDuplicateNode={() => void duplicateSelected()}
                onCopyNode={() => void copySelected()}
                onGroupSelected={() => void groupSelected()}
                onUngroupNode={(groupId) => {
                  apply({ type: "ungroup-nodes", groupId });
                  selectIds([]);
                }}
                onRemoveFromGroup={(nodeId) => apply({ type: "set-node-parent", nodeId, parentId: null })}
                onDisconnectNode={(nodeId) => {
                  const connectedEdgeIds = doc.edges
                    .filter((edge) => edge.source === nodeId || edge.target === nodeId)
                    .map((edge) => edge.id);
                  if (connectedEdgeIds.length > 0) {
                    apply({ type: "remove", nodeIds: [], edgeIds: connectedEdgeIds });
                  }
                }}
                onResetNodeSize={(nodeId) => apply({ type: "reset-node-dimensions", nodeId })}
                onDeleteNode={(nodeId) => {
                  if (selected.has(nodeId) && selectedNodeIds.length > 1) {
                    deleteSelection();
                  } else {
                    apply({ type: "remove", nodeIds: [nodeId], edgeIds: [] });
                    selectIds([]);
                  }
                }}
                edgeInsertOptions={contextMenuEdge ? compatibleEdgeInsertOptions(doc, contextMenuEdge) : []}
                onInsertOnEdge={insertNodeOnEdge}
                onDeleteEdge={(edgeId) => {
                  apply({ type: "remove", nodeIds: [], edgeIds: [edgeId] });
                  selectIds([]);
                }}
              />
            ) : null}
            {quickAddMenu ? (
              <QuickAddMenu
                menu={quickAddMenu}
                paneSize={paneSize}
                onSelect={(type, flowPosition) => {
                  const createdId = addNode(type, undefined, flowPosition);
                  if (createdId) selectIds([createdId]);
                }}
                onClose={() => setQuickAddMenu(null)}
              />
            ) : null}
            {dropMenu ? (
              <div
                ref={dropMenuRef}
                data-drop-node-menu=""
                role="menu"
                aria-label="Add connected node"
                className="absolute z-30 max-h-64 min-w-48 overflow-y-auto rounded-popover bg-popover p-1 shadow-popover"
                style={{ left: dropMenu.x, top: dropMenu.y }}
                onKeyDown={(event) => {
                  if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
                  const items = Array.from(
                    dropMenuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? [],
                  );
                  if (items.length === 0) return;
                  event.preventDefault();
                  event.stopPropagation();
                  const currentIndex = items.indexOf(document.activeElement as HTMLButtonElement);
                  if (event.key === "Home") items[0]?.focus();
                  else if (event.key === "End") items[items.length - 1]?.focus();
                  else if (event.key === "ArrowDown") items[currentIndex < 0 ? 0 : (currentIndex + 1) % items.length]?.focus();
                  else items[currentIndex <= 0 ? items.length - 1 : currentIndex - 1]?.focus();
                }}
              >
                <div className="px-2 py-1 text-mini font-medium text-tertiary">Add connected node</div>
                {dropMenu.options.map((option) => (
                  <button
                    key={`${option.nodeType}:${option.portId}`}
                    type="button"
                    role="menuitem"
                    className="image-menu-item flex min-h-7 w-full cursor-default select-none items-center justify-between gap-3 px-2 py-1 text-left text-regular text-primary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-fill-accent hover:text-fill-accent-foreground hover:**:text-current focus-visible:bg-fill-accent focus-visible:text-fill-accent-foreground focus-visible:**:text-current motion-reduce:transition-none"
                    onClick={() => chooseDropMenuOption(option)}
                  >
                    <span>{option.label}</span>
                    <span className="text-mini text-secondary">{option.portLabel}</span>
                  </button>
                ))}
              </div>
            ) : null}
            {notices.length > 0 || saveError !== null || conflict || deleted ? (
              <div className="pointer-events-none absolute inset-x-14 bottom-16 flex justify-center">
                <Callout role="alert" color="red" className="pointer-events-auto w-full max-w-md">
                  {notices.map((notice) => <Text key={notice.key}>{notice.text}</Text>)}
                  {saveError !== null ? <Text>Aiden could not save your latest changes. {saveError}</Text> : null}
                  {notices.length > 0 || saveError !== null ? (
                    <div className="flex flex-wrap gap-1">
                      {saveError !== null ? <Button size="small" variant="muted" onClick={controller.retrySave}>Retry</Button> : null}
                      <Button size="small" variant="transparent" onClick={dismissNotices}>Dismiss</Button>
                    </div>
                  ) : null}
                  {conflict ? (
                    <>
                      <Text>This workflow changed somewhere else. Keep your version, or discard your changes and reload.</Text>
                      <div className="flex flex-wrap gap-1">
                        <Button size="small" variant="muted" disabled={controller.resolving} onClick={controller.keepMine}>Keep My Version</Button>
                        <Button size="small" variant="transparent" disabled={controller.resolving} onClick={() => setConfirmReload(true)}>Discard and Reload…</Button>
                      </div>
                    </>
                  ) : null}
                  {deleted ? (
                    <>
                      <Text>This workflow was deleted, so your changes cannot be saved.</Text>
                      <Button
                        size="small"
                        variant="muted"
                        className="self-start"
                        onClick={() => {
                          // Nothing is left to save to; leaving drops the edits instead of asking.
                          controller.discard();
                          void navigate({ to: "/images" });
                        }}
                      >
                        Back to Images
                      </Button>
                    </>
                  ) : null}
                </Callout>
              </div>
            ) : null}
          </div>
          <EditorSidePanel
            tab={sideTab}
            onTabChange={setSideTab}
            run={run.displayedSnapshot ? (
              <RunPanel
                snapshot={run.displayedSnapshot}
                runs={run.runs}
                selectedRunId={run.selectedRunId}
                onSelectRun={run.selectRun}
                nodeTitles={nodeTitles}
                busy={run.busy}
                stopping={run.stopping}
                skipUnchanged={run.skipUnchanged}
                onSkipUnchangedChange={run.setSkipUnchanged}
                onStop={run.stop}
                onRetry={(nodeId, kind) => run.prepare({ kind, nodeId })}
              />
            ) : null}
            history={
              <HistoryPanel
                status={gallery.status}
                items={gallery.items}
                saveFolderLabel={gallery.saveFolderLabel}
                onOpen={(index) => {
                  const target = viewerTargetAt(gallery.items, index);
                  if (target) setViewer({ source: { kind: "history" }, target });
                }}
                onSaveAll={imageActions.saveAll}
                onRevealFolder={imageActions.revealFolder}
                onRetry={gallery.refresh}
                onSaveAs={imageActions.saveAs}
                onCopy={imageActions.copy}
                onReveal={imageActions.reveal}
                onSendToChat={imageActions.sendToChat}
                onDeleteImage={imageActions.deleteImage}
                revealLabel={revealLabelText}
                onCleanupComplete={() => {
                  gallery.refresh();
                  void run.refreshRuns();
                }}
              />
            }
          />
        </div>
        <ImageViewer
          items={viewerItems}
          index={viewerIndex}
          onIndexChange={(index) => {
            const target = viewerTargetAt(viewerItems, index);
            if (target && viewer) setViewer({ ...viewer, target });
          }}
          onClose={() => setViewer(null)}
          actions={imageActions}
          models={models}
          saveFolderLabel={gallery.saveFolderLabel}
          extraActions={viewerActions}
        />
        <ConsentSheet
          plan={run.plan}
          busy={run.busy}
          onCancel={run.dismiss}
          onConfirm={() => {
            void run.confirmAsync().then((started) => {
              if (started) setSideTab("run");
            });
          }}
          returnFocus={() => runAction.current}
        />
        <AlertDialog
          open={pendingDeleteAssetId !== null}
          onOpenChange={(next) => {
            if (!next && !deletingAsset) setPendingDeleteAssetId(null);
          }}
          title="Delete image?"
          description="This permanently deletes this image from Aiden. This cannot be undone."
          confirmLabel="Delete"
          confirmVariant="destructive"
          busy={deletingAsset}
          onConfirm={async () => {
            if (!pendingDeleteAssetId || !imageActions.deleteImage || deletingAssetRef.current) return;
            deletingAssetRef.current = true;
            setDeletingAsset(true);
            try {
              const ok = await imageActions.deleteImage(pendingDeleteAssetId);
              if (ok) setPendingDeleteAssetId(null);
            } finally {
              deletingAssetRef.current = false;
              setDeletingAsset(false);
            }
          }}
        />
        <AlertDialog
          open={confirmReload}
          onOpenChange={setConfirmReload}
          title="Discard your changes?"
          description={`Your unsaved changes to “${doc.title}” are lost, and the version saved elsewhere opens.`}
          confirmLabel="Discard and Reload"
          confirmVariant="destructive"
          onConfirm={() => {
            setConfirmReload(false);
            resetTransientCanvasState();
            controller.discardAndReload();
          }}
        />
        <LeaveGuard title={doc.title} controller={controller} />
      </StudioSurface>
    </WorkflowEditorProviders>
  );
}
