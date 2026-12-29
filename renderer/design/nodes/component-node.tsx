// Isolated React component card live on the design canvas (design mode v2
// Phase 6a, S396, S408, S410, S413). Main decides the origin + cardPath via
// `designCanvas:appFrameMount` (kind-strict: runningBoardOrigin only); the
// iframe runs with APP_FRAME_SANDBOX, APP_FRAME_ALLOW, inert until entered,
// and the document focus guard. Shares the 6-live iframe cap with app/file/
// artifact frames and shows last live capture + phase overlay when not live.

import type { NodeProps } from "@xyflow/react";
import { Download, Moon } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import {
  Button,
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  toast,
} from "../../components/ui";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { focusRegionEntry } from "../../lib/focus-regions";
import { designAppApi, designCanvasApi } from "../../lib/ipc-design";
import { cn } from "../../lib/ui-utils";
import {
  parseAppBridgeMessage,
  postToAppPage,
  type AppBridgeCommand,
} from "../../shared/design-canvas/app-bridge-messages";
import {
  APP_DEFAULT_SCALE,
  APP_FRAME_ALLOW,
  APP_FRAME_SANDBOX,
  appFrameName,
} from "../../shared/design-canvas/app-frame";
import { type DesignAppFrameMountResult } from "../../shared/design-canvas/app-frame-events";
import {
  errorReference,
  loadFailureSentence,
  type DesignAppFrameError,
} from "../../shared/design-canvas/app-frame-errors";
import {
  COMPONENT_DEFAULT_VIEWPORT,
  COMPONENT_FRAME_LIMITS,
  COMPONENT_SIZE_PRESETS,
  componentCardPath,
} from "../../shared/design-canvas/component-frame";
import {
  designExportFormats,
  type DesignExportFormat,
} from "../../shared/design-canvas/frame-export";
import { latestSaveEpochMs, readyForDevStatus } from "../../shared/design-canvas/ready-for-dev";
import { designMinSize, type DesignFrame } from "../../shared/design-canvas/schema";
import {
  designAppProblemMessage,
  type DesignBoardSnapshot,
  type DesignBoardStatus,
} from "../../shared/design-app";
import type { DesignNode } from "../canvas-adapter-core";
import { addErrorChip } from "../app-error-chips";
import { AppFrameErrorCard } from "../app-frame-error-card";
import {
  clearFrameUpdated,
  forgetFrameFeedback,
  hideFrameError,
  noteFrameSignal,
  noteLoadFailed,
  notePageError,
  noteServerState,
  showFrameError,
  useFrameFeedback,
} from "../app-frame-feedback";
import { APP_FRAME_ENTERED_ATTRIBUTE, holdAppFrameFocusGuard } from "../app-frame-focus-guard";
import { boardRunKeyFor } from "../component-snapshots";
import { boardStatusFor } from "../design-board-client";
import { pageGeometry } from "../frame-geometry";
import {
  deliverFrameEvent,
  deliverFrameReply,
  registerFrameProbe,
  type FrameProbe,
} from "../frame-probe";
import {
  captureFrameSnapshot,
  componentSnapshotKey,
  componentSnapshotStableKey,
  designFrameSnapshots,
  useComponentFrameSnapshot,
} from "../frame-snapshots";
import { AppFrameCard, BlockedLabel, useAppFrameEvents } from "./app-node";
import {
  useDesignNodeActions,
  useDesignNodeAppLastSavedAt,
  useDesignNodeAppScheme,
  useDesignNodeBoardSaveGen,
  useDesignNodeBoardSnapshot,
  useDesignNodeComponentSnapshotSkipped,
  useDesignNodeEntered,
  useDesignNodeLive,
  useDesignNodeUnresolvedCommentCount,
  useDesignNodeVisible,
} from "./design-node-context";
import { AppFrameResizers, FrameSkeleton, useRetiringFrame } from "./frame-parts";
import { FrameTitle } from "./frame-title";
import { LayoutGuide } from "./layout-guide";
import { ReadyForDevBadge } from "./ready-for-dev-badge";

export { COMPONENT_SIZE_PRESETS };

const FORMAT_LABELS: Readonly<Record<DesignExportFormat, string>> = {
  png: "PNG image",
  pdf: "PDF",
  source: "Original file",
};

function newMountToken(): string {
  const bytes = new Uint8Array(12);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) bytes[i] = Math.floor(Math.random() * 256);
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

