// Loaded on demand so React Flow and its CSS stay out of the entry chunk.
import "../canvas/styles";
import "./design-canvas.css";
import {
  getViewportForBounds,
  type NodeChange,
  type ReactFlowInstance,
  type Viewport,
} from "@xyflow/react";
import * as React from "react";
import { StudioCanvas, type CanvasTool } from "../canvas";
import type { CanvasKeyEvent } from "../canvas/canvas-keymap-core";
import { CANVAS_MIN_ZOOM } from "../canvas/canvas-viewport-core";
import { Button, EmptyState, toast } from "../components/ui";
import { isMacPlatform } from "../lib/ghostty-terminal/host-platform";
import { useStableCallback } from "../lib/use-stable-callback";
import { prefersReducedMotion } from "../lib/appearance-runtime";
import { noteDesignCanvasView } from "../lib/design-mode";
import { focusRegionEntry } from "../lib/focus-regions";
import { browserApi } from "../lib/ipc";
import { onNotification } from "../lib/ipc-bridge";
import { designAppApi, designCanvasApi } from "../lib/ipc-design";
import { designAppRootText } from "../shared/design-app";
import {
  addPage,
  deletePage,
  duplicatePage,
  movePage,
  renamePage,
} from "../shared/design-canvas/pages";
import {
  attachTargetAt,
  syncConnectors,
  type DesignPoint,
} from "../shared/design-canvas/connectors";
import { withAppViewport, type AppResizeMode } from "../shared/design-canvas/app-frame";
import { refitGroups } from "../shared/design-canvas/placement";
import { tidyUp } from "../shared/design-canvas/arrange";
import {
  keepMeasure,
  removeMeasure,
  type KeepMeasureResult,
} from "../shared/design-canvas/measures";
import type { DesignExportFormat } from "../shared/design-canvas/frame-export";
import { presentationOrder } from "../shared/design-canvas/presentation";
import { containerAt, regroupFrames } from "../shared/design-canvas/drawing";
import {
  DESIGN_CANVAS_LIMITS,
  emptyDesignCanvas,
  framesOnPage,
  isDesignContainer,
  withoutStylesFrames,
} from "../shared/design-canvas/schema";
import type {
  DesignCanvas as CanvasDocument,
  DesignConnectorEnd,
  DesignFrame,
} from "../shared/design-canvas/schema";
import {
  applyNodeChanges,
  duplicateFrames,
  gestureEdit,
  nodesFromCanvas,
  placeFrame,
  presentedFrameIds,
  resolveCanvasFocus,
  type DesignNode,
  type PlaceFrameInput,
} from "./canvas-adapter-core";
import { APP_FRAME_ID_ATTRIBUTE } from "./app-frame-focus-guard";
import { readDesignArtifactTheme } from "./artifact-theme";
import { resolveDesignCanvasKey } from "./canvas-keymap-core";
import {
  canvasFocusFrom,
  canvasFocusLost,
  focusYieldsToPerson,
  forgetCanvasFocus,
  takeCanvasFocus,
  type CanvasFocusRequest,
} from "./canvas-focus-requests";
import { DesignCanvasEmpty } from "./design-canvas-empty";
import { frameIframe, useDesignComments } from "./design-comments";
import { useDesignInspect } from "./design-inspect";
import { usePageTextEdits } from "./page-text-edits";
import { designFrameSnapshots } from "./frame-snapshots";
import { DesignTweaksFloat, type DesignTweakOps } from "./design-tweaks-panel";
import {
  showDesignTweakVersions,
  shrinkDesignPicture,
  takeDesignTweakVersionPicture,
} from "./tweak-versions";
import {
  tweaksAfterBake,
  tweaksAfterBakeUndo,
  tweaksAfterTakenBackBake,
  tweaksTakenBackDuringBake,
} from "../shared/design-canvas/tweaks";
import { postToDesignPage } from "../shared/design-canvas/bridge-messages";
import { useDesignDrawing, type DesignDrawTool } from "./design-drawing";
import { DesignExpandButton } from "./design-expand";
import { DesignFindButton } from "./design-find";
import { copyCanvasImage } from "./copy-image";
import { KeptMeasures, useKeptMeasureLocator } from "./kept-measures";
import { useOptionalCommandHandler } from "../lib/command-system";
import {
  DesignPresentBar,
  DesignPresentButton,
  presentationKey,
  type DesignPresentation,
} from "./design-present";
import { designItemName } from "./item-names";
import {
  DESIGN_PANEL_TABS,
  DesignPanelButton,
  DesignSidePanel,
  type DesignFrameSourceResult,
  type DesignPanelTab,
} from "./design-side-panel";
import { reorderLayer, stepLayer, type DesignLayerPlace } from "./layers-core";
import { DesignToolbar, type DesignAddKind, type DesignPageAction } from "./design-toolbar";
import { appRoutePlacer, type AppRouteSource } from "./app-route-picker";
import { componentCardPlacer, type ComponentCardSource } from "./component-card-picker";
import { addDesignElementChip } from "./element-chip-store";
import { useAppPageActions } from "./app-page-actions";
import { useAppAdopt } from "./app-adopt";
import { addExploreChip } from "./direction-chips";
import { addHandoffChip } from "./handoff-chips";
import {
  canMarkReadyForDev,
  createReadyForDev,
  latestSaveEpochMs,
} from "../shared/design-canvas/ready-for-dev";
import type { AppDirectionInfo } from "./app-frame-menus";
import {
  adoptLockedFrames,
  directionOf,
  setDirections,
} from "../shared/design-canvas/app-directions";
import { useAppCapabilities } from "../lib/app-capabilities";
import { DESIGN_LIVE_MIN_ZOOM, selectLiveFrames } from "./live-set-core";
import { useAppSaveFeedback, useForgetRemovedFrames } from "./use-app-save-feedback";
import {
  fileLastChangedEpochMs,
  frameFeedback,
  noteFileSaved,
  useAnyFrameError,
} from "./app-frame-feedback";
import { frameProbe, onFrameEvent } from "./frame-probe";
import { invalidateDesignSystemReads } from "./app-tokens";
import { stylesFrameRoots, useStylesWatch } from "./styles-frame-data";
import { firstLiveAppFrame } from "./nodes/styles-node";
import {
  consistencyTicket,
  invalidateConsistencyChecks,
  noteConsistencyWorkspace,
  type ConsistencyTicket,
  runConsistencyCheck,
  useConsistencyResults,
} from "./consistency-check";
import { DesignConsistencyPanel } from "./design-consistency-panel";
import { addConsistencyRow, addDriftChip, addFixAllChip } from "./consistency-chips";
import {
  consistencyAnnouncement,
  type OffScaleExample,
  type SkippedReason,
} from "../shared/design-canvas/consistency";
import {
  DesignNodeProvider,
  DESIGN_DEFAULT_WIDTH,
  DESIGN_FRAME_HEADER_PX,
  type DesignNodeActions,
  type DesignNodeReactiveState,
} from "./nodes/design-node-context";
import { DesignAppStatusChip } from "./design-app-chip";
import { DesignAppLogsDrawer } from "./design-app-logs";
import { useDesignBoardSnapshot } from "./design-board-client";
import {
  useAppliedAppearanceScheme,
  useBoardSaveGenerations,
  useComponentSnapshots,
} from "./component-snapshots";
import { designNodeTypes } from "./nodes/registry";
import { useDesignCanvas } from "./use-design-canvas";
import { useDesignView, type DesignViewHandle } from "./use-design-view";

const NO_EDGES: never[] = [];

/**
 * The canvas of `workspaceId`, as `chatId` sees it: the shared document, on
 * the chat's own page and view. `onMoved` hears the workspace the chat is in
 * now when a save finds it has left this one.
 */
export default function DesignCanvas({
  chatId,
  workspaceId,
  onMoved,
  hidden = false,
}: {
  chatId: string;
  workspaceId: string;
  onMoved?(workspaceId: string): void;
  /** The region is kept mounted but hidden behind the stacked layout's Chat pane. */
  hidden?: boolean;
}) {
  const canvas = useDesignCanvas(workspaceId, chatId, { onMoved });
  const view = useDesignView(workspaceId, chatId, canvas.doc);
  // 5b (S235): with design live off, the canvas draws, lists, fits, presents and
  // copies the document without its Styles frames; edits still run on the whole
  // stored document (`canvas.change`), so saves keep them as they are.
  const { designLive } = useAppCapabilities();
  const stored = canvas.doc;
  const shownDoc = React.useMemo(
    () => (stored && !designLive ? withoutStylesFrames(stored) : stored),
    [stored, designLive],
  );
  if (!shownDoc || !view.loaded) {
    // The landmark stays the same while the canvas loads or fails, so focus and
    // assistive tech find it in one place.
    return (
      <div
        role="region"
        aria-label="Design canvas"
        className="flex h-full items-center justify-center"
      >
        {canvas.status === "error" ? (
          <EmptyState
            role="alert"
            title="The canvas couldn't load."
            description="Close design mode and open it again to retry."
          />
        ) : (
          <div role="status" aria-label="Loading canvas">
            <div
              aria-hidden
              className="h-24 w-40 animate-pulse rounded-button bg-control motion-reduce:animate-none"
            />
          </div>
        )}
      </div>
    );
  }
  return (
    <LoadedDesignCanvas
      chatId={chatId}
      workspaceId={workspaceId}
      doc={shownDoc}
      canvas={canvas}
      view={view}
      hidden={hidden}
    />
  );
}

type CanvasHandle = ReturnType<typeof useDesignCanvas>;
/**
 * How many times each framed file changed since the canvas opened, which its
 * frames' addresses carry. A frame that already shows its own text edit keeps
 * the version it loaded (`kept`) until the file changes again.
 */
type FileVersions = {
  paths: ReadonlyMap<string, number>;
  kept: ReadonlyMap<string, { path: string; shows: number }>;
};

function sameSet(a: ReadonlySet<string>, b: ReadonlySet<string>) {
  if (a.size !== b.size) return false;
  for (const id of a) if (!b.has(id)) return false;
  return true;
}

function basename(path: string) {
  return path.slice(path.lastIndexOf("/") + 1) || path;
}

const NO_DIRECTIONS: ReadonlyMap<string, AppDirectionInfo> = new Map();

/**
 * 5c (S345, round 1 n5): each direction frame's number, its original's route,
 * and whether Adopt is off for a lock (S249's 4). A set's lock check runs
 * once for all its directions.
 */
function directionInfoMap(
  frames: readonly DesignFrame[],
  designLive: boolean,
): ReadonlyMap<string, AppDirectionInfo> {
  if (!designLive || !frames.some((frame) => frame.variantOf !== undefined)) return NO_DIRECTIONS;
  const doc: CanvasDocument = { ...emptyDesignCanvas(), frames: [...frames] };
  const infos = new Map<string, AppDirectionInfo>();
  const lockedSets = new Map<string, boolean>();
  for (const frame of frames) {
    if (frame.variantOf === undefined) continue;
    const found = directionOf(doc, frame.id);
    if (!found || found.original.route === undefined) continue;
    const original = found.original;
    let locked = lockedSets.get(original.id);
    if (locked === undefined) {
      const appRoot = original.appRoot ?? ".";
      locked =
        adoptLockedFrames(doc, {
          originalId: original.id,
          appRoot,
          directionPaths: setDirections(doc, original).paths,
        }).length > 0;
      lockedSets.set(original.id, locked);
    }
    infos.set(frame.id, { n: found.n, originalRoute: original.route!, locked });
  }
  return infos;
}

const EXPORT_ERRORS = {
  unsaved: "The canvas couldn't be saved, so this frame can't be downloaded yet.",
  unavailable: "This frame can't be downloaded.",
  missing: "This frame's file is gone, so it can't be downloaded.",
  failed: "The download couldn't be saved. Try again.",
  // A live app frame's (design mode v2 Phase 3a, D18).
  "app-not-running": "Start the app to download this frame.",
  "live-off": "Live apps are off.",
} as const;

const PICK_ERRORS = {
  "outside-workspace": "Choose a file inside this chat's workspace.",
  unsupported: "That file can't be shown on the canvas.",
  unavailable: "Files can't be added to this canvas.",
} as const;

/** 5b (S235): Add ▸ Styles frame's answers in words. */
const STYLES_ERRORS = {
  unsaved: "The canvas couldn't be saved, so the Styles frame wasn't added. Try again in a moment.",
  unavailable: "A Styles frame can't be added to this canvas.",
  "unknown-root": "That app isn't in this workspace any more.",
  full: "This canvas is full. Remove a frame to add another.",
} as const;

/** Aiden's canvas_focus waits this long after the person last touched the canvas. */
const FOCUS_QUIET_MS = 3_000;
/** How long canvas_focus waits for frames that are still on their way. */
const FOCUS_WAIT_MS = 3_000;

