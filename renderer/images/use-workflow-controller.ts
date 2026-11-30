import * as React from "react";
import { createImagesIpc } from "../lib/create-images-ipc";
import { registerLifecycleFlush, setRendererLifecycleGuard } from "../lib/lifecycle-guard";
import { IMAGE_IMPORT_MAX_BYTES } from "../shared/images/ipc-types";
import { pickDefaultImageModel, type ImageModelOption, type LlmModelOption } from "../shared/images/port";
import type { OutputRef } from "../shared/images/run-types";
import type { ImageNodeType, WorkflowDocV1, WorkflowPosition, WorkflowViewport } from "../shared/images/schema";
import { IMAGE_NODE_WIDTH, fitNodeToMediaAspect, imageInputNodeForAsset, nodePositionAtPaneCentre } from "./node-dimensions-core";
import { ownValue } from "./run-view-core";
import { createWorkflowNode } from "./nodes/registry";
import {
  createAutosave,
  createSession,
  documentToSave,
  sessionReducer,
  type Autosave,
  type AutosaveState,
  type EditorOp,
  type EditorSession,
  type SessionAction,
} from "./workflow-session-core";

export type SaveState = "saved" | "saving" | "unsaved" | "conflict" | "deleted" | "error";

const DEFAULT_NODE_HEIGHT = 180;
const VIEWPORT_CACHE_PREFIX = "aiden:images:viewport:";

function readCachedViewport(workflowId: string): WorkflowViewport | undefined {
  if (typeof sessionStorage === "undefined") return undefined;
  try {
    const raw = sessionStorage.getItem(`${VIEWPORT_CACHE_PREFIX}${workflowId}`);
    if (!raw) return undefined;
    const parsed = JSON.parse(raw) as Partial<WorkflowViewport>;
    if (
      typeof parsed.x === "number" &&
      typeof parsed.y === "number" &&
      typeof parsed.zoom === "number" &&
      Number.isFinite(parsed.x) &&
      Number.isFinite(parsed.y) &&
      Number.isFinite(parsed.zoom)
    ) {
      return { x: parsed.x, y: parsed.y, zoom: parsed.zoom };
    }
  } catch {
    // Ignore storage errors.
  }
  return undefined;
}

function writeCachedViewport(workflowId: string, viewport: WorkflowViewport): void {
  if (typeof sessionStorage === "undefined") return;
  try {
    sessionStorage.setItem(`${VIEWPORT_CACHE_PREFIX}${workflowId}`, JSON.stringify(viewport));
  } catch {
    // Ignore storage errors.
  }
}

function saveStateOf(state: AutosaveState): SaveState {
  if (state.deleted) return "deleted";
  if (state.conflict) return "conflict";
  if (state.error !== null) return "error";
  if (state.saving) return "saving";
  return state.dirty ? "unsaved" : "saved";
}

const message = (error: unknown) => (error instanceof Error ? error.message : "Something went wrong.");