export interface ComponentNodeOverlayState {
  title: string;
  detail?: string;
  action?: "start" | "retry";
  fixWithAiden?: boolean;
}

/** Pure helper deciding what overlay card (if any) a component card displays. */
export function componentNodeOverlay(input: {
  designLive: boolean;
  live: boolean;
  board: DesignBoardStatus | undefined;
  mountResult: DesignAppFrameMountResult | null;
  hasSnapshot?: boolean;
}): ComponentNodeOverlayState | null {
  if (!input.designLive) {
    return { title: "Live apps are off", detail: "Turn on live apps to render component cards." };
  }
  const board = input.board;
  if (board?.phase === "consent") {
    return {
      title: "Waiting for approval",
      detail: "Approve the component board card in chat to start.",
    };
  }
  if (board?.phase === "installing") {
    return { title: "Installing…", detail: "Installing the component board runtime." };
  }
  if (board?.phase === "starting") {
    return { title: "Starting…", detail: "Starting the component board server." };
  }
  if (board?.phase === "crashed") {
    const detail = board.problem
      ? designAppProblemMessage(board.problem)
      : typeof board.exitCode === "number"
        ? `Component board stopped (exit code ${board.exitCode}).`
        : "Component board stopped.";
    return { title: "Crashed", detail, action: "retry", fixWithAiden: true };
  }
  if (board?.problem && board.phase !== "running") {
    return {
      title: "Not running",
      detail: designAppProblemMessage(board.problem),
      action: "start",
    };
  }
  if (!board || board.phase !== "running" || !board.origin) {
    return {
      title: "Not running",
      detail: "Start the component board to preview this card live.",
      action: "start",
    };
  }
  if (!input.live) {
    if (input.hasSnapshot) return null;
    return { title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." };
  }
  if (input.mountResult && "error" in input.mountResult) {
    if (input.mountResult.error === "live-off") return { title: "Live apps are off" };
    if (input.mountResult.error === "too-many-frames")
      return { title: "Not live", detail: "Too many live frames mounted." };
    if (input.mountResult.error === "app-not-running")
      return { title: "Not running", action: "start" };
    return { title: "Unavailable", detail: "Could not mount this component card." };
  }
  return null;
}

export interface ComponentNodeDeps {
  snapshot?: DesignBoardSnapshot | null;
  designLive?: boolean;
  mountFrame?: (
    chatId: string,
    frameId: string,
    token: string,
  ) => Promise<DesignAppFrameMountResult>;
  startBoard?: (chatId: string, appRoot: string) => Promise<DesignBoardStatus>;
  retryBoard?: (chatId: string, appRoot: string) => Promise<DesignBoardStatus>;
  duplicateFrame?: (frameId: string) => void;
}

export function ComponentNodeView({
  frame,
  selected,
  deps,
}: {
  frame: DesignFrame;
  selected: boolean;
  deps?: ComponentNodeDeps;
}) {
  const ctx = useDesignNodeActions();
  const capabilities = useAppCapabilities();
  const designLive = deps?.designLive ?? capabilities.designLive;
  // UI m6: read the single canvas-level board snapshot from store instead of subscribing to unrelated state.
  const storeBoardSnapshot = useDesignNodeBoardSnapshot();
  const boardSnapshot = deps?.snapshot !== undefined ? deps.snapshot : (storeBoardSnapshot ?? null);
  const appRoot = frame.appRoot ?? ".";
  const board = boardStatusFor(boardSnapshot, appRoot);
  const live = useDesignNodeLive(frame.id);
  const entered = useDesignNodeEntered(frame.id);
  const locked = frame.locked === true;
  const viewport = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT;
  const scale = frame.scale ?? APP_DEFAULT_SCALE;
  const cardPath =
    frame.componentFile && frame.exportName
      ? componentCardPath(frame.componentFile, frame.exportName)
      : "";

  const mountFn = deps?.mountFrame ?? designCanvasApi.mountDesignAppFrame;
  const startBoardFn = deps?.startBoard ?? designAppApi.boardStart;
  const retryBoardFn = deps?.retryBoard ?? designAppApi.boardRetry;

  const [mountNonce, setMountNonce] = React.useState(0);
  const [mount, setMount] = React.useState<{
    key: string;
    token: string;
    revision: number;
    result: DesignAppFrameMountResult | null;
  } | null>(null);
  const [customOpen, setCustomOpen] = React.useState(false);
  const [customW, setCustomW] = React.useState(String(viewport.width));
  const [customH, setCustomH] = React.useState(String(viewport.height));
  const [said, setSaid] = React.useState("");
  const announce = React.useCallback(
    (text: string) => setSaid((prev) => (prev === text ? `${text}\u00a0` : text)),
    [],
  );

  const mountKey =
    designLive && live && board?.phase === "running" && board.origin
      ? `${ctx.chatId}|${frame.id}|${board.origin}|${cardPath}|${mountNonce}`
      : null;

  const revisionRef = React.useRef(board?.revision ?? 0);
  revisionRef.current = board?.revision ?? 0;

  const { chatId: ctxChatId, flushCanvas } = ctx;
  React.useEffect(() => {
    if (mountKey === null) {
      setMount(null);
      return;
    }
    let alive = true;
    const token = newMountToken();
    setMount({ key: mountKey, token, revision: revisionRef.current, result: null });
    void flushCanvas()
      .catch(() => undefined)
      .then(() => (alive ? mountFn(ctxChatId, frame.id, token) : null))
      .then(
        (result) => {
          if (alive && result) setMount((cur) => (cur?.token === token ? { ...cur, result } : cur));
        },
        () => {
          if (alive)
            setMount((cur) =>
              cur?.token === token ? { ...cur, result: { error: "unavailable" } } : cur,
            );
        },
      );
    return () => {
      alive = false;
    };
  }, [mountKey, ctxChatId, flushCanvas, frame.id, mountFn]);

  React.useEffect(() => {
    const rev = board?.revision ?? 0;
    if (
      mount?.result &&
      "error" in mount.result &&
      mount.result.error === "app-not-running" &&
      rev !== mount.revision
    ) {
      setMountNonce((n) => n + 1);
    }
  }, [mount, board?.revision]);

  const mountedOrigin =
    mount && mount.key === mountKey && mount.result && "origin" in mount.result
      ? mount.result.origin
      : null;
  const mountedPath =
    mount && mount.key === mountKey && mount.result && "origin" in mount.result
      ? (mount.result.cardPath ?? cardPath)
      : null;
  const iframeSrc = mountedOrigin && mountedPath ? `${mountedOrigin}${mountedPath}` : null;
  const mountToken = mountedOrigin ? mount!.token : null;

  const iframeRef = React.useRef<HTMLIFrameElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const viewportWidthRef = React.useRef(viewport.width);
  viewportWidthRef.current = viewport.width;
  const pageLoadsRef = React.useRef(0);
  const [loadedSrc, setLoadedSrc] = React.useState<string | null>(null);
  const [readySrc, setReadySrc] = React.useState<string | null>(null);

  const feedback = useFrameFeedback(frame.id);
  const dark = frame.colorScheme === "dark";
  const boardRunKey = boardRunKeyFor(board);
  const saveGen = useDesignNodeBoardSaveGen(appRoot);
  const appScheme = useDesignNodeAppScheme();
  const snapshotKey = boardRunKey
    ? componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })
    : null;
  const stableVisualKey = boardRunKey
    ? componentSnapshotStableKey({ boardRunKey, viewport, appScheme, dark })
    : null;
  const snapshotSkipped = useDesignNodeComponentSnapshotSkipped(frame.id, snapshotKey);
  // UI m2: read straight from FrameSnapshotCache (including same-stableVisualKey
  // fallback across saveGen bumps) so zero full data URLs sit in per-card React state.
  const displayedSnapshot = useComponentFrameSnapshot(
    frame.id,
    snapshotKey,
    stableVisualKey,
    snapshotSkipped,
  );

  const serverError: Extract<DesignAppFrameError, { origin: "server" }> | null = React.useMemo(
    () =>
      board?.phase === "crashed"
        ? {
            origin: "server",
            message:
              typeof board.exitCode === "number"
                ? `The component board server stopped (exit code ${board.exitCode}).`
                : "The component board server stopped.",
            ...(typeof board.exitCode === "number" ? { exitCode: board.exitCode } : {}),
            ...(board.signal ? { signal: board.signal } : {}),
          }
        : null,
    [board?.phase, board?.exitCode, board?.signal],
  );

  React.useEffect(() => {
    if (designLive && board) noteServerState(frame.id, serverError);
  }, [designLive, board, frame.id, serverError]);

  React.useEffect(() => () => forgetFrameFeedback(frame.id), [frame.id]);

  // Document-level focus guard while mounted so a card cannot steal keyboard focus from Aiden.
  React.useEffect(() => {
    if (!iframeSrc) return;
    return holdAppFrameFocusGuard();
  }, [iframeSrc]);

  // UI n3-R2: reuse AppNode's useAppFrameEvents so blocked counts, suppressed dialogs, refused links, and load failures all surface uniformly.
  const frameEvents = useAppFrameEvents(
    frame.id,
    mountToken,
    ctx.openInBrowser,
    () => {
      const iframe = iframeRef.current;
      if (iframe && iframeSrc) iframe.src = iframeSrc;
    },
    (event) => {
      const sentence = loadFailureSentence(
        event.reason === "http"
          ? { reason: "http", status: event.status }
          : { reason: "network", code: event.code },
        cardPath,
      );
      noteLoadFailed(frame.id, sentence, performance.now());
      void designCanvasApi.reportAppFrameError(ctx.chatId, {
        frameId: frame.id,
        route: cardPath,
        error: { origin: "load", message: sentence },
      });
    },
  );

  // Listen to bridge postMessages from this iframe (ready, error, hmr, replies, events).
  React.useEffect(() => {
    if (!mountedOrigin || !iframeSrc) return;
    const onMessage = (event: MessageEvent) => {
      if (event.origin !== mountedOrigin) return;
      const win = iframeRef.current?.contentWindow;
      if (!win || event.source !== win) return;
      const msg = parseAppBridgeMessage(event.data, event.origin);
      if (!msg) return;
      switch (msg.type) {
        case "ready":
          pageLoadsRef.current += 1;
          setReadySrc(iframeSrc);
          noteFrameSignal(frame.id, "ready", performance.now());
          if (frame.colorScheme === "dark") {
            postToAppPage(win, mountedOrigin, { type: "set-scheme", dark: true });
          }
          deliverFrameEvent(frame.id, {
            type: "ready",
            pageKey: `${iframeSrc}#${pageLoadsRef.current}`,
          });
          return;
        case "error": {
          const err: Extract<DesignAppFrameError, { origin: "page" }> = {
            origin: "page",
            kind: msg.kind,
            message: msg.message,
            ...(msg.at ? { at: msg.at } : {}),
            more: 0,
          };
          notePageError(frame.id, err, performance.now());
          deliverFrameEvent(frame.id, { type: "error", error: err });
          void designCanvasApi.reportAppFrameError(ctx.chatId, {
            frameId: frame.id,
            route: cardPath,
            error: { origin: "page", message: msg.message, ...(msg.at ? { at: msg.at } : {}) },
          });
          return;
        }
        case "hmr":
          noteFrameSignal(frame.id, "hmr", performance.now());
          deliverFrameEvent(frame.id, { type: "hmr" });
          return;
        case "settled":
        case "inspected":
        case "measured":
        case "source":
        case "picked":
        case "anchors":
        case "tokens":
        case "scanned":
          deliverFrameReply(frame.id, `${iframeSrc}#${pageLoadsRef.current}`, msg);
          return;
        case "scroll":
          deliverFrameEvent(frame.id, { type: "scroll", x: msg.x, y: msg.y });
          return;
        case "edit-start":
          deliverFrameEvent(frame.id, {
            type: "edit-start",
            pageKey: `${iframeSrc}#${pageLoadsRef.current}`,
            message: msg,
          });
          return;
        case "edit-end":
          deliverFrameEvent(frame.id, {
            type: "edit-end",
            pageKey: `${iframeSrc}#${pageLoadsRef.current}`,
            message: msg,
          });
          return;
        case "escape":
          if (entered) ctx.leave(frame.id);
          return;
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [mountedOrigin, iframeSrc, frame.id, frame.colorScheme, ctx, cardPath, entered]);

  // Sync colorScheme changes to mounted card iframe.
  React.useEffect(() => {
    if (!mountedOrigin || readySrc !== iframeSrc) return;
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    postToAppPage(win, mountedOrigin, { type: "set-scheme", dark });
    deliverFrameEvent(frame.id, { type: "scheme", dark });
  }, [mountedOrigin, readySrc, iframeSrc, dark, frame.id]);

  // Register frame probe so Inspect (X), Comment (C), Measure (M) & Consistency work on component cards.
  React.useLayoutEffect(() => {
    if (!mountedOrigin || !iframeSrc) return;
    const geometry = () => pageGeometry(iframeRef.current, viewportWidthRef.current);
    const probe: FrameProbe = {
      frameId: frame.id,
      kind: "app",
      get pageKey() {
        return `${iframeSrc}#${pageLoadsRef.current}`;
      },
      post: (command) =>
        postToAppPage(iframeRef.current?.contentWindow, mountedOrigin, command as AppBridgeCommand),
      pagePoint: (clientX, clientY) => geometry()?.pagePoint(clientX, clientY) ?? null,
      screenRect: (page) => geometry()?.screenRect(page, frame.id) ?? null,
    };
    return registerFrameProbe(probe);
  }, [frame.id, mountedOrigin, iframeSrc]);

  const canvasVisible = useDesignNodeVisible();
  const retiring = useRetiringFrame({
    frameId: frame.id,
    version: snapshotKey ?? "",
    live,
    canvasVisible,
    showing:
      loadedSrc !== null &&
      loadedSrc === iframeSrc &&
      readySrc === iframeSrc &&
      feedback.error === null,
    content: contentRef,
  });

  // UI n3: take one warm screen snapshot per iframe load (not on every saveGen
  // bump while live, when HMR may still be applying); retiring cards still take
  // a fresh capture via useRetiringFrame under the current snapshotKey.
  const snapshotKeyRef = React.useRef(snapshotKey);
  snapshotKeyRef.current = snapshotKey;
  React.useEffect(() => {
    if (!canvasVisible || loadedSrc !== iframeSrc || readySrc !== iframeSrc || !iframeSrc) return;
    const timer = setTimeout(() => {
      const key = snapshotKeyRef.current;
      const box = contentRef.current?.getBoundingClientRect();
      if (key && box && box.width >= 1 && box.height >= 1) {
        void captureFrameSnapshot(designFrameSnapshots, frame.id, key, {
          x: box.left,
          y: box.top,
          width: box.width,
          height: box.height,
        });
      }
    }, 450);
    return () => clearTimeout(timer);
  }, [canvasVisible, loadedSrc, readySrc, iframeSrc, frame.id]);

  const overlay = componentNodeOverlay({
    designLive,
    live,
    board,
    mountResult: mount?.result ?? null,
    hasSnapshot: displayedSnapshot !== undefined,
  });

  const pageCard =
    feedback.error !== null &&
    feedback.error.origin !== "server" &&
    !feedback.errorHidden &&
    iframeSrc !== null;
  const covered = overlay !== null || pageCard;
  const inside = entered && iframeSrc !== null && !covered;

  // UI n8: clear entered state when a board crash, stop, or page error covers the card (matching app-node.tsx).
  const leaveFrame = ctx.leave;
  React.useEffect(() => {
    if (entered && covered) leaveFrame(frame.id);
  }, [entered, covered, leaveFrame, frame.id]);

  const handleStart = async () => {
    try {
      await startBoardFn(ctx.chatId, appRoot);
    } catch {
      toast.error("Couldn't start the component board.");
    }
  };

  const handleRetry = async () => {
    try {
      await retryBoardFn(ctx.chatId, appRoot);
    } catch {
      toast.error("Couldn't restart the component board.");
    }
  };

  const handleFixWithAiden = () => {
    const errMsg = feedback.error?.message ?? overlay?.detail ?? "Component card error";
    void addErrorChip({
      chatId: ctx.chatId,
      workspaceId: ctx.workspaceId,
      chip: {
        appRoot,
        frameId: frame.id,
        frameTitle: frame.title,
        route: cardPath,
        ...(frame.componentFile ? { componentFile: frame.componentFile } : {}),
        ...(frame.exportName ? { exportName: frame.exportName } : {}),
        message: errMsg,
        origin: feedback.error?.origin ?? "server",
      },
      announce,
    });
  };

  const handleCopyError = () => {
    if (!feedback.error) return;
    const text = errorReference({ message: feedback.error.message, route: cardPath });
    void navigator.clipboard?.writeText(text).then(() => toast.success("Copied error"));
  };

  const handleCustomSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const w = Math.min(
      COMPONENT_FRAME_LIMITS.maxViewport,
      Math.max(COMPONENT_FRAME_LIMITS.minWidth, Math.round(Number(customW) || viewport.width)),
    );
    const h = Math.min(
      COMPONENT_FRAME_LIMITS.maxViewport,
      Math.max(COMPONENT_FRAME_LIMITS.minHeight, Math.round(Number(customH) || viewport.height)),
    );
    ctx.setViewport(frame.id, { width: w, height: h });
    setCustomOpen(false);
  };

  const dot =
    live && designLive && feedback.updated ? (
      <button
        type="button"
        aria-label="Updated"
        title="Updated after save"
        onClick={() => clearFrameUpdated(frame.id)}
        className="flex shrink-0 items-center outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
        data-updated-dot
      >
        <span aria-hidden className="design-updated-dot" />
      </button>
    ) : null;

  const titleSlot = (
    <>
      {dot}
      <FrameTitle frame={frame} />
      {frame.exportName && frame.exportName !== frame.title ? (
        <span className="max-w-[35%] shrink-0 truncate text-secondary">{frame.exportName}</span>
      ) : null}
      {live ? (
        <BlockedLabel
          blocked={frameEvents.blocked}
          hosts={frameEvents.hosts}
          dialogs={frameEvents.dialogs}
        />
      ) : null}
    </>
  );

  const formats = designExportFormats(frame);
  const name = frame.title || "card";
  const compact = frame.w < 460;
  const toggleDark = () =>
    ctx.update(frame.id, { colorScheme: dark ? undefined : "dark" }, { record: true });
  const openComments = useDesignNodeUnresolvedCommentCount(frame.id);
  const appSavedAtMs = useDesignNodeAppLastSavedAt(frame.appRoot);
  const effectiveSavedAtMs = latestSaveEpochMs(feedback.lastChangedEpochMs, appSavedAtMs);
  const readyStatus = readyForDevStatus(frame, { lastSavedAtMs: effectiveSavedAtMs, openComments });
  const toComposer = React.useRef(false);

  const toolbar = (
    <div
      className="nodrag nopan flex shrink-0 items-center gap-0.5"
      onDoubleClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            aria-label="Card size"
            className="rounded-md px-1.5 py-0.5 text-[11px] font-medium text-secondary hover:bg-well hover:text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
          >
            {viewport.width}×{viewport.height}
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="min-w-[168px]">
          {COMPONENT_SIZE_PRESETS.map((preset) => (
            <DropdownMenuItem
              key={preset.id}
              onSelect={() =>
                ctx.setViewport(frame.id, { width: preset.width, height: preset.height })
              }
            >
              <span className="flex w-full items-center justify-between gap-3">
                <span>{preset.label}</span>
                <span className="text-[11px] text-secondary">
                  {preset.width}×{preset.height}
                </span>
              </span>
            </DropdownMenuItem>
          ))}
          <DropdownMenuSeparator />
          <DropdownMenuItem
            onSelect={() => {
              setCustomW(String(viewport.width));
              setCustomH(String(viewport.height));
              setCustomOpen(true);
            }}
          >
            Custom…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      {/* UI M2: wide cards show Dark + Download directly (matching FrameActions); compact cards fold them into More. */}
      {!compact ? (
        <>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`Show ${name} dark`}
            aria-pressed={dark}
            title="Dark"
            onClick={toggleDark}
          >
            <Moon aria-hidden />
          </Button>
          {formats.length > 0 ? (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  iconOnly
                  size="small"
                  variant="transparent"
                  aria-label={`Download ${name}`}
                  title="Download"
                >
                  <Download aria-hidden />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="min-w-44">
                {formats.map((format) => (
                  <DropdownMenuItem key={format} onSelect={() => ctx.download(frame.id, format)}>
                    {FORMAT_LABELS[format]}
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          ) : null}
        </>
      ) : null}

      {/* More menu: Dark + Download (when compact), Check consistency, Duplicate, Remove from canvas — never Explore 3 directions, Adopt, or Trash */}
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            aria-label="Component card options"
            className="rounded-md px-1.5 py-0.5 text-xs text-secondary hover:bg-well hover:text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
          >
            ···
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          align="end"
          onCloseAutoFocus={(event) => {
            if (!toComposer.current) return;
            toComposer.current = false;
            const composer = focusRegionEntry("composer");
            if (composer) {
              event.preventDefault();
              composer.focus();
            }
          }}
        >
          {compact ? (
            <>
              <DropdownMenuCheckboxItem checked={dark} onCheckedChange={toggleDark}>
                Dark
              </DropdownMenuCheckboxItem>
              {formats.length > 0 ? (
                <DropdownMenuSub>
                  <DropdownMenuSubTrigger>Download</DropdownMenuSubTrigger>
                  <DropdownMenuSubContent className="min-w-44">
                    {formats.map((format) => (
                      <DropdownMenuItem
                        key={format}
                        onSelect={() => ctx.download(frame.id, format)}
                      >
                        {FORMAT_LABELS[format]}
                      </DropdownMenuItem>
                    ))}
                  </DropdownMenuSubContent>
                </DropdownMenuSub>
              ) : null}
              <DropdownMenuSeparator />
            </>
          ) : null}
          {ctx.checkConsistency ? (
            <DropdownMenuItem onSelect={() => ctx.checkConsistency?.(frame.id)}>
              Check consistency
            </DropdownMenuItem>
          ) : null}
          {ctx.toggleReadyForDev || ctx.handoffToPr ? <DropdownMenuSeparator /> : null}
          {ctx.toggleReadyForDev ? (
            <DropdownMenuCheckboxItem
              disabled={locked}
              checked={readyStatus.state !== "none"}
              onCheckedChange={() => ctx.toggleReadyForDev?.(frame.id)}
            >
              Ready for dev
            </DropdownMenuCheckboxItem>
          ) : null}
          {ctx.reconfirmReadyForDev && readyStatus.state === "stale" ? (
            <DropdownMenuItem
              disabled={locked}
              onSelect={() => ctx.reconfirmReadyForDev?.(frame.id)}
            >
              Re-confirm ready for dev
            </DropdownMenuItem>
          ) : null}
          {ctx.handoffToPr ? (
            <DropdownMenuItem
              onSelect={() => {
                toComposer.current = ctx.handoffToPr?.(frame.id) === true;
              }}
            >
              Implement &amp; open PR
            </DropdownMenuItem>
          ) : null}
          {ctx.checkConsistency || ctx.toggleReadyForDev || ctx.handoffToPr ? (
            <DropdownMenuSeparator />
          ) : null}
          <DropdownMenuItem
            onSelect={() => {
              if (deps?.duplicateFrame) deps.duplicateFrame(frame.id);
              else ctx.duplicateComponentCard?.(frame.id);
            }}
          >
            Duplicate
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => ctx.remove(frame.id)}>
            Remove from canvas
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );

  const minBox = designMinSize("component");
  const enterable = !locked && iframeSrc !== null && !overlay && !pageCard;

  return (
    <div
      className="relative h-full w-full"
      onDoubleClick={enterable ? () => ctx.enter(frame.id) : undefined}
    >
      {!locked ? (
        <AppFrameResizers
          nodeId={frame.id}
          selected={selected}
          minSize={minBox}
          scale={scale}
          onStart={(mode) => ctx.resizeStart(frame.id, mode)}
        />
      ) : null}

      <CanvasNodeChrome
        title={frame.title}
        titleSlot={titleSlot}
        selected={selected}
        flush
        status={
          <ReadyForDevBadge
            frame={frame}
            lastSavedAtMs={effectiveSavedAtMs}
            openComments={openComments}
          />
        }
        toolbar={toolbar}
      >
        {customOpen ? (
          <form
            onSubmit={handleCustomSubmit}
            className="nodrag nopan flex items-center gap-1.5 bg-well px-3 py-1.5 text-small"
          >
            <input
              type="number"
              aria-label="Viewport width"
              min={COMPONENT_FRAME_LIMITS.minWidth}
              max={COMPONENT_FRAME_LIMITS.maxViewport}
              value={customW}
              onChange={(e) => setCustomW(e.target.value)}
              className="w-16 rounded-md bg-input-bg px-2 py-0.5 text-primary outline-none"
            />
            <span className="text-secondary">×</span>
            <input
              type="number"
              aria-label="Viewport height"
              min={COMPONENT_FRAME_LIMITS.minHeight}
              max={COMPONENT_FRAME_LIMITS.maxViewport}
              value={customH}
              onChange={(e) => setCustomH(e.target.value)}
              className="w-16 rounded-md bg-input-bg px-2 py-0.5 text-primary outline-none"
            />
            <Button type="submit" size="small" variant="filled">
              Apply
            </Button>
            <Button
              type="button"
              size="small"
              variant="transparent"
              onClick={() => setCustomOpen(false)}
            >
              Cancel
            </Button>
          </form>
        ) : null}

        <div
          ref={contentRef}
          data-design-frame-id={frame.id}
          data-design-component-file={frame.componentFile ?? ""}
          data-design-component-export={frame.exportName ?? ""}
          className="relative h-full w-full overflow-hidden rounded-b-button"
        >
          {(iframeSrc || retiring) && mountToken ? (
            <div
              className={cn("absolute inset-0 overflow-hidden", inside && "nodrag nowheel")}
              style={{ pointerEvents: inside ? undefined : "none" }}
            >
              <iframe
                ref={iframeRef}
                title={frame.title}
                data-app-frame-id={frame.id}
                src={iframeSrc ?? undefined}
                name={appFrameName(frame.id, mountToken)}
                sandbox={APP_FRAME_SANDBOX}
                allow={APP_FRAME_ALLOW}
                referrerPolicy="no-referrer"
                inert={!inside}
                {...(inside ? { [APP_FRAME_ENTERED_ATTRIBUTE]: "true" } : {})}
                onLoad={() => {
                  if (iframeSrc) setLoadedSrc(iframeSrc);
                }}
                className={cn(
                  "block border-0 origin-top-left",
                  (overlay || pageCard) && "invisible",
                )}
                style={{
                  width: viewport.width,
                  height: viewport.height,
                  transform: `scale(${scale})`,
                }}
              />
            </div>
          ) : null}

          {!overlay && !pageCard && !iframeSrc && !(retiring && mountToken) && displayedSnapshot ? (
            <div className="relative h-full w-full overflow-hidden">
              <img
                data-component-snapshot="true"
                src={displayedSnapshot}
                alt=""
                draggable={false}
                className="block max-w-none shrink-0"
                style={{
                  width: viewport.width * scale,
                  height: viewport.height * scale,
                }}
              />
              <span className="sr-only">Snapshot. Select to load live.</span>
            </div>
          ) : null}

          {iframeSrc && loadedSrc !== iframeSrc && !overlay && !pageCard ? (
            displayedSnapshot ? (
              <img
                src={displayedSnapshot}
                alt=""
                draggable={false}
                className="pointer-events-none absolute top-0 left-0 block max-w-none"
                style={{
                  width: viewport.width * scale,
                  height: viewport.height * scale,
                }}
              />
            ) : (
              <FrameSkeleton title={frame.title} />
            )
          ) : null}

          {pageCard && feedback.error ? (
            <div className="absolute inset-0">
              <AppFrameCard title={frame.title} snapshot={displayedSnapshot}>
                <AppFrameErrorCard
                  error={feedback.error}
                  onFix={handleFixWithAiden}
                  onCopy={handleCopyError}
                  onShowPage={() => hideFrameError(frame.id)}
                  onReload={() => {
                    hideFrameError(frame.id);
                    setMountNonce((n) => n + 1);
                  }}
                />
              </AppFrameCard>
            </div>
          ) : null}

          {overlay ? (
            <div className="absolute inset-0">
              <AppFrameCard title={frame.title} snapshot={displayedSnapshot}>
                <span className="text-strong text-secondary">{overlay.title}</span>
                {overlay.detail ? (
                  <p className="text-small text-secondary">{overlay.detail}</p>
                ) : null}
                <div className="nodrag nopan mt-1 flex flex-wrap items-center justify-center gap-2">
                  {overlay.action === "start" ? (
                    <Button
                      size="small"
                      variant="muted"
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={() => void handleStart()}
                    >
                      Start board
                    </Button>
                  ) : null}
                  {overlay.action === "retry" ? (
                    <Button
                      size="small"
                      variant="muted"
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={() => void handleRetry()}
                    >
                      Retry
                    </Button>
                  ) : null}
                  {overlay.fixWithAiden ? (
                    <Button
                      size="small"
                      variant="muted"
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={handleFixWithAiden}
                    >
                      Fix with Aiden
                    </Button>
                  ) : null}
                </div>
              </AppFrameCard>
            </div>
          ) : null}

          {live && feedback.error && feedback.errorHidden && !overlay ? (
            <button
              type="button"
              onClick={() => showFrameError(frame.id)}
              className="nodrag nopan absolute right-2 bottom-2 rounded-full bg-status-red-surface px-2.5 py-1 text-small font-medium text-status-red focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
            >
              Show error
            </button>
          ) : null}

          {frame.guide ? <LayoutGuide guide={frame.guide} scale={scale} /> : null}
        </div>
      </CanvasNodeChrome>

      <span aria-live="polite" className="sr-only">
        {said}
      </span>
    </div>
  );
}

export const ComponentNode = React.memo(function ComponentNode({
  data,
  selected,
}: NodeProps<DesignNode>) {
  return <ComponentNodeView frame={data.frame} selected={selected} />;
});