function LoadedDesignCanvas({
  chatId,
  workspaceId,
  doc,
  canvas,
  view,
  hidden,
}: {
  chatId: string;
  workspaceId: string;
  doc: CanvasDocument;
  canvas: CanvasHandle;
  view: DesignViewHandle;
  hidden: boolean;
}) {
  const visible = !hidden;
  const pageId = view.pageId;
  const latestPage = React.useRef(pageId);
  React.useInsertionEffect(() => {
    latestPage.current = pageId;
  }, [pageId]);
  const { undo, redo, flush } = canvas;
  // A recorded change on the canvas comes after any words written into a
  // page's file, so ⌘Z undoes the canvas change before those.
  const forgetTextEdits = React.useRef<() => void>(() => undefined);
  const changeDoc = canvas.change;
  const change = React.useCallback<CanvasHandle["change"]>(
    (mutate, options) => {
      if (options?.record === false) {
        changeDoc(mutate, options);
        return;
      }
      // Only a change that alters the canvas counts, and only the first time
      // it runs: a later save replays the same change.
      let first = true;
      changeDoc((current) => {
        const next = mutate(current);
        if (first && next !== current) forgetTextEdits.current();
        first = false;
        return next;
      }, options);
    },
    [changeDoc],
  );
  const [tool, setTool] = React.useState<CanvasTool>("select");
  const [minimap, setMinimap] = React.useState(false);
  const [selection, setSelection] = React.useState<ReadonlySet<string>>(() => new Set());
  const [entered, setEntered] = React.useState<string | null>(null);
  const [versions, setVersions] = React.useState<FileVersions>(() => ({
    paths: new Map(),
    kept: new Map(),
  }));
  const [missing, setMissing] = React.useState<ReadonlyMap<string, number>>(() => new Map());
  const [grant, setGrant] = React.useState<string | null>(null);
  const [autoFocusId, setAutoFocusId] = React.useState<string | null>(null);
  const [renaming, setRenaming] = React.useState<string | null>(null);
  const [editing, setEditing] = React.useState<string | null>(null);
  const [drawTool, setDrawTool] = React.useState<DesignDrawTool | null>(null);
  const [viewSize, setViewSize] = React.useState({ w: 0, h: 0 });
  const [live, setLive] = React.useState<ReadonlySet<string>>(() => new Set());
  const [presentation, setPresentation] = React.useState<DesignPresentation | null>(null);
  const [panel, setPanel] = React.useState(readPanelState);
  // The app whose output the logs drawer shows, from the chip's Show logs.
  const [logsTarget, setLogsTarget] = React.useState<{
    kind: "app" | "board";
    appRoot: string;
  } | null>(null);
  const closeLogs = React.useCallback(() => setLogsTarget(null), []);
  const chipTrigger = React.useCallback(
    () => document.querySelector<HTMLElement>("[data-design-app-chip]"),
    [],
  );
  React.useEffect(() => writePanelState(panel), [panel]);
  const presentingRef = React.useRef(false);
  React.useInsertionEffect(() => {
    presentingRef.current = presentation !== null;
  }, [presentation]);
  // The canvas's polite live region (S210): Find, Tidy up, Copy as image and removals.
  const [announcement, setAnnouncement] = React.useState("");
  const announce = React.useCallback((text: string) => {
    // The same words twice are still said twice.
    setAnnouncement((previous) => (previous === text ? `${text}\u00a0` : text));
  }, []);

  const wrapper = React.useRef<HTMLDivElement | null>(null);
  const flow = React.useRef<ReactFlowInstance<DesignNode> | null>(null);
  const latestViewport = React.useRef<Viewport>(view.viewport);
  const moveFrame = React.useRef<number | null>(null);
  const gesture = React.useRef(false);
  const latestDoc = React.useRef(doc);
  React.useInsertionEffect(() => {
    latestDoc.current = doc;
  }, [doc]);

  // 3c (S89): which control each live app frame is being resized by. The ref
  // is read synchronously by onNodesChange; the state drives the readout.
  const resizeModes = React.useRef(new Map<string, AppResizeMode>());
  const resizeGeneration = React.useRef(0);
  const [activeResize, setActiveResize] = React.useState<{
    frameId: string;
    side: AppResizeMode;
  } | null>(null);
  // 3c (S92): a device or typed size keeps the frame's scale (refitted to the box limit) and refits its group.
  const setAppViewport = React.useCallback(
    (id: string, size: { width: number; height: number }) =>
      change((current) => {
        const frame = current.frames.find(
          (entry) => entry.id === id && (entry.kind === "app" || entry.kind === "component"),
        );
        if (!frame || frame.locked) return current;
        const next = withAppViewport(frame, size, DESIGN_CANVAS_LIMITS.maxSize);
        const own = frame.viewport;
        if (
          own?.width === next.viewport.width &&
          own.height === next.viewport.height &&
          frame.scale === next.scale
        )
          return current;
        const frames = current.frames.map((entry) =>
          entry.id === id ? { ...entry, ...next } : entry,
        );
        return refitGroups(syncConnectors({ ...current, frames }), [frame.groupId]);
      }),
    [change],
  );
  const resizeStart = React.useCallback((id: string, mode: AppResizeMode) => {
    resizeModes.current.set(id, mode);
    resizeGeneration.current += 1;
    setActiveResize({ frameId: id, side: mode });
    // Resizing an entered frame leaves it first.
    setEntered((current) => (current === id ? null : current));
  }, []);
  // A press on a control that never drags gets no end from xyflow. These
  // listeners are up from mount, so they run before d3-drag's own per-gesture
  // capture listener on window (which stops the event): the next task clears
  // the modes, unless another resize started in between. A real drag has
  // cleared its mode already, when its last change arrived.
  React.useEffect(() => {
    const timers = new Set<ReturnType<typeof setTimeout>>();
    const ended = () => {
      if (resizeModes.current.size === 0) return;
      const generation = resizeGeneration.current;
      const timer = setTimeout(() => {
        timers.delete(timer);
        if (resizeGeneration.current !== generation) return;
        resizeModes.current.clear();
        setActiveResize(null);
      }, 0);
      timers.add(timer);
    };
    const events = [
      "mouseup",
      "touchend",
      "touchcancel",
      "pointerup",
      "pointercancel",
      "blur",
    ] as const;
    for (const type of events) window.addEventListener(type, ended, true);
    return () => {
      for (const type of events) window.removeEventListener(type, ended, true);
      for (const timer of timers) clearTimeout(timer);
    };
  }, []);

  // Replacing a missing workspace folder revokes the old-root grant and watch;
  // reacquire both for the new root and clear frames marked missing under the old one.
  const [workspaceRefresh, setWorkspaceRefresh] = React.useState(0);
  React.useEffect(
    () =>
      onNotification("workspaces:changed", (payload: unknown) => {
        if (
          payload &&
          typeof payload === "object" &&
          (payload as { kind?: unknown }).kind === "created"
        ) {
          return;
        }
        setMissing((current) => (current.size === 0 ? current : new Map()));
        setWorkspaceRefresh((current) => current + 1);
      }),
    [],
  );

  // The chat's grant: frames load their pages and images through it.
  React.useEffect(() => {
    let cancelled = false;
    void designCanvasApi.getDesignCanvasGrant(chatId).then(
      (answer) => {
        // Main already consumed the one-time notice; show it globally even if this effect re-ran (StrictMode or workspaces:changed).
        if ("grant" in answer && answer.v2BackupDir) {
          toast.info(`Earlier design canvases were backed up to ${answer.v2BackupDir}.`, {
            duration: 10_000,
          });
        }
        if (cancelled) return;
        setGrant("grant" in answer ? answer.grant : null);
      },
      () => undefined,
    );
    return () => {
      cancelled = true;
    };
  }, [chatId, workspaceRefresh]);

  // A save that fails says so once; the persistent banner below keeps Undo and Backup accessible.
  React.useEffect(() => {
    if (canvas.status === "error") toast.error("The canvas couldn't save your latest changes.");
  }, [canvas.status]);

  const downloadCanvasBackup = React.useCallback(() => {
    const blob = new Blob([JSON.stringify(latestDoc.current, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = `design-canvas-backup-${workspaceId}.json`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }, [workspaceId]);

  // Watch every framed page and image; a change reloads just that path.
  const watchedKey = React.useMemo(() => {
    const paths: string[] = [];
    for (const frame of doc.frames) {
      if (
        (frame.kind === "file" || frame.kind === "image") &&
        frame.path &&
        !paths.includes(frame.path)
      ) {
        paths.push(frame.path);
      }
    }
    return paths.join("\n");
  }, [doc.frames]);
  React.useEffect(() => {
    void designCanvasApi
      .watchDesignFiles(chatId, watchedKey ? watchedKey.split("\n") : [])
      .catch(() => undefined);
  }, [chatId, watchedKey, workspaceRefresh]);
  React.useEffect(
    () => () => {
      void designCanvasApi.watchDesignFiles(chatId, []).catch(() => undefined);
    },
    [chatId],
  );
  /** Reloads every frame of these files, except `keep`: a frame of one of them that already shows the change. */
  const reloadPaths = React.useCallback(
    (paths: readonly string[], keep?: string) => {
      if (paths.length === 0) return;
      const nowMs = Date.now();
      for (const path of paths) noteFileSaved(workspaceId, path, nowMs);
      setVersions((current) => {
        const next = new Map(current.paths);
        const kept = new Map(current.kept);
        for (const path of paths) {
          const before = next.get(path) ?? 0;
          next.set(path, before + 1);
          const shown = kept.get(keep ?? "");
          // Any later change of the file reloads every frame of it, a kept one too.
          for (const [frameId, held] of kept) if (held.path === path) kept.delete(frameId);
          if (keep !== undefined)
            kept.set(keep, { path, shows: shown?.path === path ? shown.shows : before });
        }
        return { paths: next, kept };
      });
    },
    [workspaceId],
  );
  React.useEffect(
    () =>
      designCanvasApi.onDesignFilesChanged((update) => {
        if (update.chatId !== chatId) return;
        reloadPaths(update.paths);
      }),
    [chatId, reloadPaths],
  );

  // Aiden's canvas_read {snapshot: true}: a picture of the canvas region, or
  // null when it is not on screen (the Chat tab of the stacked view, say).
  const visibleRef = React.useRef(visible);
  const visibleEpochRef = React.useRef(0);
  React.useLayoutEffect(() => {
    visibleRef.current = visible;
    if (!visible) {
      visibleEpochRef.current += 1;
      designFrameSnapshots.invalidateInFlight();
    }
  }, [visible]);
  React.useLayoutEffect(
    () => () => {
      visibleRef.current = false;
      visibleEpochRef.current += 1;
      designFrameSnapshots.invalidateInFlight();
    },
    [],
  );
  React.useEffect(
    () =>
      designCanvasApi.onDesignCanvasSnapshot((request) => {
        if (request?.chatId !== chatId || typeof request.requestId !== "string") return;
        const answer = (dataUrl: string | null) =>
          void designCanvasApi
            .answerDesignCanvasSnapshot(request.requestId, dataUrl)
            .catch(() => undefined);
        const rect = wrapper.current?.getBoundingClientRect();
        if (
          !visibleRef.current ||
          !rect ||
          rect.width < 1 ||
          rect.height < 1 ||
          document.visibilityState === "hidden"
        ) {
          answer(null);
          return;
        }
        const epoch = visibleEpochRef.current;
        void designCanvasApi
          .captureDesignFrame({ x: rect.x, y: rect.y, width: rect.width, height: rect.height })
          .then(
            (shot) => {
              const stillVisible =
                visibleRef.current &&
                visibleEpochRef.current === epoch &&
                document.visibilityState !== "hidden";
              answer(stillVisible && "dataUrl" in shot ? shot.dataUrl : null);
            },
            () => answer(null),
          );
      }),
    [chatId],
  );

  // The canvas's size on screen, for the live set and for placing frames.
  React.useLayoutEffect(() => {
    const element = wrapper.current;
    if (!element) return;
    const measure = () => {
      const rect = element.getBoundingClientRect();
      setViewSize((current) =>
        current.w === rect.width && current.h === rect.height
          ? current
          : { w: rect.width, h: rect.height },
      );
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  React.useEffect(
    () => () => {
      if (moveFrame.current !== null) cancelAnimationFrame(moveFrame.current);
    },
    [],
  );
  // A design-mode message carries the page on screen, the selection and the canvas's size on screen.
  React.useEffect(() => {
    noteDesignCanvasView(chatId, {
      selection: [...selection],
      pageId,
      ...(viewSize.w >= 1 && viewSize.h >= 1 ? { viewSize: { w: viewSize.w, h: viewSize.h } } : {}),
    });
  }, [chatId, pageId, selection, viewSize]);
  const setViewSizeOfView = view.setSize;
  React.useEffect(() => setViewSizeOfView(viewSize), [setViewSizeOfView, viewSize]);
  React.useEffect(() => () => noteDesignCanvasView(chatId, null), [chatId]);

  const versionOf = React.useCallback(
    (path: string | undefined) => (path ? (versions.paths.get(path) ?? 0) : 0),
    [versions],
  );
  const fileLastChangedAt = React.useCallback(
    (path: string | undefined) => {
      // Touch `versions` so callers re-read after a watched file reloads.
      void versions;
      return fileLastChangedEpochMs(workspaceId, path);
    },
    [workspaceId, versions],
  );
  const frameVersionOf = React.useCallback(
    (frame: Pick<DesignFrame, "id" | "path">) => {
      if (!frame.path) return 0;
      const held = versions.kept.get(frame.id);
      return held?.path === frame.path ? held.shows : (versions.paths.get(frame.path) ?? 0);
    },
    [versions],
  );
  // Read when a delayed picture is taken or live frames recompute, so they see the latest version.
  const readFrameVersion = useStableCallback(frameVersionOf);

  // Another page on screen (the picker, Aiden's canvas_focus, or the page
  // being deleted): go to where the chat left that page, with nothing
  // selected or entered.
  const shownPage = React.useRef(pageId);
  // The page a pan or zoom began on. One that ends after Aiden showed another
  // page belongs to neither, so it is not kept.
  const pageAtMoveStart = React.useRef<string | null>(null);
  const pageViewportRef = React.useRef(view.viewport);
  React.useInsertionEffect(() => {
    pageViewportRef.current = view.viewport;
  }, [view.viewport]);
  // check-aiden-rules: allow no-unreasoned-state-sync syncs React Flow viewport and clears selection when switching canvas page
  React.useEffect(() => {
    if (shownPage.current === pageId) return;
    shownPage.current = pageId;
    const next = pageViewportRef.current;
    latestViewport.current = next;
    void flow.current?.setViewport(next, { duration: 0 });
    setSelection((current) => (current.size === 0 ? current : new Set()));
    setEntered(null);
    setRenaming(null);
    setEditing(null);
    // Only a change of page moves the view; a pan of the same page does not.
  }, [pageId]);

  const missingRef = React.useRef(missing);
  const selectionRef = React.useRef(selection);
  const enteredRef = React.useRef(entered);
  React.useInsertionEffect(() => {
    missingRef.current = missing;
    selectionRef.current = selection;
    enteredRef.current = entered;
  }, [missing, selection, entered]);

  const recomputeLiveFrames = React.useCallback(() => {
    if (!visibleRef.current) {
      setLive((previous) => (previous.size === 0 ? previous : new Set()));
      return;
    }
    const currentDoc = latestDoc.current;
    const currentPageId = latestPage.current;
    const currentMissing = missingRef.current;
    // A hidden frame is not drawn, so it never runs its page.
    const frames = framesOnPage(currentDoc, currentPageId).filter(
      (frame) => !frame.hidden && currentMissing.get(frame.id) !== readFrameVersion(frame),
    );
    setLive((previous) => {
      const next = selectLiveFrames({
        frames,
        viewport: latestViewport.current,
        view: viewSizeRef.current,
        selected: selectionRef.current,
        entered: enteredRef.current,
        previous,
        visible: visibleRef.current,
      });
      return sameSet(previous, next) ? previous : next;
    });
  }, [readFrameVersion]);

  // At most six frames run a real page; the rest show their snapshots.
  // When stacked under the chat column, suspend live iframes so none burn VRAM while hidden.
  React.useEffect(() => {
    recomputeLiveFrames();
  }, [
    doc,
    pageId,
    missing,
    frameVersionOf,
    viewSize,
    selection,
    entered,
    visible,
    recomputeLiveFrames,
  ]);

  const nodes = React.useMemo(
    () => nodesFromCanvas(doc, pageId, selection),
    [doc, pageId, selection],
  );
  const comments = useDesignComments({
    chatId,
    doc,
    pageId,
    showPage: view.showPage,
    change,
    flush,
    flow,
    wrapper,
    live,
    versionOf,
  });
  const pageWindow = React.useCallback(
    (frameId: string) => frameIframe(wrapper.current, frameId)?.contentWindow ?? null,
    [],
  );
  const reloadPath = React.useCallback(
    (path: string, keep?: string) => {
      // A kept frame's page now shows words its earlier picture lacks, at the
      // same version. Once it leaves the live set it must not show that
      // picture: it is captured again as it leaves, or shows its skeleton.
      if (keep !== undefined) designFrameSnapshots.forget(keep);
      reloadPaths([path], keep);
    },
    [reloadPaths],
  );
  const textEdits = usePageTextEdits({
    chatId,
    doc,
    pageWindow,
    queueComment: comments.queueOnElement,
    flush,
    reload: reloadPath,
  });
  // 3c (S93, S95, S96): the person's actions on a live app frame's page.
  const { designLive } = useAppCapabilities();
  // 6a (UI m6): single board snapshot subscription per canvas, shared with all mounted component cards via context.
  const boardSnapshot = useDesignBoardSnapshot(chatId, designLive);
  const focusCanvas = React.useCallback(
    (options?: { unlessMoved?: boolean; onlyIfLost?: boolean; from?: HTMLElement | null }) => {
      requestAnimationFrame(() => {
        const host = wrapper.current;
        if (options?.unlessMoved) {
          // Focus the person moved out of the canvas meanwhile (into the composer, say) stays there;
          // focus still in a closing popover (Adopt's Cancel) is lost, and comes to the canvas (S363).
          if (!canvasFocusLost(document.activeElement, host ?? null)) return;
        }
        if (options?.onlyIfLost) {
          // 4a (S148): only focus that went nowhere, or stayed in the closing
          // popover, comes back. Focus the person moved anywhere else, inside
          // the canvas host too (a comment box, a toolbar button), stays.
          const active = document.activeElement;
          const lost =
            !active ||
            active === document.body ||
            !active.isConnected ||
            (options.from ? options.from.contains(active) : false);
          if (!lost) return;
        }
        // A plain focus straight onto the canvas region, the target ⌘Z needs after a Trash.
        host?.querySelector<HTMLElement>(".studio-canvas")?.focus({ preventScroll: true });
      });
    },
    [],
  );
  // 4b (S153, S154): a save in a running app, told once; Show fits the frames it updated.
  const savePageFrames = React.useMemo(() => framesOnPage(doc, pageId), [doc, pageId]);
  // 6c (S445, S446): offscreen snapshots for visible off-live component cards.
  const appScheme = useAppliedAppearanceScheme();
  const boardSaves = useBoardSaveGenerations(workspaceId, designLive);
  const getViewport = React.useCallback(() => latestViewport.current, []);
  const componentSnapshots = useComponentSnapshots({
    chatId,
    workspaceId,
    frames: savePageFrames,
    getViewport,
    view: viewSize,
    live,
    boardSnapshot,
    appScheme,
    saveStateOf: boardSaves.saveStateOf,
    saveVersion: boardSaves.version,
    enabled: designLive,
    hidden,
    flushCanvas: flush,
  });
  const fitSaved = React.useCallback(
    (frameIds: readonly string[]) => {
      if (frameIds.length === 0) return;
      void flow.current?.fitView({
        nodes: frameIds.map((id) => ({ id })),
        padding: 0.15,
        duration: prefersReducedMotion() ? 0 : 300,
      });
      focusCanvas();
    },
    [focusCanvas],
  );
  useAppSaveFeedback({ chatId, workspaceId, pageFrames: savePageFrames, live, fit: fitSaved });
  // 5b (S238, D1): a watched DESIGN.md changed. Only this workspace's broadcasts
  // reach the token sets, which drop that app root's cached sets and read again.
  React.useLayoutEffect(() => {
    if (!designLive) return;
    return designCanvasApi.onDesignSystemChanged((event) => {
      if (event.workspaceId === workspaceId) invalidateDesignSystemReads(event.appRoot);
    });
  }, [designLive, workspaceId]);
  // 5b (S238): main watches the DESIGN.md of every Styles frame on the page on screen, while the canvas shows.
  const stylesRoots = React.useMemo(
    () => (designLive ? stylesFrameRoots(doc.frames, pageId) : []),
    [designLive, doc.frames, pageId],
  );
  const stylesWatch = useStylesWatch(chatId, workspaceId, stylesRoots, designLive && !hidden);
  const stylesWatchFailed = React.useCallback(
    (appRoot: string) => stylesWatch.failed.has(appRoot),
    [stylesWatch.failed],
  );
  // 5b (S239): the live app frame a Styles frame with no DESIGN.md reads its variables from: the shown page's, in reading order.
  const firstLiveApp = React.useCallback(
    (appRoot: string) => firstLiveAppFrame(doc.frames, pageId, live, appRoot),
    [doc.frames, pageId, live],
  );
  // 6b (S397, m4): reactive lookup of component card frame IDs on the shown page for Styles frame Show/Focus cards.
  const componentCardFrameIds = React.useCallback(
    (appRoot: string, componentFile: string, exportName?: string): string[] => {
      const ids: string[] = [];
      for (const frame of doc.frames) {
        if (frame.kind !== "component" || frame.pageId !== pageId) continue;
        if ((frame.appRoot ?? ".") !== appRoot) continue;
        if (frame.componentFile !== componentFile) continue;
        if (exportName !== undefined && frame.exportName !== exportName) continue;
        ids.push(frame.id);
      }
      return ids;
    },
    [doc.frames, pageId],
  );
  const activateComponentCards = React.useCallback(
    async (appRoot: string, componentFile: string, exportName?: string): Promise<void> => {
      const flushed = await flush();
      if (!flushed) {
        toast.error(
          "The canvas couldn't be saved, so the component cards weren't added. Try again in a moment.",
        );
        return;
      }
      const viewSize =
        viewSizeRef.current.w >= 1 && viewSizeRef.current.h >= 1
          ? { ...viewSizeRef.current }
          : undefined;
      let answer;
      try {
        answer = await designCanvasApi.placeComponents(chatId, {
          appRoot,
          componentFile,
          ...(exportName ? { exportName } : {}),
          pageId: pageIdRef.current,
          ...(viewSize ? { viewSize } : {}),
          evenIfRemoved: true,
        });
      } catch {
        toast.error("Component cards can't be added right now.");
        return;
      }
      if ("error" in answer) {
        const message =
          answer.error === "not-found"
            ? "That component card file or export wasn't found."
            : answer.error === "full"
              ? "This page is full. Remove a frame or use another page."
              : answer.error === "no-app"
                ? "That app doesn't support live component cards."
                : "Component cards can't be added right now.";
        toast.error(message);
        return;
      }
      const targetIds = [...new Set([...answer.placed, ...answer.already])];
      if (targetIds.length === 0) {
        toast.info("No component cards found in that file.");
        return;
      }
      void designAppApi.boardStart(chatId, appRoot).catch(() => {});
      // Select every target now, not only through the pending focus effect: main's
      // companion designCanvas:focus broadcast can race the reply and must never leave
      // the previously selected Styles frame alone.
      setSelection(new Set(targetIds));
      setPendingFocus({
        ids: targetIds,
        pageId: answer.pageId,
        own: true,
        select: true,
        at: Date.now(),
      });
    },
    [chatId, flush],
  );
  useForgetRemovedFrames(chatId, doc.frames);
  // 4b (S164, S182): an app frame showing an error is red in the minimap.
  const erroring = useAnyFrameError();
  const minimapNodeClassName = React.useCallback(
    (node: DesignNode) => (erroring.has(node.id) ? "design-minimap-error" : ""),
    [erroring],
  );
  // 4c (S196, S205): kept measurements are found again on every live page's load and hot update.
  useKeptMeasureLocator({ doc, live, enabled: designLive, change });
  // 4a (S118): Inspect, a canvas tool beside Comment.
  /** The frame-leave the node context uses, read late: it is defined below. */
  const leaveFrameRef = React.useRef<(id: string) => void>(() => undefined);
  const inspect = useDesignInspect({
    chatId,
    workspaceId,
    hidden,
    doc,
    wrapper,
    live,
    focusCanvas,
    designLive,
    // 4b (S171): Edit text enters the app frame; the edit's end leaves it as the page's Esc does.
    onEditText: (frameId) => setEntered(frameId),
    leaveFrame: (frameId) => leaveFrameRef.current(frameId),
    // 4c (S197): one change, so one undo step; the id and time are fixed at the gesture.
    // The answer comes from the change's own run against the canvas's current state, not
    // the last render's document, so a second keep before a re-render is "already" (or full).
    // A save may replay the change later; only its first run answers.
    onKeepMeasure: designLive
      ? (frameId, input) => {
          const id = crypto.randomUUID();
          const at = new Date().toISOString();
          // Set inside the change, so TypeScript mustn't narrow it to null here.
          let result = null as KeepMeasureResult | null;
          change((current) => {
            const kept = keepMeasure(current, frameId, input, id, at);
            result ??= kept.result;
            return kept.doc;
          });
          // No run means the canvas isn't open to keep it.
          return result ?? "gone";
        }
      : undefined,
    onComment: (frameId, element, source) => {
      inspect.setActive(false);
      setTool("select");
      setDrawTool(null);
      comments.setActive(true);
      const sourcePath = source
        ? source.line !== undefined
          ? `${source.path}:${source.line}`
          : source.path
        : undefined;
      comments.commentOnElement(
        frameId,
        {
          selector: element.selector,
          text: element.text,
          tag: element.tag,
          rect: element.rect,
          ...(sourcePath ? { sourcePath } : {}),
        },
        { origin: "inspect" },
      );
    },
  });
  const pageActions = useAppPageActions({
    chatId,
    workspaceId,
    doc,
    latestDoc,
    flush,
    undo,
    queueOnFrame: comments.queueOnFrame,
    focusCanvas,
  });
  // 5c (S246, S336): Adopt a direction. The toast's Undo goes through this session's own history entry (S353).
  const selectFrames = React.useCallback((ids: string[]) => setSelection(new Set(ids)), []);
  const adopt = useAppAdopt({
    chatId,
    workspaceId,
    latestDoc,
    revision: doc.revision,
    announce,
    historyTop: canvas.historyTop,
    stepEntry: canvas.stepEntry,
    undoIfTop: canvas.undoIfTop,
    flush,
    select: selectFrames,
    focusCanvas,
  });
  // S345: Adopt's dim ending never undims a frame a Trash still dims, and the other way round.
  const dimmed = React.useMemo<ReadonlySet<string>>(
    () =>
      adopt.dimming.size === 0
        ? pageActions.trashing
        : pageActions.trashing.size === 0
          ? adopt.dimming
          : new Set([...pageActions.trashing, ...adopt.dimming]),
    [pageActions.trashing, adopt.dimming],
  );
  // S345: what a frame is as a direction, and whether Adopt is off for a lock (S249's 4), from the document on screen.
  // Round 1 (n5): worked out once per frame list, so a save's revision bump re-renders no node.
  const directionInfos = React.useMemo(
    () => directionInfoMap(doc.frames, designLive),
    [doc.frames, designLive],
  );
  const directionInfo = React.useCallback(
    (frameId: string): AppDirectionInfo | null => directionInfos.get(frameId) ?? null,
    [directionInfos],
  );
  // S244: Explore 3 directions adds a chip; More then puts focus in the composer. It sends nothing.
  const exploreDirections = React.useCallback(
    (frameId: string) => {
      const answer = addExploreChip({
        chatId,
        workspaceId,
        doc: latestDoc.current,
        frameId,
        announce,
      });
      return answer === "added" || answer === "already";
    },
    [chatId, workspaceId, announce],
  );
  // H7: unresolved comments owned by this chat per frame for Ready for Dev staleness.
  const unresolvedCommentsByFrame = React.useMemo(() => {
    const counts = new Map<string, number>();
    for (const comment of doc.comments ?? []) {
      if (!comment.frameId || comment.chatId !== chatId || comment.state === "resolved") continue;
      counts.set(comment.frameId, (counts.get(comment.frameId) ?? 0) + 1);
    }
    return counts;
  }, [doc.comments, chatId]);
  const unresolvedCommentCount = React.useCallback(
    (frameId: string) => unresolvedCommentsByFrame.get(frameId) ?? 0,
    [unresolvedCommentsByFrame],
  );
  const appLastSavedAt = React.useCallback(
    (appRoot: string | undefined): number | null => {
      const last = boardSaves.saveStateOf(appRoot ?? ".").lastSavedAt;
      return last > 0 ? last : null;
    },
    [boardSaves],
  );
  const lastSavedAtForFrame = React.useCallback(
    (frame: DesignFrame): number | null =>
      frame.kind === "file"
        ? fileLastChangedAt(frame.path)
        : latestSaveEpochMs(
            frameFeedback(frame.id).lastChangedEpochMs,
            appLastSavedAt(frame.appRoot),
          ),
    [fileLastChangedAt, appLastSavedAt],
  );
  const readLastSavedAtForFrame = useStableCallback(lastSavedAtForFrame);
  // H8: one-click Implement & Open PR adds/refreshes a handoff chip; never auto-sends or pushes.
  const handoffToPr = React.useCallback(
    (frameId: string) => {
      const frame = latestDoc.current.frames.find((entry) => entry.id === frameId);
      const lastSavedAtMs = frame ? readLastSavedAtForFrame(frame) : null;
      const answer = addHandoffChip({
        chatId,
        workspaceId,
        doc: latestDoc.current,
        frameId,
        lastSavedAtMs,
        announce,
      });
      return answer === "added" || answer === "replaced";
    },
    [chatId, workspaceId, announce, readLastSavedAtForFrame],
  );
  const adoptRef = React.useRef(adopt);
  React.useInsertionEffect(() => {
    adoptRef.current = adopt;
  }, [adopt]);
  const openAdopt = React.useCallback<NonNullable<DesignNodeActions["adoptDirection"]>>(
    (id, opener) => adoptRef.current.openAdopt(id, opener),
    [],
  );
  const adoptActions = React.useMemo(
    () => ({
      confirmAdopt: (onConfirmed?: () => void) => adoptRef.current.confirmAdopt(onConfirmed),
      askAidenToAdopt: () => adoptRef.current.askAidenToAdopt(),
      closeAdopt: () => adoptRef.current.closeAdopt(),
    }),
    [],
  );
  React.useInsertionEffect(() => {
    forgetTextEdits.current = textEdits.forget;
  }, [textEdits.forget]);
  const toggleComments = () => {
    const next = !comments.active;
    comments.setActive(next);
    if (!next) return;
    inspect.setActive(false);
    setTool("select");
    setDrawTool(null);
    setEntered(null);
    setSelection((current) => (current.size === 0 ? current : new Set()));
  };
  // Inspect keeps the selection (S146); frames stay selectable, not draggable.
  const toggleInspect = () => {
    const next = !inspect.active;
    inspect.setActive(next);
    if (!next) return;
    comments.setActive(false);
    setTool("select");
    setDrawTool(null);
    setEntered(null);
  };
  const changeTool = (next: CanvasTool) => {
    comments.setActive(false);
    inspect.setActive(false);
    setDrawTool(null);
    setTool(next);
  };
  const chooseDrawTool = (next: DesignDrawTool) => {
    comments.setActive(false);
    inspect.setActive(false);
    setTool("select");
    setDrawTool(next);
    setEntered(null);
    setEditing(null);
    setSelection((current) => (current.size === 0 ? current : new Set()));
  };

  // Aiden's canvas_focus: fit the frames it names once they have arrived,
  // unless the person moved around the canvas in the last few seconds.
  const lastInteraction = React.useRef(0);
  const noteInteraction = React.useCallback(() => {
    lastInteraction.current = Date.now();
  }, []);
  const [pendingFocus, setPendingFocus] = React.useState<CanvasFocusRequest | null>(null);
  const applyFocus = view.applyFocus;
  // A page change main counted (it carries a `focusId`) is the chat's page at
  // once, even when the fit is skipped or the request is too old to fit, and
  // the view's reports say this canvas has seen it. A request without one
  // (frames Aiden's turn placed on the chat's page) only fits, and only on
  // the page on screen: it is in no order with main's page changes, so it
  // could otherwise bring back a page a later change already left.
  const receiveFocus = React.useCallback(
    (request: CanvasFocusRequest) => {
      const fresh = Date.now() - request.at <= FOCUS_WAIT_MS;
      if (request.focusId !== undefined) {
        applyFocus({
          ...(request.pageId !== undefined ? { pageId: request.pageId } : {}),
          ...(request.focusId !== undefined ? { focusId: request.focusId } : {}),
        });
      }
      if (fresh) {
        setPendingFocus((current) => {
          // Preserve local select:true when main's companion designCanvas:focus broadcast
          // arrives for the same frames or a subset of them (e.g. Focus cards: main names
          // only the newly placed frames while the local request also selects `already`).
          if (
            current?.select &&
            !request.select &&
            request.ids.every((id) => current.ids.includes(id))
          ) {
            return {
              ...request,
              ids: current.ids,
              select: true,
              ...(current.keepFocus ? { keepFocus: true } : {}),
              ...(current.own ? { own: true } : {}),
            };
          }
          return request;
        });
      }
    },
    [applyFocus],
  );
  // A request that arrived while this canvas was still loading counts too.
  React.useEffect(() => {
    const early = takeCanvasFocus(chatId);
    if (early) receiveFocus(early);
  }, [chatId, receiveFocus]);
  React.useEffect(
    () =>
      designCanvasApi.onDesignCanvasFocus((payload) => {
        const parsed = canvasFocusFrom(payload);
        if (parsed?.chatId !== chatId) return;
        forgetCanvasFocus(chatId);
        receiveFocus(parsed.request);
      }),
    [chatId, receiveFocus],
  );
  const showPageOfView = view.showPage;
  // check-aiden-rules: allow no-unreasoned-state-sync reads React Flow measured node bounds and runs fitView for pending focus requests
  React.useEffect(() => {
    if (!pendingFocus) return;
    if (
      focusYieldsToPerson(pendingFocus, {
        gesture: gesture.current,
        sinceInteractionMs: Date.now() - lastInteraction.current,
        quietMs: FOCUS_QUIET_MS,
      })
    ) {
      setPendingFocus(null);
      return;
    }
    // The page the request is for: the one it names, else the one its frames are on.
    const forPage =
      pendingFocus.pageId ??
      latestDoc.current.frames.find((frame) => pendingFocus.ids.includes(frame.id))?.pageId;
    if (forPage !== undefined && forPage !== latestPage.current) {
      // Find a frame (S203) shows the frame's page and waits for it.
      if (pendingFocus.select) {
        showPageOfView(forPage);
        return;
      }
      // A fit main did not count is for the page on screen only. A counted
      // request that names no page shows its frames' page.
      if (pendingFocus.focusId === undefined || pendingFocus.pageId !== undefined)
        setPendingFocus(null);
      else showPageOfView(forPage);
      return;
    }
    // Frames Aiden just placed arrive with the next canvas read, and a canvas
    // that just opened has not measured them yet; wait briefly for both.
    // Measurements live on React Flow's internal nodes; the controlled nodes it hands back never carry them.
    const decision = resolveCanvasFocus({
      requestedIds: pendingFocus.ids,
      nodeIds: nodes.map((node) => node.id),
      hiddenIds: nodes.filter((node) => node.hidden).map((node) => node.id),
      isMeasured: (id) => (flow.current?.getInternalNode(id)?.measured?.width ?? 0) > 0,
      waitedMs: Date.now() - pendingFocus.at,
      maxWaitMs: FOCUS_WAIT_MS,
    });
    if (decision.action === "wait") {
      const timer = setTimeout(
        () => setPendingFocus((current) => (current ? { ...current } : current)),
        200,
      );
      return () => clearTimeout(timer);
    }
    setPendingFocus(null);
    if (decision.action === "drop") return;
    // Never zoom past 100 %: a single note should not fill the canvas.
    void flow.current?.fitView({
      duration: prefersReducedMotion() ? 0 : 300,
      padding: 0.2,
      maxZoom: 1,
      ...(decision.ids.length > 0 ? { nodes: decision.ids.map((id) => ({ id })) } : {}),
    });
    // The page change cleared the selection; Find's frame is selected now (S203).
    if (pendingFocus.select && decision.ids.length > 0) {
      setSelection(new Set(decision.ids));
      if (!pendingFocus.keepFocus) focusCanvas();
    }
  }, [pendingFocus, nodes, showPageOfView, focusCanvas]);

  // Find a frame (⌘F, S192, S204): the popover, and showing what it found.
  const [findOpen, setFindOpen] = React.useState(false);
  const [findRequest, setFindRequest] = React.useState(0);
  // The frame ⌥ is measuring on shows Inspect's lines, not its kept ones (S198).
  const measuringFrameId = inspect.measuringFrameId;
  const keptHiddenFor = React.useMemo<ReadonlySet<string>>(
    () => new Set(measuringFrameId ? [measuringFrameId] : []),
    [measuringFrameId],
  );
  const findAvailable = designLive && presentation === null && !hidden;
  const openFind = React.useCallback(() => {
    setFindOpen(true);
    setFindRequest((current) => current + 1);
  }, []);
  useOptionalCommandHandler("designCanvas.find", openFind, findAvailable);
  // Radix portals sit outside the region's inert, so the popover closes with the canvas.
  // check-aiden-rules: allow no-unreasoned-state-sync closes portaled Radix Find popover when canvas becomes inert/hidden
  React.useEffect(() => {
    if (!findAvailable) setFindOpen(false);
  }, [findAvailable]);
  const showFrame = React.useCallback(
    (frameId: string, options: { keepFocus?: boolean } = {}) => {
      const frame = latestDoc.current.frames.find((entry) => entry.id === frameId);
      if (!frame) return;
      // The person asked for it: it skips the quiet wait Aiden's focus keeps (own).
      setPendingFocus({
        ids: [frameId],
        pageId: frame.pageId,
        own: true,
        select: true,
        ...(options.keepFocus ? { keepFocus: true as const } : {}),
        at: Date.now(),
      });
      announce(`Showing ${designItemName(frame)}`);
    },
    [announce],
  );

  const onNodesChange = (changes: NodeChange<DesignNode>[]) => {
    const selects = changes.filter((entry) => entry.type === "select");
    if (selects.length > 0) {
      setSelection((current) => {
        const next = new Set(current);
        for (const entry of selects) {
          if (entry.selected) next.add(entry.id);
          else next.delete(entry.id);
        }
        return sameSet(current, next) ? current : next;
      });
    }
    const edits = changes.filter((entry) => entry.type !== "select");
    if (edits.length === 0) return;
    // A drag that ends drops each item in the group or artboard under it.
    const dropped = edits.flatMap((entry) =>
      entry.type === "position" && entry.dragging === false ? [entry.id] : [],
    );
    // A snapshot: a replay after a save conflict must resize as the drag did, after the modes are gone.
    const modes = resizeModes.current.size > 0 ? new Map(resizeModes.current) : undefined;
    // One undo step per drag or resize, taken by its first change that alters the canvas.
    const step = gestureEdit(gesture, edits, (current) => {
      const next = applyNodeChanges(current, edits, modes);
      return dropped.length > 0 ? regroupFrames(next, dropped) : next;
    });
    change(step.mutate, { record: step.record });
    // xyflow's last change of a resize is its `resizing: false` one (S89).
    for (const entry of edits) {
      if (
        entry.type !== "dimensions" ||
        entry.resizing !== false ||
        !resizeModes.current.delete(entry.id)
      )
        continue;
      setActiveResize((current) => (current?.frameId === entry.id ? null : current));
    }
  };

  const removeFrames = React.useCallback(
    (ids: string[]) => {
      if (ids.length === 0) return;
      change((current) =>
        applyNodeChanges(
          current,
          ids.map((id) => ({ type: "remove" as const, id })),
        ),
      );
      setSelection((current) => {
        const next = new Set([...current].filter((id) => !ids.includes(id)));
        return sameSet(current, next) ? current : next;
      });
      setEntered((current) => (current !== null && ids.includes(current) ? null : current));
    },
    [change],
  );

  /** Adds a frame of the person's to the page on screen, beside what is in view. */
  const add = (frame: Omit<PlaceFrameInput, "pageId">): string | null => {
    const page = latestPage.current;
    const current = latestViewport.current;
    const zoom = current.zoom || 1;
    const view = {
      x: -current.x / zoom,
      y: -current.y / zoom,
      w: viewSize.w / zoom,
      h: viewSize.h / zoom,
    };
    // The id is fixed up front: an edit replayed after a save conflict places the same frame.
    const id = crypto.randomUUID();
    let placed = false;
    change((latest) => {
      const result = placeFrame(latest, { ...frame, pageId: page }, view, () => id);
      if ("error" in result) return latest;
      placed = true;
      return result.doc;
    });
    if (!placed) {
      toast.error("This canvas is full. Remove a frame to add another.");
      return null;
    }
    setSelection(new Set([id]));
    return id;
  };

  /** Places an item a drawing tool made, at its own box, in the group or artboard it was drawn in. */
  const createDrawn = (
    input: Omit<PlaceFrameInput, "pageId">,
    options: { edit?: boolean } = {},
  ): string | null => {
    const page = latestPage.current;
    const id = crypto.randomUUID();
    let placed = false;
    change((latest) => {
      const holder = isDesignContainer(input.kind)
        ? undefined
        : containerAt(latest, page, {
            x: input.x ?? 0,
            y: input.y ?? 0,
            w: input.w,
            h: input.h,
          });
      const result = placeFrame(
        latest,
        { ...input, pageId: page, ...(holder ? { groupId: holder.id } : {}) },
        { x: 0, y: 0, w: 0, h: 0 },
        () => id,
      );
      if ("error" in result) return latest;
      placed = true;
      return result.doc;
    });
    if (!placed) {
      toast.error("This page is full. Remove something to draw more.");
      return null;
    }
    setSelection(new Set([id]));
    if (options.edit) setEditing(id);
    return id;
  };

  const attachAt = React.useCallback((point: DesignPoint, except?: string) => {
    const current = latestDoc.current;
    return attachTargetAt(current, latestPage.current, point, new Set(except ? [except] : []))?.id;
  }, []);

  const moveEnd = React.useCallback(
    (id: string, index: 0 | 1, point: DesignPoint) =>
      change((current) => {
        const frame = current.frames.find((entry) => entry.id === id);
        if (!frame?.ends) return current;
        const other = frame.ends[index === 0 ? 1 : 0];
        const target = attachTargetAt(current, frame.pageId, point, new Set([id]))?.id;
        // An end dropped on the frame the other end is on stays free, so the line never loops.
        const end: DesignConnectorEnd = {
          x: Math.round(point.x),
          y: Math.round(point.y),
          ...(target && target !== other.frameId ? { frameId: target } : {}),
        };
        const ends: [DesignConnectorEnd, DesignConnectorEnd] =
          index === 0 ? [end, other] : [other, end];
        const frames = current.frames.map((entry) =>
          entry.id === id ? { ...entry, ends } : entry,
        );
        return syncConnectors({ ...current, frames });
      }),
    [change],
  );

  const drawing = useDesignDrawing({
    tool: drawTool,
    onDone: () => setDrawTool(null),
    flow,
    wrapper,
    create: createDrawn,
    attachAt,
  });

  const pick = async (kind: "file" | "image") => {
    let answer: Awaited<ReturnType<typeof designCanvasApi.pickDesignFile>>;
    try {
      answer = await designCanvasApi.pickDesignFile(chatId, kind);
    } catch {
      toast.error(PICK_ERRORS.unavailable);
      return;
    }
    if ("cancelled" in answer) return;
    if ("error" in answer) {
      toast.error(PICK_ERRORS[answer.error]);
      return;
    }
    const title = basename(answer.path);
    if (kind === "file") {
      add({
        kind: "file",
        title,
        path: answer.path,
        designWidth: DESIGN_DEFAULT_WIDTH,
        w: 640,
        h: 436,
        createdBy: "person",
      });
    } else {
      add({ kind: "image", title, path: answer.path, w: 320, h: 240, createdBy: "person" });
    }
  };

  const onPage = (action: DesignPageAction) => {
    switch (action.type) {
      case "show":
        // Only this chat's view moves: nothing is saved, and it is no undo step.
        view.showPage(action.id);
        return;
      case "add": {
        // The id is fixed up front so an edit replayed after a save conflict adds the same page.
        const id = crypto.randomUUID();
        const after = pageId;
        let added = false;
        change((current) => {
          const next = addPage(current, id, undefined, after);
          added = next !== current;
          return next;
        });
        if (added) view.showPage(id);
        return;
      }
      case "rename":
        change((current) => renamePage(current, action.id, action.name));
        return;
      case "duplicate": {
        const copyId = crypto.randomUUID();
        const ids: string[] = [];
        let made = true;
        change((current) => {
          let index = 0;
          const next = duplicatePage(
            current,
            action.id,
            copyId,
            () => (ids[index++] ??= crypto.randomUUID()),
          );
          made = next !== current;
          return next;
        });
        if (!made) toast.error("This canvas is full. Remove some frames to copy this page.");
        else view.showPage(copyId);
        return;
      }
      case "move":
        change((current) => movePage(current, action.id, action.step));
        return;
      case "delete": {
        const at = doc.pages.findIndex((page) => page.id === action.id);
        const name = doc.pages[at]?.name ?? "Page";
        // The chat looking at the page goes to the one before it (the next, for the first).
        const neighbour = doc.pages[at > 0 ? at - 1 : at + 1]?.id;
        const shown = action.id === pageId;
        change((current) => deletePage(current, action.id));
        if (shown && neighbour !== undefined) view.showPage(neighbour);
        toast(`Deleted "${name}"`, {
          action: {
            label: "Undo",
            onClick: () => {
              undo();
              if (shown) view.showPage(action.id);
            },
          },
        });
        return;
      }
    }
  };

  // 3b (S87): Add ▸ Page from app…; main places on the page on screen, after the pending save lands.
  const pageIdRef = React.useRef(pageId);
  const viewSizeRef = React.useRef(viewSize);
  React.useInsertionEffect(() => {
    pageIdRef.current = pageId;
    viewSizeRef.current = viewSize;
  }, [pageId, viewSize]);
  const appRoutes = React.useMemo<AppRouteSource>(
    () => ({
      load: (appRoot) =>
        designCanvasApi.getDesignAppRoutes(chatId, appRoot === undefined ? {} : { appRoot }),
      place: appRoutePlacer({
        flush,
        place: (request) => designCanvasApi.placeDesignAppRoute(chatId, request),
        pageId: () => pageIdRef.current,
        viewSize: () =>
          viewSizeRef.current.w >= 1 && viewSizeRef.current.h >= 1
            ? { ...viewSizeRef.current }
            : undefined,
      }),
    }),
    [chatId, flush],
  );
  const componentCards = React.useMemo<ComponentCardSource>(
    () => ({
      load: async (appRoot) => {
        const [statusResult, discovery] = await Promise.all([
          designAppApi.status(chatId).catch(() => null),
          designAppApi.components(chatId, appRoot),
        ]);
        const seen = new Set<string>();
        const apps: { appRoot: string; label: string }[] = [];
        const addApp = (root: string, frameworkLabel?: string) => {
          if (seen.has(root)) return;
          seen.add(root);
          const rootText = designAppRootText(root);
          apps.push({
            appRoot: root,
            label: frameworkLabel ? `${frameworkLabel} · ${rootText}` : rootText,
          });
        };
        for (const candidate of statusResult?.candidates ?? [])
          addApp(candidate.appRoot, candidate.frameworkLabel);
        for (const app of statusResult?.apps ?? []) addApp(app.appRoot, app.frameworkLabel);
        if (discovery.appRoot) addApp(discovery.appRoot);
        return { apps, discovery };
      },
      place: componentCardPlacer({
        flush,
        place: async (request) => {
          const answer = await designCanvasApi.placeComponents(chatId, request);
          if ("placed" in answer && (answer.placed.length > 0 || answer.already.length > 0)) {
            void designAppApi.boardStart(chatId, request.appRoot).catch(() => {});
          }
          return answer;
        },
        pageId: () => pageIdRef.current,
        viewSize: () =>
          viewSizeRef.current.w >= 1 && viewSizeRef.current.h >= 1
            ? { ...viewSizeRef.current }
            : undefined,
      }),
      askAiden: (appRoot) => {
        addDesignElementChip(chatId, workspaceId, {
          kind: "components",
          id: `components-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
          appRoot,
        });
      },
    }),
    [chatId, flush, workspaceId],
  );

  // 5b (S235): Add ▸ Styles frame. The ticket is taken at the click; a page
  // change, another chat or workspace, the canvas hidden, AIDEN_DESIGN_LIVE=0 or
  // an unmount since drops the late answer, and nothing is placed.
  const stylesTicket = React.useRef(0);
  React.useLayoutEffect(
    () => () => {
      stylesTicket.current += 1;
    },
    [chatId, pageId, workspaceId, hidden, designLive],
  );
  const addStyles = React.useCallback(
    async (appRoot: string) => {
      if (hidden || !designLive) return;
      const ticket = stylesTicket.current;
      const pageAt = pageIdRef.current;
      const current = () => stylesTicket.current === ticket;
      const saved = await flush().catch(() => false);
      if (!current()) return;
      if (saved !== true) {
        toast.error(STYLES_ERRORS.unsaved);
        return;
      }
      let answer: Awaited<ReturnType<typeof designCanvasApi.placeStyles>>;
      try {
        answer = await designCanvasApi.placeStyles(chatId, { appRoot, pageId: pageAt });
      } catch {
        if (current()) toast.error(STYLES_ERRORS.unavailable);
        return;
      }
      if (!current()) return;
      if ("error" in answer) toast.error(STYLES_ERRORS[answer.error] ?? STYLES_ERRORS.unavailable);
      // A new frame is shown and focused by main; the one already there is shown here too.
      else if ("already" in answer) showFrame(answer.already);
    },
    [chatId, flush, showFrame, hidden, designLive],
  );

  const onAdd = (kind: DesignAddKind) => {
    if (kind === "note") {
      const id = add({
        kind: "note",
        title: "Note",
        text: "",
        w: 240,
        h: 160,
        createdBy: "person",
      });
      if (id !== null) setAutoFocusId(id);
    } else if (kind === "group") {
      add({ kind: "group", title: "Group", w: 640, h: 400, createdBy: "person" });
    } else {
      void pick(kind);
    }
  };

  // Tidy up (⇧T, S193): one undo step, and none when nothing moves.
  // 4c (S197, S210): a removal is one undo step, said in the canvas's live region.
  const removeKept = (frameId: string, id: string) => {
    change((current) => removeMeasure(current, frameId, id));
    announce("Removed the measurement.");
  };
  const tidy = () => {
    const page = latestPage.current;
    const selected = [...selection];
    let result: { moved: number; locked: number } = { moved: 0, locked: 0 };
    change((current) => {
      const tidied = tidyUp(current, { pageId: page, selection: selected });
      result = tidied;
      return tidied.doc;
    });
    if (result.moved === 0) {
      announce("Nothing to tidy up.");
      return;
    }
    const frames = `Tidied up ${result.moved} frame${result.moved === 1 ? "" : "s"}`;
    announce(result.locked > 0 ? `${frames} · ${result.locked} locked stayed` : frames);
  };

  // 5a (S224, S225): Check consistency. The ticket is taken here, at the
  // gesture, before anything waits; the page, its frames and why one can't be
  // checked come from the canvas, never from a page's answer.
  const consistency = useConsistencyResults(chatId, workspaceId, pageId);
  const [checking, setChecking] = React.useState(false);
  const latestCheck = React.useRef<ConsistencyTicket | null>(null);
  const latestLive = React.useRef(live);
  React.useInsertionEffect(() => {
    latestLive.current = live;
  }, [live]);
  // Check again repeats the page's last check (S224): one frame's, or the page's.
  const lastCheck = React.useRef(new Map<string, readonly string[] | "page">());
  const checkConsistency = (frameIds: readonly string[] | "page") => {
    const ticket = consistencyTicket(chatId, workspaceId, latestPage.current);
    lastCheck.current.set(latestPage.current, frameIds);
    const doc = latestDoc.current;
    const zoomedOut = (latestViewport.current.zoom || 1) < DESIGN_LIVE_MIN_ZOOM;
    const liveNow = latestLive.current;
    latestCheck.current = ticket;
    setPanel({ open: true, tab: "consistency" });
    setChecking(true);
    void runConsistencyCheck({
      ticket,
      doc,
      frameIds,
      person: true,
      api: designCanvasApi,
      skippedReason: (frame): SkippedReason | null => {
        const feedback = frameFeedback(frame.id);
        if (feedback.error && !feedback.errorHidden) return "error";
        if (zoomedOut) return "zoomed-out";
        if (!liveNow.has(frame.id)) return "not-live";
        // Live, but no page is showing: the app is stopped, starting or waiting to be allowed.
        if (!frameProbe(frame.id)) return "stopped";
        return null;
      },
    }).then(
      (found) => {
        if (latestCheck.current === ticket) setChecking(false);
        if (found) announce(consistencyAnnouncement(found));
      },
      () => {
        if (latestCheck.current === ticket) setChecking(false);
      },
    );
  };
  const stableCheckConsistency = useStableCallback(checkConsistency);
  const checkFrameConsistency = React.useCallback(
    (id: string) => stableCheckConsistency([id]),
    [stableCheckConsistency],
  );
  const checkAgain = () => {
    const last = lastCheck.current.get(latestPage.current) ?? "page";
    const onPage = (id: string) =>
      latestDoc.current.frames.some(
        (frame) => frame.id === id && frame.pageId === latestPage.current,
      );
    checkConsistency(last !== "page" && last.some(onPage) ? last.filter(onPage) : "page");
  };
  // A page change, or the canvas going, drops a running check before the next
  // paint, so a late reply can't land on the new page and its tab can check at once.
  React.useLayoutEffect(
    () => () => {
      invalidateConsistencyChecks(chatId);
      latestCheck.current = null;
      setChecking(false);
    },
    [chatId, pageId],
  );
  // The canvas remounts per workspace, so a move is seen here, at mount (N2).
  React.useLayoutEffect(() => noteConsistencyWorkspace(chatId, workspaceId), [chatId, workspaceId]);
  // Show: the frame, then its example outlined for 3 s; nothing is changed or
  // saved, and keyboard focus stays on Show, in the panel. A frame that wasn't
  // live, or whose page is still loading, gets its outline when its page says
  // it's ready, within those 3 s: a post before then reaches no bridge.
  const highlightClear = React.useRef<{
    frameId: string;
    timer: number;
    stopWaiting: () => void;
  } | null>(null);
  const clearHighlight = () => {
    const current = highlightClear.current;
    if (!current) return;
    window.clearTimeout(current.timer);
    current.stopWaiting();
    highlightClear.current = null;
    frameProbe(current.frameId)?.post({ type: "highlight", clear: true });
  };
  const showExample = (example: OffScaleExample) => {
    clearHighlight();
    showFrame(example.frameId, { keepFocus: true });
    const highlight = {
      type: "highlight" as const,
      commentId: "aiden-consistency",
      selector: example.selector,
    };
    frameProbe(example.frameId)?.post(highlight);
    const stopWaiting = onFrameEvent(example.frameId, (event) => {
      if (event.type === "ready") frameProbe(example.frameId)?.post(highlight);
    });
    highlightClear.current = {
      frameId: example.frameId,
      timer: window.setTimeout(clearHighlight, 3000),
      stopWaiting,
    };
  };
  const stableClearHighlight = useStableCallback(clearHighlight);
  React.useEffect(() => () => stableClearHighlight(), [stableClearHighlight]);
  const titleOfFrame = (frameId: string) => {
    const frame = latestDoc.current.frames.find((entry) => entry.id === frameId);
    return frame ? designItemName(frame) : "a frame";
  };

  // Copy as image (⇧⌘C, S194): the selection as drawn, or the whole view.
  const copyImage = () => {
    // Taken now, at the keystroke (or the click), before anything waits.
    const region = wrapper.current?.querySelector<HTMLElement>(".studio-canvas");
    if (!region) return;
    const selectedIds = [...selection];
    void copyCanvasImage({ canvas: region, selectedIds, api: designCanvasApi }).then((outcome) => {
      if (outcome === "copied") toast.success("Copied as an image.");
      else if (outcome === "clipped") toast.success("Copied the part on screen as an image.");
      else if (outcome === "off-screen")
        toast(
          `The selection isn't on screen. Press ${isMacPlatform() ? "⇧2" : "Shift+2"} to show it, then copy again.`,
        );
      else toast.error("The canvas couldn't be copied.");
    });
  };

  const resolveKey = (event: CanvasKeyEvent, context: { editable: boolean }) => {
    if (presentation) {
      const key = presentationKey(event);
      if (key === "exit") stopPresenting();
      else if (key !== null) step(key);
      // While presenting, the canvas's own keys (tools, zoom) do nothing.
      return true;
    }
    const command = resolveDesignCanvasKey(event, {
      editable: context.editable,
      platform: isMacPlatform() ? "darwin" : "other",
    });
    if (!command) return false;
    switch (command.type) {
      case "undo":
        if (!textEdits.undo()) undo();
        return true;
      case "redo":
        if (!textEdits.redo()) redo();
        return true;
      case "duplicate":
        // 3c (S94): one live app frame alone duplicates its page as a variant.
        if (designLive && selection.size === 1) {
          const [only] = [...selection];
          if (doc.frames.find((frame) => frame.id === only)?.kind === "app") {
            pageActions.duplicateAppPage(only!);
            return true;
          }
        }
        if (selection.size > 0) {
          const selected = [...selection];
          // 5b (S235): a Styles frame is one per app root on a page, so ⌘D of
          // only Styles frames copies nothing and points at the ones already here.
          const tried = duplicateFrames(doc, selected, () => "");
          if (tried.doc === doc && tried.existing.length > 0) {
            setSelection(new Set(tried.existing));
            announce("Already on this page");
            return true;
          }
          // Ids are kept across calls so an edit replayed after a save conflict makes the same copies.
          const ids: string[] = [];
          change((current) => {
            let index = 0;
            return duplicateFrames(current, selected, () => (ids[index++] ??= crypto.randomUUID()))
              .doc;
          });
        }
        return true;
      case "delete": {
        if (selection.size === 0) return false;
        removeFrames([...selection]);
        // The focused frame is going; keys stay with the canvas, so ⌘Z can bring it back.
        const region = wrapper.current?.querySelector<HTMLElement>(".studio-canvas");
        requestAnimationFrame(() => {
          if (region && !region.contains(document.activeElement))
            region.focus({ preventScroll: true });
        });
        return true;
      }
      case "fitSelection":
        void flow.current?.fitView({
          duration: 0,
          padding: 0.2,
          ...(selection.size > 0 ? { nodes: [...selection].map((id) => ({ id })) } : {}),
        });
        return true;
      case "enter": {
        // While inspecting, Enter is Inspect's and never enters a frame (S146).
        if (inspect.active) return inspect.enter(selection);
        if (drawing.finish()) return true;
        // Enter does what a double-click does: a selected page or artifact takes input,
        // and text, a shape's label or a note takes typing.
        if (selection.size !== 1) return false;
        const [id] = selection;
        const frame = doc.frames.find((entry) => entry.id === id);
        if (frame?.kind === "text" || frame?.kind === "shape") {
          setEditing(frame.id);
          return true;
        }
        if (frame?.kind === "note") {
          setAutoFocusId(frame.id);
          return true;
        }
        // 5b (S242): a Styles frame is entered like an app frame; it then moves focus into its first section.
        // 6a (UI M1): a component card is entered when it has a live mounted page.
        if (
          !frame ||
          (frame.kind !== "file" &&
            frame.kind !== "artifact" &&
            frame.kind !== "app" &&
            frame.kind !== "component" &&
            frame.kind !== "styles")
        ) {
          return false;
        }
        if (frame.kind === "file" && missing.get(frame.id) === frameVersionOf(frame)) return false;
        if (frame.kind === "component" && (frame.locked || !frameProbe(frame.id))) return false;
        setEntered(frame.id);
        return true;
      }
      case "rename": {
        if (selection.size !== 1) return false;
        const [id] = selection;
        setRenaming(id ?? null);
        return true;
      }
      case "addNote":
        onAdd("note");
        return true;
      case "comment":
        toggleComments();
        return true;
      case "inspect":
        if (!designLive) return false;
        toggleInspect();
        return true;
      case "panel":
        setPanel((current) => ({ ...current, open: !current.open }));
        return true;
      case "tidy":
        if (!designLive) return false;
        tidy();
        return true;
      case "copyImage":
        if (!designLive || entered !== null || hidden) return false;
        copyImage();
        return true;
      case "draw":
        chooseDrawTool(command.tool);
        return true;
      case "escape":
        if (inspect.escape()) return true;
        if (comments.escape()) return true;
        if (drawing.finish()) return true;
        if (drawTool !== null) setDrawTool(null);
        else if (entered !== null) setEntered(null);
        else if (selection.size > 0) setSelection(new Set());
        else return false;
        return true;
      default:
        // The shared canvas keys (tools, zoom, minimap) are the canvas's own.
        return false;
    }
  };

  // The side panel's edits go through the same paths as a drag on the canvas,
  // so a moved artboard carries its items and arrows follow what they join.
  const moveTo = React.useCallback(
    (id: string, x: number, y: number) =>
      change((current) =>
        applyNodeChanges(current, [{ type: "position", id, position: { x, y } }]),
      ),
    [change],
  );
  const resizeTo = React.useCallback(
    (id: string, w: number, h: number) =>
      change((current) =>
        applyNodeChanges(current, [
          { type: "dimensions", id, dimensions: { width: w, height: h }, setAttributes: true },
        ]),
      ),
    [change],
  );
  const reorder = React.useCallback(
    (id: string, targetId: string, place: DesignLayerPlace) =>
      change((current) => reorderLayer(current, id, targetId, place)),
    [change],
  );
  const stepOrder = React.useCallback(
    (id: string, direction: "forward" | "backward") =>
      change((current) => stepLayer(current, id, direction)),
    [change],
  );

  const readSource = React.useCallback(
    // A frame added a moment ago is not saved yet, and main reads the saved canvas;
    // while it can't be saved, main's copy is older than the screen, so it isn't asked.
    async (frameId: string): Promise<DesignFrameSourceResult> => {
      const saved = await flush().catch(() => false);
      if (!saved) return { error: "unsaved" };
      return designCanvasApi.designFrameSource(chatId, frameId);
    },
    [chatId, flush],
  );

  const download = React.useCallback(
    (id: string, format: DesignExportFormat) => {
      // Main exports what is saved, so a frame added a moment ago is saved first.
      const isComponent = latestDoc.current.frames.find((f) => f.id === id)?.kind === "component";
      void (async () => {
        const saved = await flush().catch(() => false);
        if (!saved) {
          toast.error(EXPORT_ERRORS.unsaved);
          return;
        }
        const result = await designCanvasApi
          .exportDesignFrame(chatId, id, format, readDesignArtifactTheme(true))
          .catch(() => ({ error: "failed" as const }));
        if ("saved" in result)
          toast.success(
            format === "source" ? "Saved the original file." : `Saved the ${format.toUpperCase()}.`,
          );
        else if ("error" in result) {
          toast.error(
            result.error === "app-not-running" && isComponent
              ? "Start the component board to download this card."
              : EXPORT_ERRORS[result.error],
          );
        }
      })();
    },
    [chatId, flush],
  );

  /**
   * Present: the canvas fills the window and walks through the page's frames
   * in reading order. With `single`, it shows just one frame (Open full
   * window), which takes input like an entered frame.
   */
  function present(fromId: string | null, options: { single?: boolean } = {}) {
    const current = latestDoc.current;
    const ids =
      options.single && fromId
        ? [fromId]
        : presentationOrder(framesOnPage(current, latestPage.current));
    if (ids.length === 0) {
      toast("There's nothing on this page to present yet.");
      return;
    }
    const index = Math.max(0, fromId ? ids.indexOf(fromId) : 0);
    comments.setActive(false);
    inspect.setActive(false);
    setDrawTool(null);
    setEditing(null);
    setRenaming(null);
    setSelection((selected) => (selected.size === 0 ? selected : new Set()));
    const frame = current.frames.find((entry) => entry.id === ids[index]);
    setEntered(
      options.single && (frame?.kind === "file" || frame?.kind === "artifact") ? frame.id : null,
    );
    setPresentation({
      ids,
      index,
      single: options.single === true,
      restore: latestViewport.current,
    });
  }

  const stablePresent = useStableCallback(present);

  function step(to: "next" | "previous" | "first" | "last") {
    setPresentation((current) => {
      if (!current) return current;
      const last = current.ids.length - 1;
      const index =
        to === "first"
          ? 0
          : to === "last"
            ? last
            : Math.min(last, Math.max(0, current.index + (to === "next" ? 1 : -1)));
      return index === current.index ? current : { ...current, index };
    });
    // A frame entered on one slide isn't entered on the next (Open full window's single frame stays entered).
    if (!presentation?.single) setEntered(null);
  }

  function stopPresenting() {
    const current = presentation;
    if (!current) return;
    setPresentation(null);
    setEntered(null);
    latestViewport.current = current.restore;
    void flow.current?.setViewport(current.restore, { duration: 0 });
    recomputeLiveFrames();
    componentSnapshots.notifyViewportChange();
    requestAnimationFrame(() =>
      wrapper.current?.querySelector<HTMLElement>(".studio-canvas")?.focus({ preventScroll: true }),
    );
  }

  // Each step fits its frame to the window, once the window-filling layout has been measured.
  const presentedId = presentation ? presentation.ids[presentation.index] : null;
  // Fitting the view is not enough on its own: a neighbour close by would still show.
  const shownNodes = React.useMemo(() => {
    if (!presentedId) return nodes;
    const shown = presentedFrameIds(doc, presentedId);
    return nodes.filter((node) => shown.has(node.id));
  }, [nodes, doc, presentedId]);
  React.useEffect(() => {
    if (!presentedId || viewSize.w === 0) return;
    const frame = requestAnimationFrame(() => {
      const instance = flow.current;
      if (!instance) return;
      // Set straight away rather than through fitView, which waits for the next
      // node update and could land after Exit has put the canvas back.
      const bounds = { ...instance.getNodesBounds([presentedId]) };
      // A page, artifact, image, live app or component card is shown without its title row (design-canvas.css).
      const kind = latestDoc.current.frames.find((frame) => frame.id === presentedId)?.kind;
      if (
        (kind === "file" ||
          kind === "artifact" ||
          kind === "image" ||
          kind === "app" ||
          kind === "component") &&
        bounds.height > DESIGN_FRAME_HEADER_PX
      ) {
        bounds.y += DESIGN_FRAME_HEADER_PX;
        bounds.height -= DESIGN_FRAME_HEADER_PX;
      }
      if (bounds.width > 0 && bounds.height > 0) {
        const fitted = getViewportForBounds(
          bounds,
          viewSize.w,
          viewSize.h,
          CANVAS_MIN_ZOOM,
          4,
          0.06,
        );
        void instance.setViewport(fitted, { duration: prefersReducedMotion() ? 0 : 350 });
      }
      wrapper.current?.querySelector<HTMLElement>(".studio-canvas")?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [presentedId, viewSize]);
  // A frame that goes away (Aiden removed it, say) ends a presentation that is only it.
  React.useEffect(() => {
    if (
      presentation &&
      presentation.ids.every((id) => !doc.frames.some((frame) => frame.id === id))
    )
      stopPresenting();
  });

  const update = React.useCallback<DesignNodeActions["update"]>(
    (id, patch, { record }) =>
      change(
        (current) => {
          let changed = false;
          const frames = current.frames.map((frame): DesignFrame => {
            if (frame.id !== id) return frame;
            const keys = Object.keys(patch) as (keyof typeof patch)[];
            if (keys.every((key) => frame[key] === patch[key])) return frame;
            changed = true;
            const next: Record<string, unknown> = { ...frame };
            for (const key of keys) {
              if (patch[key] === undefined) delete next[key];
              else next[key] = patch[key];
            }
            return next as DesignFrame;
          });
          return changed ? { ...current, frames } : current;
        },
        { record },
      ),
    [change],
  );

  // H7: Ready for Dev toggle & re-confirmation on eligible frames.
  const toggleReadyForDev = React.useCallback(
    (id: string) => {
      const frame = latestDoc.current.frames.find((entry) => entry.id === id);
      if (!frame || !canMarkReadyForDev(frame.kind) || frame.locked) return;
      if (frame.readyForDev) {
        update(id, { readyForDev: undefined }, { record: true });
        announce(`Cleared ready for dev on ${designItemName(frame)}`);
      } else {
        update(id, { readyForDev: createReadyForDev(frame, "person") }, { record: true });
        announce(`Marked ${designItemName(frame)} ready for dev`);
      }
    },
    [update, announce],
  );
  const reconfirmReadyForDev = React.useCallback(
    (id: string) => {
      const frame = latestDoc.current.frames.find((entry) => entry.id === id);
      if (!frame || !canMarkReadyForDev(frame.kind) || frame.locked) return;
      update(id, { readyForDev: createReadyForDev(frame, "person") }, { record: true });
      announce(`Re-confirmed ${designItemName(frame)} ready for dev`);
    },
    [update, announce],
  );

  // Tweaks: a picture of a frame as it shows now, for its versions. The
  // floating Tweaks panel steps aside while it is taken, and only the part of
  // the frame on the canvas is kept.
  const capturing = React.useRef(0);
  const captureFrame = React.useCallback(async (frameId: string): Promise<string | null> => {
    const region = wrapper.current;
    const iframe = frameIframe(region, frameId);
    if (!region || !iframe || document.visibilityState === "hidden") return null;
    // Pictures may overlap; the floating panel comes back once the last is taken.
    capturing.current += 1;
    region.setAttribute("data-capturing", "");
    try {
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const frameBox = iframe.getBoundingClientRect();
      const view = region.getBoundingClientRect();
      const x = Math.max(frameBox.left, view.left);
      const y = Math.max(frameBox.top, view.top);
      const width = Math.min(frameBox.right, view.right) - x;
      const height = Math.min(frameBox.bottom, view.bottom) - y;
      if (width < 8 || height < 8) return null;
      const shot = await designCanvasApi.captureDesignFrame({ x, y, width, height });
      return "dataUrl" in shot ? shot.dataUrl : null;
    } catch {
      return null;
    } finally {
      capturing.current -= 1;
      if (capturing.current === 0) region.removeAttribute("data-capturing");
    }
  }, []);

  const undoTweakDefaults = React.useCallback(
    async (frameId: string, path: string, values: Record<string, string>, undoId: string) => {
      const answer = await designCanvasApi
        .undoBakeDesignTweaks(chatId, frameId, undoId)
        .catch(() => null);
      if (answer?.ok) {
        const latest = latestDoc.current.frames.find((entry) => entry.id === frameId);
        update(frameId, { tweaks: tweaksAfterBakeUndo(latest?.tweaks, values) }, { record: true });
        reloadPaths([path]);
        toast("Put the page's file back as it was.");
      } else {
        toast.error(
          answer?.reason === "changed"
            ? "The file changed since, so it was left as it is."
            : "The file couldn't be put back.",
        );
      }
    },
    [chatId, update, reloadPaths],
  );

  // One Make default per frame at a time: a second press while the first is
  // writing would only find the file already changed.
  const baking = React.useRef(new Set<string>());
  const makeTweaksDefault = React.useCallback(
    (frameId: string) => {
      const frame = latestDoc.current.frames.find((entry) => entry.id === frameId);
      if (frame?.kind !== "file" || !frame.path || !frame.tweaks || baking.current.has(frameId))
        return;
      const { path, tweaks: values } = frame;
      baking.current.add(frameId);
      void (async () => {
        // Main reads the frame from the saved canvas.
        const saved = await flush().catch(() => false);
        if (!saved) {
          toast.error("The canvas couldn't be saved, so the page's file wasn't changed.");
          return;
        }
        const result = await designCanvasApi
          .bakeDesignTweaks(chatId, frameId, values)
          .catch(() => null);
        if (!result?.ok) {
          toast.error(BAKE_ERRORS[result?.reason ?? "failed"] ?? BAKE_ERRORS.failed);
          return;
        }
        const { undoId } = result;
        const latest = latestDoc.current.frames.find((entry) => entry.id === frameId);
        // Reset (or a control moved back to its default) while the file was
        // being written: the file would bring that value straight back, so
        // the write is undone and the frame keeps what it shows now.
        if (latest && tweaksTakenBackDuringBake(latest.tweaks, values, result.written)) {
          const undone = await designCanvasApi
            .undoBakeDesignTweaks(chatId, frameId, undoId)
            .catch(() => null);
          if (undone?.ok) {
            reloadPaths([path]);
            toast(
              "The values changed while they were being written, so the page's file was left as it was.",
            );
            return;
          }
          // Another write landed first, so the file keeps the new defaults;
          // the frame keeps what the person set by pinning the old ones.
          const now = latestDoc.current.frames.find((entry) => entry.id === frameId);
          update(
            frameId,
            {
              tweaks: tweaksAfterTakenBackBake(
                now?.tweaks,
                values,
                result.written,
                result.previous,
              ),
            },
            { record: true },
          );
          reloadPaths([path]);
          toast(
            "The values changed while they were being written. The page's file has the new defaults, and this frame keeps what you set.",
          );
          return;
        }
        // The frame lets go of what the file now says, keeping words the file
        // couldn't take and anything changed while the file was written.
        update(
          frameId,
          { tweaks: tweaksAfterBake(latest?.tweaks, result.written) },
          { record: true },
        );
        reloadPaths([path]);
        toast.success(
          result.kept.length > 0
            ? "Made these the page's defaults. Some words couldn't be placed in the file, so this frame keeps them."
            : "Made these the page's defaults.",
          {
            action: {
              label: "Undo",
              onClick: () => void undoTweakDefaults(frameId, path, values, undoId),
            },
          },
        );
      })().finally(() => baking.current.delete(frameId));
    },
    [chatId, flush, update, reloadPaths, undoTweakDefaults],
  );

  const showTweakVersions = React.useCallback(
    (frameId: string) => {
      const ids: string[] = [];
      let groupId: string | null = null;
      change((current) => {
        let index = 0;
        // The ids are fixed on the first run, so a replay after a save conflict adds the same frames.
        const shown = showDesignTweakVersions(
          current,
          frameId,
          () => (ids[index++] ??= crypto.randomUUID()),
        );
        groupId = shown?.groupId ?? null;
        return shown?.doc ?? current;
      });
      if (groupId === null) {
        toast.error("There isn't room on this page for every version.");
        return;
      }
      const id: string = groupId;
      setEntered(null);
      setSelection(new Set([id]));
      requestAnimationFrame(() =>
        requestAnimationFrame(() => {
          void flow.current?.fitView({
            nodes: [{ id }],
            padding: 0.15,
            duration: prefersReducedMotion() ? 0 : 350,
          });
        }),
      );
    },
    [change],
  );

  const tweakOps = React.useMemo<DesignTweakOps>(
    () => ({
      update,
      action: (frameId, actionId) => {
        const target = pageWindow(frameId);
        if (!target) return false;
        postToDesignPage(target, { type: "tweak-action", id: actionId });
        return true;
      },
      send: comments.queueOnFrame,
      makeDefault: makeTweaksDefault,
      pictureVersion: (frameId, versionId, delay) =>
        takeDesignTweakVersionPicture(frameId, versionId, delay, {
          frameNow: (id) => latestDoc.current.frames.find((entry) => entry.id === id),
          fileVersion: (frame) => readFrameVersion(frame),
          capture: async (id) => {
            const picture = await captureFrame(id);
            return picture ? shrinkDesignPicture(picture) : null;
          },
        }),
      showAll: showTweakVersions,
      fileVersion: frameVersionOf,
    }),
    [
      update,
      pageWindow,
      comments.queueOnFrame,
      makeTweaksDefault,
      captureFrame,
      readFrameVersion,
      showTweakVersions,
      frameVersionOf,
    ],
  );
  const enteredPage =
    entered === null
      ? undefined
      : doc.frames.find((frame) => frame.id === entered && frame.kind === "file");
  // The side panel's Tweaks tab already shows this page's controls.
  const panelShowsTweaks =
    panel.open &&
    panel.tab === "tweaks" &&
    selection.size === 1 &&
    entered !== null &&
    selection.has(entered);

  const leaveFrame = React.useCallback((id: string) => {
    // Only when focus was in that frame (its page's Esc, or the page went while
    // focused) does the next key go to the canvas; focus elsewhere stays put.
    const active = document.activeElement;
    const wasInFrame =
      active === null ||
      active === document.body ||
      (active.tagName === "IFRAME" && active.getAttribute(APP_FRAME_ID_ATTRIBUTE) === id);
    setEntered((current) => (current === id ? null : current));
    if (wasInFrame)
      wrapper.current?.querySelector<HTMLElement>(".studio-canvas")?.focus({ preventScroll: true });
  }, []);
  const pageActionsRef = React.useRef(pageActions);
  const commentsRef = React.useRef(comments);
  const textEditsRef = React.useRef(textEdits);
  React.useInsertionEffect(() => {
    leaveFrameRef.current = leaveFrame;
    pageActionsRef.current = pageActions;
    commentsRef.current = comments;
    textEditsRef.current = textEdits;
  }, [leaveFrame, pageActions, comments, textEdits]);

  const openInBrowser = React.useCallback<DesignNodeActions["openInBrowser"]>(
    (url) => {
      void browserApi.command(workspaceId, { action: "open_link", url }).catch(() => {
        toast.error("The Aiden browser couldn't open this link.");
      });
    },
    [workspaceId],
  );
  const markMissing = React.useCallback<DesignNodeActions["markMissing"]>((id, version) => {
    setMissing((current) =>
      current.get(id) === version ? current : new Map(current).set(id, version),
    );
  }, []);
  const removeFrameNode = React.useCallback<DesignNodeActions["remove"]>(
    (id) => removeFrames([id]),
    [removeFrames],
  );
  const autoFocusDone = React.useCallback<DesignNodeActions["autoFocusDone"]>((id) => {
    setAutoFocusId((current) => (current === id ? null : current));
  }, []);
  const addAppView = React.useCallback<DesignNodeActions["addAppView"]>(
    (id, size) => pageActionsRef.current.addAppView(id, size),
    [],
  );
  const duplicateAppPage = React.useCallback<DesignNodeActions["duplicateAppPage"]>(
    (id) => pageActionsRef.current.duplicateAppPage(id),
    [],
  );
  const trashAppPage = React.useCallback<DesignNodeActions["trashAppPage"]>(
    (id) => pageActionsRef.current.trashAppPage(id),
    [],
  );
  const duplicateComponentCard = React.useCallback<
    NonNullable<DesignNodeActions["duplicateComponentCard"]>
  >(
    (id) => {
      const ids: string[] = [];
      change((current) => {
        let index = 0;
        return duplicateFrames(current, [id], () => (ids[index++] ??= crypto.randomUUID())).doc;
      });
    },
    [change],
  );
  const commentOnFrame = React.useCallback<DesignNodeActions["comment"]>(
    (id) => commentsRef.current.commentOn(id),
    [],
  );
  const openFullWindow = React.useCallback<DesignNodeActions["openFullWindow"]>(
    (id) => stablePresent(id, { single: true }),
    [stablePresent],
  );
  const onPageEdit = React.useCallback<DesignNodeActions["onPageEdit"]>(
    (frameId, message) => textEditsRef.current.onMessage(frameId, message),
    [],
  );
  const pageEditCommand = React.useCallback<DesignNodeActions["pageEditCommand"]>(
    (command, value) => textEditsRef.current.command(command, value),
    [],
  );
  const pageEditFinish = React.useCallback<DesignNodeActions["pageEditFinish"]>(
    (cancel) => textEditsRef.current.finish(cancel),
    [],
  );
  const pageEditComment = React.useCallback<DesignNodeActions["pageEditComment"]>(() => {
    const current = textEditsRef.current.editing;
    if (!current) return;
    textEditsRef.current.finish(false);
    commentsRef.current.commentOnElement(current.frameId, current.element);
  }, []);

  const nodeActions = React.useMemo<DesignNodeActions>(
    () => ({
      chatId,
      workspaceId,
      enter: setEntered,
      leave: leaveFrame,
      openInBrowser,
      markMissing,
      remove: removeFrameNode,
      update,
      openFullWindow,
      download,
      comment: commentOnFrame,
      moveEnd,
      edit: setEditing,
      autoFocusDone,
      onPageEdit,
      pageEditCommand,
      pageEditFinish,
      pageEditComment,
      rename: setRenaming,
      resizeStart,
      setViewport: setAppViewport,
      addAppView,
      duplicateAppPage,
      duplicateComponentCard,
      activateComponentCards,
      ...(designLive ? { checkConsistency: checkFrameConsistency } : {}),
      trashAppPage,
      ...(designLive ? { exploreDirections, adoptDirection: openAdopt } : {}),
      adoptActions,
      toggleReadyForDev,
      reconfirmReadyForDev,
      handoffToPr,
      flushCanvas: flush,
    }),
    [
      chatId,
      workspaceId,
      leaveFrame,
      openInBrowser,
      markMissing,
      removeFrameNode,
      update,
      openFullWindow,
      download,
      commentOnFrame,
      moveEnd,
      autoFocusDone,
      onPageEdit,
      pageEditCommand,
      pageEditFinish,
      pageEditComment,
      resizeStart,
      setAppViewport,
      addAppView,
      duplicateAppPage,
      duplicateComponentCard,
      activateComponentCards,
      designLive,
      checkFrameConsistency,
      trashAppPage,
      exploreDirections,
      openAdopt,
      adoptActions,
      toggleReadyForDev,
      reconfirmReadyForDev,
      handoffToPr,
      flush,
    ],
  );

  const nodeReactiveState = React.useMemo<DesignNodeReactiveState>(
    () => ({
      grant,
      live,
      visible,
      entered,
      autoFocusId,
      editing,
      pageEditing: textEdits.editing,
      renaming,
      activeResize,
      trashing: dimmed,
      stylesWatchFailed,
      firstLiveAppFrame: firstLiveApp,
      versionOf,
      frameVersionOf,
      componentCardFrameIds,
      boardSnapshot,
      boardSaveGen: boardSaves.saveGenOf,
      appScheme,
      componentSnapshotSkipped: componentSnapshots.isSkipped,
      directionInfo,
      adoptState: adopt.adoptState,
      unresolvedCommentCount,
      fileLastChangedAt,
      appLastSavedAt,
    }),
    [
      grant,
      live,
      visible,
      entered,
      autoFocusId,
      editing,
      textEdits.editing,
      renaming,
      activeResize,
      dimmed,
      stylesWatchFailed,
      firstLiveApp,
      versionOf,
      frameVersionOf,
      componentCardFrameIds,
      boardSnapshot,
      boardSaves.saveGenOf,
      appScheme,
      componentSnapshots.isSkipped,
      directionInfo,
      adopt.adoptState,
      unresolvedCommentCount,
      fileLastChangedAt,
      appLastSavedAt,
    ],
  );

  return (
    // The canvas and its side panel: ⌘F here is Find a frame (S191).
    <div className="flex h-full w-full" data-command-scope="designCanvas">
      <span className="sr-only" role="status" aria-live="polite">
        {announcement}
      </span>
      {/* Its letter, digit and +/- keys are the canvas's own, so the chat's composer leaves them alone. */}
      <div
        ref={wrapper}
        data-typing-surface="canvas"
        data-presenting={presentation ? (presentation.single ? "frame" : "page") : undefined}
        className={
          presentation
            ? "design-presenting fixed inset-0 z-[70] bg-background"
            : comments.active
              ? "design-commenting h-full min-w-0 flex-1"
              : inspect.active
                ? "design-inspecting h-full min-w-0 flex-1"
                : drawTool
                  ? "design-drawing h-full min-w-0 flex-1"
                  : "h-full min-w-0 flex-1"
        }
        data-draw-tool={drawTool ?? undefined}
        onPointerDownCapture={noteInteraction}
        onWheelCapture={noteInteraction}
        onKeyDownCapture={noteInteraction}
      >
        <DesignNodeProvider actions={nodeActions} state={nodeReactiveState}>
          <StudioCanvas<DesignNode>
            label="Design canvas"
            tool={tool}
            onToolChange={changeTool}
            minimap={minimap}
            onMinimapChange={setMinimap}
            minimapNodeClassName={minimapNodeClassName}
            nodes={shownNodes}
            edges={NO_EDGES}
            nodeTypes={designNodeTypes}
            onNodesChange={onNodesChange}
            onInit={(instance) => {
              flow.current = instance;
            }}
            defaultViewport={view.viewport}
            onMove={(_event, next) => {
              latestViewport.current = next;
              if (moveFrame.current !== null) return;
              moveFrame.current = requestAnimationFrame(() => {
                moveFrame.current = null;
                recomputeLiveFrames();
                componentSnapshots.notifyViewportChange();
              });
            }}
            onMoveStart={() => {
              pageAtMoveStart.current = shownPage.current;
            }}
            onMoveEnd={(_event, next) => {
              latestViewport.current = next;
              if (moveFrame.current !== null) {
                cancelAnimationFrame(moveFrame.current);
                moveFrame.current = null;
              }
              recomputeLiveFrames();
              componentSnapshots.notifyViewportChange();
              const startedOn = pageAtMoveStart.current;
              pageAtMoveStart.current = null;
              // Present moves the view for itself; the page keeps where the person left it.
              if (presentingRef.current) return;
              if (startedOn !== null && startedOn !== shownPage.current) return;
              // A pan or zoom is the chat's view, never a change to the shared canvas.
              view.moved({ x: next.x, y: next.y, zoom: next.zoom });
            }}
            onPaneClick={(event) => {
              if (presentation) {
                // Clicking off the slide leaves an entered frame; Open full window's single frame stays entered.
                if (!presentation.single) setEntered(null);
                return;
              }
              if (inspect.onPaneClick()) return;
              if (comments.onPaneClick(event)) return;
              setEntered(null);
            }}
            onNodeClick={(event, node) => {
              if (inspect.onNodeClick(event, node)) return;
              comments.onNodeClick(event, node);
            }}
            onNodeMouseMove={inspect.active ? inspect.onNodeMouseMove : comments.onNodeMouseMove}
            onNodeMouseLeave={inspect.active ? inspect.onNodeMouseLeave : comments.onNodeMouseLeave}
            nodesDraggable={!comments.active && !inspect.active && drawTool === null}
            elementsSelectable={!comments.active && drawTool === null}
            deleteKeyCode={null}
            elevateNodesOnSelect={false}
            zoomOnDoubleClick={false}
            resolveKey={resolveKey}
            presenting={presentation !== null}
            actions={
              <div className="flex items-center gap-2">
                <DesignAppStatusChip
                  chatId={chatId}
                  onShowLogs={(root) => setLogsTarget({ kind: "app", appRoot: root })}
                  onShowBoardLogs={(root) => setLogsTarget({ kind: "board", appRoot: root })}
                  pageId={pageId}
                  flush={flush}
                />
                <div
                  role="toolbar"
                  aria-label="Canvas view"
                  className="glass-surface flex items-center gap-0.5 rounded-button p-1 shadow-control"
                >
                  {designLive ? (
                    <DesignFindButton
                      open={findOpen && findAvailable}
                      focusRequest={findRequest}
                      onOpenChange={(open) => (open ? openFind() : setFindOpen(false))}
                      doc={doc}
                      pageId={pageId}
                      onShow={(frameId) => showFrame(frameId)}
                      onClosed={() => focusCanvas()}
                    />
                  ) : null}
                  <DesignPresentButton onPresent={() => present(null)} />
                  <div aria-hidden className="mx-1 h-4 w-px shrink-0 bg-separator" />
                  <DesignExpandButton />
                  <DesignPanelButton
                    open={panel.open}
                    onToggle={() => setPanel((current) => ({ ...current, open: !current.open }))}
                  />
                </div>
              </div>
            }
            overlay={
              <>
                {!presentation && canvas.status === "error" ? (
                  <div
                    role="region"
                    aria-label="Canvas save error"
                    className="pointer-events-auto absolute top-14 left-1/2 z-30 flex -translate-x-1/2 items-center gap-2 rounded-button bg-status-red-surface px-3 py-1.5 text-small text-status-red shadow-control"
                  >
                    <span>Changes couldn&apos;t be saved.</span>
                    {canvas.saveError === "error" ? (
                      <Button size="small" variant="transparent" onClick={() => void flush()}>
                        Try again
                      </Button>
                    ) : (
                      <>
                        {canvas.canUndo ? (
                          <Button size="small" variant="transparent" onClick={undo}>
                            Undo
                          </Button>
                        ) : null}
                        <Button size="small" variant="transparent" onClick={canvas.discard}>
                          Discard &amp; reload
                        </Button>
                      </>
                    )}
                    <Button size="small" variant="transparent" onClick={downloadCanvasBackup}>
                      Download backup
                    </Button>
                  </div>
                ) : null}
                {presentation ? null : (
                  <DesignAppLogsDrawer
                    chatId={chatId}
                    appRoot={logsTarget?.appRoot ?? null}
                    kind={logsTarget?.kind ?? "app"}
                    onClose={closeLogs}
                    returnFocus={chipTrigger}
                  />
                )}
                {presentation ? (
                  <DesignPresentBar
                    presentation={presentation}
                    title={
                      doc.frames.find((frame) => frame.id === presentation.ids[presentation.index])
                        ?.title ?? ""
                    }
                    onStep={step}
                    onExit={stopPresenting}
                  />
                ) : enteredPage && !panelShowsTweaks ? (
                  <DesignTweaksFloat
                    key={enteredPage.id}
                    frame={enteredPage}
                    readSource={readSource}
                    versionOf={versionOf}
                    ops={tweakOps}
                  />
                ) : null}
              </>
            }
            emptyState={<DesignCanvasEmpty />}
            toolbar={
              <DesignToolbar
                doc={doc}
                chatId={chatId}
                pageId={pageId}
                tool={tool}
                onToolChange={changeTool}
                commenting={comments.active}
                onComment={toggleComments}
                inspecting={inspect.active}
                onInspect={designLive ? toggleInspect : undefined}
                onOpenComment={comments.open}
                canAddFiles={grant !== null}
                onAdd={onAdd}
                onPage={onPage}
                drawTool={drawTool}
                onDraw={chooseDrawTool}
                appRoutes={appRoutes}
                componentCards={componentCards}
                {...(designLive
                  ? {
                      onCheckConsistency: () => checkConsistency("page"),
                      onAddStyles: (appRoot: string) => void addStyles(appRoot),
                    }
                  : {})}
              />
            }
          >
            {presentation ? null : comments.layer}
            {presentation || !designLive ? null : inspect.layer}
            {designLive ? (
              <KeptMeasures
                doc={doc}
                pageId={pageId}
                entered={entered}
                hiddenFor={keptHiddenFor}
                hidden={hidden}
                presenting={presentation !== null}
                onRemove={removeKept}
                onClosed={() => focusCanvas()}
              />
            ) : null}
            {presentation ? null : drawing.layer}
          </StudioCanvas>
        </DesignNodeProvider>
      </div>
      {panel.open && !presentation ? (
        <DesignSidePanel
          readSource={readSource}
          doc={doc}
          pageId={pageId}
          selection={selection}
          tab={panel.tab}
          onTab={(tab) => setPanel((current) => ({ ...current, tab }))}
          onClose={() => {
            setPanel((current) => ({ ...current, open: false }));
            wrapper.current
              ?.querySelector<HTMLElement>(".studio-canvas")
              ?.focus({ preventScroll: true });
          }}
          versionOf={versionOf}
          onSelect={(ids) => setSelection(new Set(ids))}
          update={update}
          moveTo={moveTo}
          resizeTo={resizeTo}
          reorder={reorder}
          step={stepOrder}
          tweaks={tweakOps}
          handoff={{
            onToggleReady: toggleReadyForDev,
            onReconfirmReady: reconfirmReadyForDev,
            onHandoffPr: (frameId) => {
              if (handoffToPr(frameId)) focusRegionEntry("composer")?.focus();
            },
            lastSavedAtMs: lastSavedAtForFrame,
            unresolvedComments: unresolvedCommentCount,
          }}
          {...(designLive
            ? {
                arrange: { onTidy: tidy, onCopyImage: copyImage, onRemoveMeasure: removeKept },
                checks: (
                  <DesignConsistencyPanel
                    results={consistency}
                    running={checking}
                    titleOf={titleOfFrame}
                    onCheck={checkAgain}
                    onShow={showExample}
                    onDrift={(drift, direction) =>
                      addDriftChip({ chatId, workspaceId, announce, drift, direction })
                    }
                    onFixAll={() => {
                      if (consistency)
                        addFixAllChip({
                          chatId,
                          workspaceId,
                          announce,
                          pageId,
                          results: consistency,
                          titleOf: titleOfFrame,
                        });
                    }}
                    onAddGroup={(group) =>
                      addConsistencyRow({
                        chatId,
                        workspaceId,
                        announce,
                        pageId,
                        group,
                        sources: consistency?.sources ?? "",
                        titleOf: titleOfFrame,
                      })
                    }
                  />
                ),
              }
            : {})}
        />
      ) : null}
    </div>
  );
}

/** What Make default says when the page's file couldn't take the values. */
const BAKE_ERRORS: Record<string, string> = {
  unavailable: "This page's file can't be changed here.",
  missing: "This page's file is missing.",
  "not-found": "The page no longer declares these tweaks.",
  unchanged: "These are already the page's defaults.",
  changed: "The file changed while it was being written. Try again.",
  words:
    "The page's words couldn't be found in its file, so it wasn't changed. Send the values to Aiden instead.",
  failed: "The page's file couldn't be changed.",
};

const PANEL_STORAGE_KEY = "aiden.design.sidePanel";

/** Whether the side panel was open, and on which tab, the last time on this device. */
function readPanelState(): { open: boolean; tab: DesignPanelTab } {
  try {
    const saved = JSON.parse(window.localStorage.getItem(PANEL_STORAGE_KEY) ?? "null") as unknown;
    if (saved && typeof saved === "object") {
      const { open, tab } = saved as { open?: unknown; tab?: unknown };
      return {
        open: open === true,
        tab: DESIGN_PANEL_TABS.includes(tab as DesignPanelTab)
          ? (tab as DesignPanelTab)
          : "properties",
      };
    }
  } catch {
    // Storage that cannot be read starts the panel closed.
  }
  return { open: false, tab: "properties" };
}

function writePanelState(state: { open: boolean; tab: DesignPanelTab }): void {
  try {
    window.localStorage.setItem(PANEL_STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Not remembered; it still works for this session.
  }
}