export function useWorkflowController(workflowId: string) {
  const [status, setStatus] = React.useState<"loading" | "ready" | "error">("loading");
  const [error, setError] = React.useState<string | null>(null);
  const [session, setSession] = React.useState<EditorSession | null>(null);
  const [models, setModels] = React.useState<readonly ImageModelOption[]>([]);
  const [llmModels, setLlmModels] = React.useState<readonly LlmModelOption[]>([]);
  const [assetUrls, setAssetUrls] = React.useState<Record<string, string>>({});
  const [latestOutputs, setLatestOutputs] = React.useState<Record<string, OutputRef[]>>({});
  const [staleNodeIds, setStaleNodeIds] = React.useState<ReadonlySet<string>>(new Set());
  const [saveState, setSaveState] = React.useState<SaveState>("saved");
  /** Why the last save failed, until the person dismisses it or a later save starts. */
  const [saveError, setSaveError] = React.useState<string | null>(null);
  const [resolving, setResolving] = React.useState(false);
  const [loadKey, setLoadKey] = React.useState(0);
  const autosave = React.useRef<Autosave | null>(null);
  const loadedDoc = React.useRef<WorkflowDocV1 | null>(null);
  const latestSession = React.useRef<EditorSession | null>(null);
  latestSession.current = session;
  const mounted = React.useRef(true);
  const resolvingRef = React.useRef(false);
  const addCascade = React.useRef(0);
  // Quit names the workflow by its current title.
  const title = React.useRef<string | undefined>(undefined);
  title.current = session?.history.present.title;
  const lastSaveError = React.useRef<string | null>(null);
  const refreshSequence = React.useRef(0);

  React.useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const releaseGuard = React.useCallback(() => {
    setRendererLifecycleGuard({ dirty: false, saving: false }, { source: "images" });
  }, []);

  const startAutosave = React.useCallback(
    (baseRevision: number) =>
      createAutosave({
        delayMs: 800,
        baseRevision,
        save: (document, base) => createImagesIpc.save({ workflowId, baseRevision: base, document }),
        onState: (state) => {
          if (!mounted.current) return;
          setSaveState(saveStateOf(state));
          // Each failure (re)shows its reason; repeats of the same state keep a dismissal.
          if (state.error !== lastSaveError.current) {
            lastSaveError.current = state.error;
            setSaveError(state.error);
          }
          setRendererLifecycleGuard({ dirty: state.dirty, saving: state.saving }, { source: "images", label: title.current });
        },
      }),
    [workflowId],
  );

  React.useEffect(() => {
    let cancelled = false;
    setStatus("loading");
    Promise.all([
      createImagesIpc.get(workflowId),
      createImagesIpc.listModels(),
      createImagesIpc.listLlmModels().catch(() => ({ models: [] as LlmModelOption[] })),
    ]).then(
      ([loaded, listed, listedLlm]) => {
        if (cancelled) return;
        const cachedViewport = readCachedViewport(workflowId);
        const initial = createSession(loaded.workflow);
        const hydrated: EditorSession = cachedViewport
          ? { ...initial, viewport: cachedViewport }
          : initial;
        loadedDoc.current = hydrated.history.present;
        autosave.current = startAutosave(loaded.workflow.revision);
        setSession(hydrated);
        setModels(listed.models);
        setLlmModels(listedLlm.models);
        // Grants the run hook merged while this load was in flight stay.
        setAssetUrls((current) => ({ ...current, ...loaded.assetUrls }));
        setLatestOutputs(loaded.latestOutputs);
        setStaleNodeIds(new Set(loaded.staleNodeIds));
        setSaveState("saved");
        lastSaveError.current = null;
        setSaveError(null);
        setStatus("ready");
      },
      (failure: unknown) => {
        if (cancelled) return;
        setError(message(failure));
        setStatus("error");
      },
    );
    return () => {
      cancelled = true;
      const pending = autosave.current;
      autosave.current = null;
      if (!pending) return;
      // Leaving flushes the last edit. The close guard is released only once it is saved: an edit
      // that could not be saved keeps quit asking. The route blocker offers the choice before this.
      const settle = (saved: boolean) => {
        pending.dispose();
        if (saved && autosave.current === null) releaseGuard();
      };
      pending.flush().then(
        (result) => settle(result.ok),
        () => settle(false),
      );
    };
  }, [workflowId, loadKey, startAutosave, releaseGuard]);

  // Quit and window close read the close guard; an edit still inside the autosave debounce is
  // saved first, so a quick quit after typing neither loses it nor stops on the unsaved prompt.
  React.useEffect(
    () =>
      registerLifecycleFlush(async () => {
        await autosave.current?.flush();
      }),
    [],
  );

  // Only real document edits schedule an autosave and mark the workflow dirty.
  // Panning/zooming updates `session.viewport` (and sessionStorage cache) without
  // dirtying the workflow, bumping its revision, or arming LeaveGuard.
  const presentDoc = session?.history.present;
  React.useEffect(() => {
    const current = latestSession.current;
    if (!current || !presentDoc || presentDoc === loadedDoc.current) return;
    autosave.current?.schedule(documentToSave(current));
  }, [presentDoc]);

  const dispatch = React.useCallback((action: SessionAction) => {
    setSession((current) => (current ? sessionReducer(current, action) : current));
  }, []);
  const apply = React.useCallback((op: EditorOp) => dispatch({ type: "op", op }), [dispatch]);
  const doc: WorkflowDocV1 | null = session?.history.present ?? null;

  const addNode = React.useCallback(
    (type: ImageNodeType, pane?: { width: number; height: number }, position?: WorkflowPosition): string | undefined => {
      const current = latestSession.current;
      if (!current) return undefined;
      const cascade = addCascade.current++;
      let nextPosition: WorkflowPosition;
      if (position) {
        nextPosition = position;
      } else if (pane && pane.width > 0 && pane.height > 0) {
        const viewport = current.viewport ?? { x: 0, y: 0, zoom: 1 };
        nextPosition = nodePositionAtPaneCentre(
          viewport,
          pane,
          { width: IMAGE_NODE_WIDTH, height: DEFAULT_NODE_HEIGHT },
          cascade,
        );
      } else {
        const offset = (cascade % 6) * 32;
        nextPosition = { x: 160 + offset, y: 120 + offset };
      }
      const nodeId = crypto.randomUUID();
      apply({
        type: "add-node",
        node: createWorkflowNode(type, nodeId, nextPosition, pickDefaultImageModel(models)),
      });
      return nodeId;
    },
    [apply, models],
  );

  // Stable identity: node components read it from context, and a new function would re-render all of them.
  const importImage = React.useCallback(
    (nodeId: string) =>
      void (async () => {
        try {
          const result = await createImagesIpc.importImage({ source: "dialog", workflowId });
          if (!mounted.current || "cancelled" in result) return;
          setAssetUrls((urls) => ({ ...urls, [result.assetId]: result.url }));
          const node = latestSession.current?.history.present.nodes.find((candidate) => candidate.id === nodeId);
          const dimensions = fitNodeToMediaAspect(node?.dimensions, result.width, result.height);
          apply({ type: "set-image", nodeId, assetId: result.assetId, ...(dimensions ? { dimensions } : {}) });
        } catch (failure) {
          if (mounted.current) setSession((current) => (current ? { ...current, message: message(failure) } : current));
        }
      })(),
    [apply, workflowId],
  );

  const importImageBytes = React.useCallback(
    async (file: File) => {
      if (file.size > IMAGE_IMPORT_MAX_BYTES) {
        throw new Error(`Images must be ${Math.round(IMAGE_IMPORT_MAX_BYTES / (1024 * 1024))} MB or smaller.`);
      }
      const bytes = new Uint8Array(await file.arrayBuffer());
      const result = await createImagesIpc.importImage({
        source: "bytes",
        name: file.name || "pasted-image.png",
        mimeType: file.type || "image/png",
        data: bytes,
        workflowId,
      });
      if ("cancelled" in result) return null;
      return result;
    },
    [workflowId],
  );

  /** Persists composited annotation PNG bytes into the studio asset store and registers its display URL. */
  const importAnnotationBytes = React.useCallback(
    async (bytes: Uint8Array, name = "annotation.png"): Promise<{ assetId: string; url: string } | null> => {
      if (bytes.byteLength > IMAGE_IMPORT_MAX_BYTES) {
        throw new Error(`Annotated image must be ${Math.round(IMAGE_IMPORT_MAX_BYTES / (1024 * 1024))} MB or smaller.`);
      }
      const result = await createImagesIpc.importImage({
        source: "bytes",
        name,
        mimeType: "image/png",
        data: bytes,
        workflowId,
      });
      if (!mounted.current || "cancelled" in result) return null;
      setAssetUrls((urls) => ({ ...urls, [result.assetId]: result.url }));
      return { assetId: result.assetId, url: result.url };
    },
    [workflowId],
  );

  /** Imports a dropped image file directly into an existing Image Input node. */
  const importImageFile = React.useCallback(
    (nodeId: string, file: File) =>
      void (async () => {
        try {
          const result = await importImageBytes(file);
          if (!mounted.current || !result) return;
          setAssetUrls((urls) => ({ ...urls, [result.assetId]: result.url }));
          const node = latestSession.current?.history.present.nodes.find((candidate) => candidate.id === nodeId);
          const dimensions = fitNodeToMediaAspect(node?.dimensions, result.width, result.height);
          apply({ type: "set-image", nodeId, assetId: result.assetId, ...(dimensions ? { dimensions } : {}) });
        } catch (failure) {
          if (mounted.current) setSession((current) => (current ? { ...current, message: message(failure) } : current));
        }
      })(),
    [apply, importImageBytes],
  );

  /** Imports a dropped or pasted image file and creates a new Image Input node for it. */
  const importImageFileAsNode = React.useCallback(
    async (
      file: File,
      placement: { position: WorkflowPosition } | { pane: { width: number; height: number } },
      cascadeOffset = 0,
    ) => {
      try {
        const result = await importImageBytes(file);
        const current = latestSession.current;
        if (!mounted.current || !result || !current) return;
        setAssetUrls((urls) => ({ ...urls, [result.assetId]: result.url }));
        const dimensions = fitNodeToMediaAspect(undefined, result.width, result.height);
        const size = dimensions ?? { width: IMAGE_NODE_WIDTH, height: IMAGE_NODE_WIDTH };
        const position =
          "position" in placement
            ? {
                x: Math.round(placement.position.x + cascadeOffset * 28),
                y: Math.round(placement.position.y + cascadeOffset * 28),
              }
            : nodePositionAtPaneCentre(
                current.viewport ?? { x: 0, y: 0, zoom: 1 },
                placement.pane,
                size,
                addCascade.current++ + cascadeOffset,
              );
        apply({
          type: "add-node",
          node: {
            id: crypto.randomUUID(),
            type: "image-input",
            position,
            ...(dimensions ? { dimensions } : {}),
            data: { assetId: result.assetId },
          },
        });
      } catch (failure) {
        if (mounted.current) setSession((current) => (current ? { ...current, message: message(failure) } : current));
      }
    },
    [apply, importImageBytes],
  );

  /**
   * Adds an Image Input holding an existing image (a generated one, say) at the middle of the
   * visible canvas: one add-node op, so a single Undo removes it. `pane` is the canvas size.
   */
  const addImageInput = React.useCallback(
    (image: OutputRef, url: string | undefined, pane: { width: number; height: number }) => {
      const current = latestSession.current;
      if (!current) return;
      if (url) setAssetUrls((urls) => (ownValue(urls, image.assetId) ? urls : { ...urls, [image.assetId]: url }));
      const viewport = current.viewport ?? { x: 0, y: 0, zoom: 1 };
      const node = imageInputNodeForAsset(image, crypto.randomUUID(), viewport, pane, current.history.present.nodes.length);
      apply({ type: "add-node", node });
    },
    [apply],
  );

  const addAssetUrls = React.useCallback((urls: Record<string, string>) => {
    setAssetUrls((current) => ({ ...current, ...urls }));
  }, []);

  /** Re-reads what each node last produced and what is out of date; called when a run settles. */
  const refreshOutputs = React.useCallback(async () => {
    // Back-to-back settles can resolve out of order; only the newest read is applied.
    const sequence = ++refreshSequence.current;
    try {
      const loaded = await createImagesIpc.get(workflowId);
      if (!mounted.current || sequence !== refreshSequence.current) return;
      setLatestOutputs(loaded.latestOutputs);
      setStaleNodeIds(new Set(loaded.staleNodeIds));
      setAssetUrls((current) => ({ ...current, ...loaded.assetUrls }));
    } catch {
      // The run panel already shows the run's own result; the next load shows current outputs.
    }
  }, [workflowId]);

  /** Saves now; resolves the saved revision, or null when the document cannot be saved. */
  const flush = React.useCallback(async (): Promise<number | null> => {
    const result = await autosave.current?.flush();
    return result?.ok ? result.revision : null;
  }, []);

  /** Before leaving: true when every edit is saved (or there is nothing to save). */
  const settle = React.useCallback(async (): Promise<boolean> => {
    const pending = autosave.current;
    if (!pending) return true;
    try {
      return (await pending.flush()).ok;
    } catch {
      return false;
    }
  }, []);

  /** The user chose to drop the unsaved edits: stop saving and release the close guard. */
  const discard = React.useCallback(() => {
    autosave.current?.dispose();
    autosave.current = null;
    releaseGuard();
  }, [releaseGuard]);

  /** After a conflict, the user chose their version: save it over the newer revision. */
  const keepMine = React.useCallback(async () => {
    if (!latestSession.current || resolvingRef.current) return;
    resolvingRef.current = true;
    setResolving(true);
    try {
      const loaded = await createImagesIpc.get(workflowId);
      // Bail if unmounted while waiting on IPC so we never leak a live autosave instance.
      if (!mounted.current) return;
      // Read the session only now: edits made during the round trip went to the stopped
      // autosave, and saving this newest document keeps them.
      const current = latestSession.current;
      if (!current) return;
      autosave.current?.dispose();
      const next = startAutosave(loaded.workflow.revision);
      autosave.current = next;
      next.schedule(documentToSave(current));
      await next.flush();
    } catch (failure) {
      if (mounted.current) setSession((state) => (state ? { ...state, message: message(failure) } : state));
    } finally {
      resolvingRef.current = false;
      if (mounted.current) setResolving(false);
    }
  }, [startAutosave, workflowId]);

  /** Tries the failed save again with the newest edit. */
  const retrySave = React.useCallback(() => {
    void autosave.current?.flush().catch(() => undefined);
  }, []);
  const dismissSaveError = React.useCallback(() => setSaveError(null), []);
  const undo = React.useCallback(() => dispatch({ type: "undo" }), [dispatch]);
  const redo = React.useCallback(() => dispatch({ type: "redo" }), [dispatch]);
  const dismissMessage = React.useCallback(() => dispatch({ type: "dismiss" }), [dispatch]);
  const setViewport = React.useCallback(
    (viewport: WorkflowViewport) => {
      writeCachedViewport(workflowId, viewport);
      dispatch({ type: "viewport", viewport });
    },
    [dispatch, workflowId],
  );

  return {
    status,
    error,
    doc,
    viewport: session?.viewport,
    message: session?.message ?? null,
    canUndo: (session?.history.past.length ?? 0) > 0,
    canRedo: (session?.history.future.length ?? 0) > 0,
    saveState,
    saveError,
    /** Keep My Version is saving; its button stays disabled until it ends. */
    resolving,
    models,
    llmModels,
    assetUrls,
    latestOutputs,
    staleNodeIds,
    apply,
    undo,
    redo,
    dismissMessage,
    setViewport,
    addNode,
    importImage,
    importImageFile,
    importImageFileAsNode,
    importAnnotationBytes,
    addImageInput,
    addAssetUrls,
    refreshOutputs,
    flush,
    settle,
    keepMine: () => void keepMine(),
    retrySave,
    dismissSaveError,
    /** Drops the unsaved edits and opens the saved version. */
    discardAndReload: () => {
      discard();
      setLoadKey((key) => key + 1);
    },
    discard,
  };
}

export type WorkflowController = ReturnType<typeof useWorkflowController>;
