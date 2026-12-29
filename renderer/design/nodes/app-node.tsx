// A route of the workspace's running web app, live on the canvas (design mode
// v2 Phase 3a, D16). Main decides the origin: before the iframe exists, the
// node asks `designCanvas:appFrameMount` with a fresh one-use token and frames
// exactly the origin main answers, plus the frame's route. The iframe can run
// scripts and forms on its own origin, but has no modals, popups, downloads or
// top navigation, a Permissions Policy that grants nothing, and is `inert`
// until the person enters it; a document-level focus guard keeps a page's
// `focus()` from pulling keys out of Aiden (S75). Not running, the frame
// shows its last picture under an overlay that follows the app's phase.
// Everything the page's bridge says is untrusted (S11): it is bounded, rate
// limited, shown escaped, and decides nothing. Blocked counts, refused
// navigations and dialog notices come from main.

import type { NodeProps } from "@xyflow/react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import { Button, Popover, PopoverContent, PopoverTrigger, toast } from "../../components/ui";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { designAppApi, designCanvasApi } from "../../lib/ipc-design";
import { readLastLogLines } from "../app-error-chips";
import { cn } from "../../lib/ui-utils";
import {
  parseAppBridgeMessage,
  postToAppPage,
  type AppBridgeCommand,
} from "../../shared/design-canvas/app-bridge-messages";
import {
  APP_FRAME_ALLOW,
  APP_FRAME_SANDBOX,
  APP_DEFAULT_SCALE,
  APP_DEFAULT_VIEWPORT,
  appFrameName,
  isAppFrameId,
  isAppRoute,
} from "../../shared/design-canvas/app-frame";
import {
  APP_FRAME_BLOCKED_HOSTS,
  type AppFrameDialogKind,
  type DesignAppFrameEvent,
  type DesignAppFrameMountResult,
} from "../../shared/design-canvas/app-frame-events";
import {
  errorReference,
  loadFailureSentence,
  serverStoppedSentence,
  type AppFrameErrorReport,
  type DesignAppFrameError,
} from "../../shared/design-canvas/app-frame-errors";
import { designMinSize, type DesignFrame } from "../../shared/design-canvas/schema";
import { latestSaveEpochMs } from "../../shared/design-canvas/ready-for-dev";
import {
  consentDisplayText,
  designAppProblemMessage,
  type DesignAppsSnapshot,
  type DesignAppStatus,
} from "../../shared/design-app";
import type { DesignNode } from "../canvas-adapter-core";
import { APP_FRAME_ENTERED_ATTRIBUTE, holdAppFrameFocusGuard } from "../app-frame-focus-guard";
import { AppViewportRulerToolbar } from "../app-viewport-ruler";
import { useDesignAppsSnapshot } from "../design-app-chip";
import { captureFrameSnapshot, designFrameSnapshots, useFrameSnapshot } from "../frame-snapshots";
import {
  deliverFrameEvent,
  deliverFrameReply,
  registerFrameProbe,
  type FrameProbe,
} from "../frame-probe";
import {
  clearFrameUpdated,
  frameFeedback,
  forgetFrameFeedback,
  hideFrameError,
  noteFrameSignal,
  noteLoadFailed,
  notePageError,
  noteServerState,
  showFrameError,
  useFrameFeedback,
} from "../app-frame-feedback";
import {
  AppFrameErrorCard,
  type ErrorCardLogs,
  type ErrorCardSource,
} from "../app-frame-error-card";
import {
  dropAppTextEdit,
  leaveAppTextEdit,
  takePendingAppTextEdit,
  usePendingAppTextEdit,
} from "../app-text-edits";
import { addErrorChip } from "../app-error-chips";
import { pageGeometry } from "../frame-geometry";
import {
  DESIGN_FRAME_HEADER_PX,
  useDesignNodeActions,
  useDesignNodeActiveResize,
  useDesignNodeAppLastSavedAt,
  useDesignNodeEntered,
  useDesignNodeLive,
  useDesignNodeTrashing,
  useDesignNodeUnresolvedCommentCount,
  useDesignNodeVisible,
} from "./design-node-context";
import { FrameActions } from "./frame-actions";
import {
  AppFrameResizers,
  DesignNodeResizer,
  FrameSkeleton,
  rectOnCanvas,
  useRetiringFrame,
} from "./frame-parts";
import { FrameTitle } from "./frame-title";
import { LayoutGuide } from "./layout-guide";
import { ReadyForDevBadge } from "./ready-for-dev-badge";

/** At most this many bridge messages are read per second per frame; the rest are dropped (D12). */
export const APP_BRIDGE_MESSAGES_PER_SECOND = 60;
/** Pictures of a live app frame are taken at most this often (D16). */
export const APP_FRAME_CAPTURE_GAP_MS = 2000;
/** A picture waits this long after a load or a hot update, so the page has drawn. */
export const APP_FRAME_CAPTURE_SETTLE_MS = 400;
/** Refused navigations show at most one toast per this long per frame; the latest link wins (D16). */
export const APP_FRAME_REFUSED_TOAST_GAP_MS = 1000;
/**
 * Putting a frame back after a blocked way out (S1) is bounded per mount. A
 * frame nobody has entered can't be clicked, so its ways out are its page's
 * own: it is put back once. An entered frame is put back up to three times,
 * and gets them back after the person stays in it a while with no way out,
 * enters it afresh, or presses Reload.
 */
const APP_FRAME_RESTORES_NOT_ENTERED = 1;
const APP_FRAME_RESTORES_ENTERED = 3;
const APP_FRAME_RESTORE_STAY_MS = 10_000;
const monotonicNow = () => performance.now();
/** An in-app path is shown up to this many characters. */
const PATH_CHARS = 60;

const IPV6_SENTENCE =
  "This app runs on IPv6 localhost, which the canvas can't show yet. Restart it on 127.0.0.1.";
const LOCALHOST_SENTENCE = "Design mode only lets apps reach localhost for now.";
const ACTION_FAILED = "Aiden couldn't do that.";
const NO_BREAKPOINTS: readonly number[] = Object.freeze([]);
/**
 * Under this box width the header folds (3c, S92): the device button is an
 * icon. The header is drawn in canvas units, so the box width decides what
 * fits whatever the zoom.
 */
const APP_COMPACT_HEADER_PX = 240;

/** An updated dot clears once its frame has been at least half in view this long, with the window focused (S155). */
export const APP_FRAME_DOT_SEEN_MS = 1000;
const DOT_CHECK_MS = 200;

/** Whether at least half of the element is inside the canvas (or the window, outside one). */
function halfInView(element: HTMLElement): boolean {
  const rect = element.getBoundingClientRect();
  const area = rect.width * rect.height;
  if (!(area > 0)) return false;
  const host = element.closest(".react-flow")?.getBoundingClientRect();
  const left = Math.max(rect.left, host ? host.left : 0);
  const top = Math.max(rect.top, host ? host.top : 0);
  const right = Math.min(rect.right, host ? host.right : window.innerWidth);
  const bottom = Math.min(rect.bottom, host ? host.bottom : window.innerHeight);
  return Math.max(0, right - left) * Math.max(0, bottom - top) >= area / 2;
}

/**
 * S155, S184: the dot goes once the person could have seen the frame: at
 * least half in view for a second, with the window focused and the canvas
 * not hidden (inert) behind the stacked Chat pane.
 */
function useUpdatedDotClear(
  frameId: string,
  updated: boolean,
  content: React.RefObject<HTMLElement | null>,
  now: () => number,
): void {
  const clock = React.useRef(now);
  clock.current = now;
  React.useEffect(() => {
    if (!updated) return;
    let since: number | null = null;
    const timer = setInterval(() => {
      const element = content.current;
      const seen =
        element !== null &&
        document.hasFocus() &&
        element.closest("[inert]") === null &&
        halfInView(element);
      if (!seen) {
        since = null;
        return;
      }
      const at = clock.current();
      if (since === null) since = at;
      else if (at - since >= APP_FRAME_DOT_SEEN_MS) clearFrameUpdated(frameId);
    }, DOT_CHECK_MS);
    return () => clearInterval(timer);
  }, [frameId, updated, content]);
}

/**
 * A fixed sentence over the frame's last picture: the app isn't live here. Its
 * surface is the opaque popover surface; over a still-mounted iframe the
 * iframe is also hidden (S158).
 */
export function AppFrameCard({
  title,
  snapshot,
  children,
}: {
  title: string;
  snapshot: string | undefined;
  children: React.ReactNode;
}) {
  return (
    <div className="relative h-full w-full overflow-hidden rounded-b-button bg-popover">
      <AppFramePicture title={title} snapshot={snapshot} dim />
      <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 bg-popover/80 p-4 text-center">
        {children}
      </div>
    </div>
  );
}

function AppFramePicture({
  title,
  snapshot,
  dim = false,
}: {
  title: string;
  snapshot: string | undefined;
  dim?: boolean;
}) {
  return snapshot ? (
    <img
      src={snapshot}
      alt={title}
      draggable={false}
      className={cn("block h-full w-full object-cover object-top", dim && "opacity-60")}
    />
  ) : (
    <FrameSkeleton title={title} />
  );
}

/** A fresh one-use token for one mount of the iframe (D2). */
function newMountToken(): string {
  return crypto.randomUUID().replace(/-/gu, "");
}

/** The app's status for this frame's root, or a stopped stand-in when the root is a candidate or chosen root with no entry yet. */
function appStatusFor(snapshot: DesignAppsSnapshot, appRoot: string): DesignAppStatus | null {
  const app = snapshot.apps.find((entry) => entry.appRoot === appRoot);
  if (app) return app;
  const candidate = snapshot.candidates.find((entry) => entry.appRoot === appRoot);
  if (!candidate && !snapshot.chosen.includes(appRoot)) return null;
  return {
    workspaceId: snapshot.workspaceId,
    appRoot,
    source: "started",
    frameworkLabel: candidate?.frameworkLabel ?? "App",
    phase: "stopped",
    since: 0,
    revision: -1,
  };
}

/** What a frame that isn't showing its app says, and the one button it may offer. */
type Overlay = { text: string; action?: { label: string; run(): void } };

/** The overlay for an app's phase (D16, S77), or null when it runs. */
function phaseOverlay(
  app: DesignAppStatus,
  act: (action: "start" | "connect" | "retry") => void,
): Overlay | null {
  switch (app.phase) {
    case "running":
      return null;
    case "consent":
      return { text: "Waiting for you to allow the app to run" };
    case "installing":
    case "starting":
      return { text: app.source === "attached" ? "Connecting…" : "Starting…" };
    case "crashed":
      return {
        text: "The app's dev server stopped.",
        action: { label: "Retry", run: () => act("retry") },
      };
    case "stopped": {
      const connect =
        app.source === "attached" &&
        app.url !== undefined &&
        app.problem?.problem !== "attach-url-invalid";
      if (app.problem) {
        return connect
          ? {
              text: designAppProblemMessage(app.problem),
              action: { label: "Connect", run: () => act("connect") },
            }
          : { text: designAppProblemMessage(app.problem) };
      }
      if (app.source === "attached") {
        return connect
          ? { text: "Not connected", action: { label: "Connect", run: () => act("connect") } }
          : { text: "Not connected" };
      }
      return { text: "Not running", action: { label: "Start app", run: () => act("start") } };
    }
  }
}

/** The overlay for a mount that didn't give an origin. */
function mountOverlay(result: DesignAppFrameMountResult, app: DesignAppStatus): Overlay | null {
  if ("origin" in result)
    return result.origin.startsWith("http://[::1]") ? { text: IPV6_SENTENCE } : null;
  switch (result.error) {
    case "too-many-frames":
      return { text: "Too many live frames" };
    case "live-off":
      return { text: "Live apps are off" };
    case "app-not-running":
      // Main no longer ties the app to its address (a holder that is being looked for again).
      return { text: app.source === "attached" ? "Connecting…" : "Starting…" };
    case "unavailable":
      return { text: "This frame can't show the app." };
  }
}

/** The in-app path as the title row shows it: escaped, at most 60 characters. */
function shownPath(path: string): string {
  const escaped = consentDisplayText(path);
  return escaped.length > PATH_CHARS ? `${escaped.slice(0, PATH_CHARS - 1)}…` : escaped;
}

/** A refused link's host as the toast names it, escaped. */
function refusedHost(url: string): { label: string; openable: boolean } {
  try {
    const parsed = new URL(url);
    const openable = parsed.protocol === "http:" || parsed.protocol === "https:";
    return { label: consentDisplayText(parsed.host || parsed.protocol), openable };
  } catch {
    return { label: "That link", openable: false };
  }
}

/**
 * One picture at a time, at most one per 2 s, a moment after the page last
 * changed (D16). Only while the loaded page is showing: a picture due when
 * the page goes (the app stopped, the frame left) is dropped, never taken of
 * the card in its place.
 */
function useAppFrameCaptures(
  frameId: string,
  content: React.RefObject<HTMLElement | null>,
  showing: boolean,
): () => void {
  const last = React.useRef(Number.NEGATIVE_INFINITY);
  const timer = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  const showingRef = React.useRef(showing);
  showingRef.current = showing;
  React.useEffect(() => {
    if (showing) return;
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  }, [showing, frameId]);
  React.useEffect(
    () => () => {
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = null;
    },
    [],
  );
  return React.useCallback(() => {
    if (timer.current !== null) return;
    const wait = Math.max(
      APP_FRAME_CAPTURE_SETTLE_MS,
      last.current + APP_FRAME_CAPTURE_GAP_MS - Date.now(),
    );
    timer.current = setTimeout(() => {
      timer.current = null;
      if (!showingRef.current) return;
      last.current = Date.now();
      const rect = rectOnCanvas(content.current);
      // A frame partly off the canvas isn't taken: the picture would hold whatever covers the rest.
      if (rect) void captureFrameSnapshot(designFrameSnapshots, frameId, 0, rect);
    }, wait);
  }, [frameId, content]);
}

/** Main's notices for this mount: blocked requests, suppressed dialogs, refused links, and putting the frame back. */
export function useAppFrameEvents(
  frameId: string,
  mountToken: string | null,
  onOpenInBrowser: (url: string) => void,
  onRestore: () => void,
  onLoadFailed: (event: Extract<DesignAppFrameEvent, { kind: "load-failed" }>) => void,
): { blocked: number; hosts: string[]; dialogs: AppFrameDialogKind[] } {
  const [state, setState] = React.useState<{
    token: string | null;
    blocked: number;
    hosts: string[];
    dialogs: AppFrameDialogKind[];
  }>({
    token: null,
    blocked: 0,
    hosts: [],
    dialogs: [],
  });
  const openRef = React.useRef(onOpenInBrowser);
  const restoreRef = React.useRef(onRestore);
  const loadFailedRef = React.useRef(onLoadFailed);
  React.useLayoutEffect(() => {
    openRef.current = onOpenInBrowser;
    restoreRef.current = onRestore;
    loadFailedRef.current = onLoadFailed;
  });
  // A layout effect, like the bridge's listener: main may tell a failed load the
  // moment the iframe is in the page, before a passive effect would have subscribed (S159).
  React.useLayoutEffect(() => {
    if (mountToken === null) return;
    let lastToast = Number.NEGATIVE_INFINITY;
    let pending: string | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const toastId = `design-app-refused:${frameId}`;
    const show = (url: string) => {
      lastToast = Date.now();
      const { label, openable } = refusedHost(url);
      toast(`${label} is outside the app`, {
        id: toastId,
        ...(openable
          ? { action: { label: "Open in browser", onClick: () => openRef.current(url) } }
          : {}),
      });
    };
    const off = designCanvasApi.onDesignAppFrame((event) => {
      if (event.frameId !== frameId || event.mountToken !== mountToken) return;
      if (event.kind === "navigation-restore") {
        restoreRef.current();
      } else if (event.kind === "load-failed") {
        // 4b (S159): main saw the frame's own document fail; nothing here came from the page.
        loadFailedRef.current(event);
      } else if (event.kind === "blocked") {
        // Main sends running totals for this mount.
        setState((current) =>
          current.token === mountToken && current.blocked >= event.count
            ? current
            : {
                ...(current.token === mountToken ? current : { dialogs: [] }),
                token: mountToken,
                blocked: event.count,
                hosts: event.hosts,
              },
        );
      } else if (event.kind === "dialog-suppressed") {
        setState((current) =>
          current.token === mountToken && current.dialogs.includes(event.dialog)
            ? current
            : {
                ...(current.token === mountToken
                  ? current
                  : { blocked: 0, hosts: [], dialogs: [] }),
                token: mountToken,
                dialogs: [...(current.token === mountToken ? current.dialogs : []), event.dialog],
              },
        );
      } else if (event.kind === "navigation-refused") {
        // Coalesced: at most one toast a second, and the one shown carries the latest link.
        pending = event.url;
        if (timer !== null) return;
        const wait = lastToast + APP_FRAME_REFUSED_TOAST_GAP_MS - Date.now();
        if (wait <= 0) {
          show(pending);
          pending = null;
          return;
        }
        timer = setTimeout(() => {
          timer = null;
          if (pending !== null) show(pending);
          pending = null;
        }, wait);
      }
    });
    return () => {
      off();
      if (timer !== null) clearTimeout(timer);
    };
  }, [frameId, mountToken]);
  return state.token === mountToken ? state : { blocked: 0, hosts: [], dialogs: [] };
}

export function BlockedLabel({
  blocked,
  hosts,
  dialogs,
}: {
  blocked: number;
  hosts: string[];
  dialogs: AppFrameDialogKind[];
}) {
  if (blocked === 0 && dialogs.length === 0) return null;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button
          variant="bar"
          size="small"
          className="nodrag text-tertiary"
          onPointerDown={(event) => event.stopPropagation()}
          onDoubleClick={(event) => event.stopPropagation()}
        >
          {blocked > 0 ? `${blocked} blocked` : "Dialogs off"}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-72 p-3">
        <div className="flex flex-col gap-2 text-small">
          {hosts.length > 0 ? (
            <ul aria-label="Blocked hosts" className="flex flex-col gap-0.5">
              {hosts.map((host) => (
                <li key={host} className="break-all text-primary">
                  {consentDisplayText(host)}
                </li>
              ))}
            </ul>
          ) : null}
          {hosts.length >= APP_FRAME_BLOCKED_HOSTS ? (
            <span className="text-secondary">Other hosts may not be listed.</span>
          ) : null}
          {dialogs.length > 0 ? (
            <span className="text-secondary">
              Dialogs are turned off on the canvas: {dialogs.join(", ")}
            </span>
          ) : null}
          <span className="text-secondary">{LOCALHOST_SENTENCE}</span>
        </div>
      </PopoverContent>
    </Popover>
  );
}

/** 4b (S158): the status row's Error label; it shows a card the person hid with Show page. */
function ErrorLabel({ onShow }: { onShow(): void }) {
  return (
    <Button
      variant="bar"
      size="small"
      className="nodrag text-status-red"
      onPointerDown={(event) => event.stopPropagation()}
      onDoubleClick={(event) => event.stopPropagation()}
      onClick={onShow}
    >
      Error
    </Button>
  );
}

/** A crashed app's last output, read once per run and shared by every frame of it. */
const crashLogs = new Map<string, Promise<string[]>>();
function crashLogLines(chatId: string, app: DesignAppStatus): Promise<string[]> {
  const key = [chatId, app.appRoot, app.since, app.revision].join("\n");
  let lines = crashLogs.get(key);
  if (!lines) {
    lines = readLastLogLines(chatId, app.appRoot).catch(() => []);
    crashLogs.set(key, lines);
    if (crashLogs.size > 16) crashLogs.delete(crashLogs.keys().next().value as string);
  }
  return lines;
}

/** 4b (S162, S181): the last error each frame told main, with its run and route, so a remount never repeats it or sends a null it didn't mean. */
const reportedErrors = new Map<string, { run: string; route: string; key: string }>();
/**
 * A report goes this long after the error first changes, with the error as it is then, so a burst of more
 * is one report. S328: a later change doesn't push it back, so a page that never stops erroring still reports.
 */
export const APP_FRAME_ERROR_REPORT_MS = 250;

export function resetReportedFrameErrorsForTests(): void {
  reportedErrors.clear();
}

/** Tells main this frame's page or load error for canvas_read, 250 ms after it changes; null only after a non-null. */
function useReportFrameError(
  chatId: string,
  frameId: string,
  route: string,
  enabled: boolean,
  run: string | null,
  error: DesignAppFrameError | null,
): void {
  const report: AppFrameErrorReport["error"] =
    enabled && error && error.origin !== "server"
      ? {
          origin: error.origin,
          message: error.message,
          ...(error.origin === "page" && error.at ? { at: error.at } : {}),
          ...(error.origin === "page" && error.more > 0 ? { more: error.more } : {}),
        }
      : null;
  const key = report === null ? null : JSON.stringify(report);
  const latest = React.useRef({ enabled, run, key, chatId, frameId, route });
  latest.current = { enabled, run, key, chatId, frameId, route };
  const pending = React.useRef<ReturnType<typeof setTimeout> | null>(null);
  React.useEffect(() => {
    // Main keeps a run's errors only while it runs (S181): nothing is told between runs,
    // and a new run, or another route, hears the error again.
    if (!enabled || run === null || pending.current !== null) return;
    pending.current = setTimeout(() => {
      pending.current = null;
      // S328: what the frame shows when the report goes, not when it was first due.
      const now = latest.current;
      if (!now.enabled || now.run === null) return;
      const last = reportedErrors.get(now.frameId);
      const same = last !== undefined && last.run === now.run && last.route === now.route;
      if (now.key === null) {
        if (last === undefined) return;
        reportedErrors.delete(now.frameId);
        // Main already forgot an older run's or route's error.
        if (!same) return;
      } else {
        if (same && last.key === now.key) return;
        reportedErrors.set(now.frameId, { run: now.run, route: now.route, key: now.key });
      }
      const sent = now.key === null ? null : (JSON.parse(now.key) as AppFrameErrorReport["error"]);
      void designCanvasApi
        .reportAppFrameError(now.chatId, { frameId: now.frameId, route: now.route, error: sent })
        .catch(() => undefined);
    }, APP_FRAME_ERROR_REPORT_MS);
  }, [enabled, run, key, chatId, frameId, route]);
  React.useEffect(
    () => () => {
      if (pending.current !== null) clearTimeout(pending.current);
      pending.current = null;
    },
    [],
  );
}

/** The error card's source: main's name for a page error's `at`, resolved once per error (S157). */
function useErrorSource(
  chatId: string,
  frameId: string,
  error: DesignAppFrameError | null,
): ErrorCardSource | undefined {
  const at = error?.origin === "page" ? error.at : undefined;
  const key = at ? `${at.path}\n${at.line ?? ""}` : null;
  const atRef = React.useRef(at);
  React.useInsertionEffect(() => {
    atRef.current = at;
  }, [at]);
  const [found, setFound] = React.useState<{ key: string; source: ErrorCardSource } | null>(null);
  React.useEffect(() => {
    const currentAt = atRef.current;
    if (key === null || !currentAt) return;
    let alive = true;
    void designCanvasApi
      .designElementSource(chatId, {
        frameId,
        path: currentAt.path,
        ...(currentAt.line !== undefined ? { line: currentAt.line } : {}),
      })
      .then(
        (result) => (result && "path" in result ? result : null),
        () => null,
      )
      .then((result) => {
        if (!alive) return;
        setFound({
          key,
          source: result
            ? {
                state: "found",
                text: result.line !== undefined ? `${result.path}:${result.line}` : result.path,
              }
            : { state: "missing" },
        });
      });
    return () => {
      alive = false;
    };
    // `at` is read through its key.
  }, [chatId, frameId, key]);
  if (error?.origin !== "page") return undefined;
  if (key === null) return { state: "missing" };
  return found?.key === key ? found.source : { state: "pending" };
}

export type AppFrameProps = {
  frame: DesignFrame;
  chatId: string;
  selected?: boolean;
  /** One of the canvas's live frames (the six-live limit). */
  live: boolean;
  /** False while the enclosing design canvas region is hidden. */
  canvasVisible?: boolean;
  entered: boolean;
  onEnter(): void;
  /** The page's Esc asked to leave (only acted on while entered). */
  onLeave(): void;
  onOpenInBrowser(url: string): void;
  titleSlot?: React.ReactNode;
  actions?: React.ReactNode;
  /** A monotonic clock for the restore bound (tests pass their own). */
  now?: () => number;
  /** 3c (S91): what the frame draws with its page's breakpoints (the resize ruler); display only. */
  ruler?: (breakpoints: readonly number[]) => React.ReactNode;
  /** 3c (S96): dimmed while its page's file goes to the Trash. */
  busy?: boolean;
  /** Settles once the canvas holding this frame is saved, before main is asked to mount it. */
  beforeMount?: () => Promise<unknown>;
  /** H7: count of unresolved comments anchored to this frame, for Ready for Dev staleness. */
  openComments?: number;
  /** H7: session-level app-root save timestamp (survives canvas unmount). */
  appSavedAtMs?: number | null;
};

/** An app frame's body and title row. */
export function AppFrame({
  frame,
  chatId,
  selected = false,
  live,
  canvasVisible = true,
  entered,
  onEnter,
  onLeave,
  onOpenInBrowser,
  titleSlot,
  actions,
  now = monotonicNow,
  ruler,
  busy = false,
  beforeMount,
  openComments = 0,
  appSavedAtMs = null,
}: AppFrameProps) {
  const { designLive } = useAppCapabilities();
  const snapshotOfApps = useDesignAppsSnapshot(chatId, designLive);
  const appRoot = frame.appRoot ?? ".";
  const route = frame.route ?? "/";
  const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
  const scale = frame.scale ?? APP_DEFAULT_SCALE;
  const contentHeight = Math.max(0, frame.h - DESIGN_FRAME_HEADER_PX);
  const { snapshot } = useFrameSnapshot(frame.id, 0);
  // 4b (S156): the frame's error and updated mark live in the feedback store, which outlives mounts.
  const feedback = useFrameFeedback(frame.id);
  const error = designLive ? feedback.error : null;
  const cardError = error && !feedback.errorHidden ? error : null;

  // ── The app's status, with the instant rule for Start, Connect and Retry ──
  const base = snapshotOfApps ? appStatusFor(snapshotOfApps, appRoot) : null;
  const [override, setOverride] = React.useState<DesignAppStatus | null>(null);
  const app =
    base && override && override.appRoot === base.appRoot && override.revision >= base.revision
      ? override
      : base;
  const act = React.useCallback(
    (action: "start" | "connect" | "retry") => {
      if (!base) return;
      setOverride({ ...base, phase: "starting", problem: undefined });
      const call =
        action === "retry"
          ? designAppApi.retry(chatId, base.appRoot)
          : designAppApi.start(chatId, base.appRoot);
      call.then(
        (result) => {
          if (result.problem && result.phase === base.phase) {
            setOverride(null);
            toast.error(designAppProblemMessage(result.problem));
            return;
          }
          setOverride(result);
        },
        (error: unknown) => {
          setOverride(null);
          toast.error(error instanceof Error && error.message ? error.message : ACTION_FAILED);
        },
      );
    },
    [base, chatId],
  );

  // ── Mounting: main answers the origin for a fresh token (D2) ──
  const running =
    designLive &&
    app?.phase === "running" &&
    typeof app.origin === "string" &&
    isAppFrameId(frame.id);
  const [nonce, setNonce] = React.useState(0);
  const mountKey = running && live ? `${app.origin}|${nonce}` : null;
  const [mount, setMount] = React.useState<{
    key: string;
    token: string;
    revision: number;
    result: DesignAppFrameMountResult | null;
  } | null>(null);
  const revisionRef = React.useRef(app?.revision ?? 0);
  revisionRef.current = app?.revision ?? 0;
  const beforeMountRef = React.useRef(beforeMount);
  beforeMountRef.current = beforeMount;
  React.useEffect(() => {
    if (mountKey === null) {
      setMount(null);
      return;
    }
    let alive = true;
    const token = newMountToken();
    setMount({ key: mountKey, token, revision: revisionRef.current, result: null });
    // Main finds the frame on the saved canvas: a frame an undo or redo brought back is saved first.
    const saved = beforeMountRef.current
      ? beforeMountRef.current().catch(() => undefined)
      : Promise.resolve();
    void saved
      .then(() => (alive ? designCanvasApi.mountDesignAppFrame(chatId, frame.id, token) : null))
      .then(
        (result) => {
          if (alive && result)
            setMount((current) => (current?.token === token ? { ...current, result } : current));
        },
        () => {
          if (alive)
            setMount((current) =>
              current?.token === token ? { ...current, result: { error: "unavailable" } } : current,
            );
        },
      );
    return () => {
      alive = false;
    };
  }, [mountKey, chatId, frame.id]);
  // Main didn't tie the app to its address yet: try again once its status moves.
  const currentRevision = app?.revision ?? 0;
  React.useEffect(() => {
    if (
      mount?.result &&
      "error" in mount.result &&
      mount.result.error === "app-not-running" &&
      currentRevision !== mount.revision
    ) {
      setNonce((value) => value + 1);
    }
  }, [mount, currentRevision]);

  const origin =
    mount &&
    mount.key === mountKey &&
    mount.result &&
    "origin" in mount.result &&
    !mount.result.origin.startsWith("http://[::1]")
      ? mount.result.origin
      : null;
  const token = origin !== null ? mount!.token : null;

  // ── The iframe, the picture under it, and leaving the live set ──
  const iframeRef = React.useRef<HTMLIFrameElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const [loadedKey, setLoadedKey] = React.useState<string | null>(null);
  const iframeKey = origin !== null ? `${origin}|${token}` : null;
  // The last iframe shown, kept while the frame leaves the live set so its picture can be taken first.
  const [retained, setRetained] = React.useState<{
    key: string;
    origin: string;
    token: string;
  } | null>(null);
  if (iframeKey !== null && retained?.key !== iframeKey)
    setRetained({ key: iframeKey, origin: origin!, token: token! });
  // The iframe went while the frame stayed live (the app stopped or moved): there's nothing left to retire.
  else if (iframeKey === null && live && retained !== null) setRetained(null);
  // N1 (S169): this document's iframe load and bridge ready have both arrived.
  const [readyDocument, setReadyDocument] = React.useState<string | null>(null);
  const [stuckKey, setStuckKey] = React.useState<string | null>(null);
  const currentKey = iframeKey ?? retained?.key ?? null;
  const retiring = useRetiringFrame({
    frameId: frame.id,
    version: 0,
    live,
    canvasVisible,
    // Retiring takes a picture: never of an error card, a stuck frame or a document that didn't load (N1).
    showing:
      loadedKey !== null &&
      loadedKey === currentKey &&
      readyDocument === currentKey &&
      error === null &&
      stuckKey !== currentKey,
    content: contentRef,
  });
  const shown =
    iframeKey !== null
      ? { key: iframeKey, origin: origin!, token: token! }
      : retiring
        ? retained
        : null;
  const loaded = shown !== null && loadedKey === shown.key;

  // Set when the page keeps leading out of the app and the frame stops putting it back (S1).
  const stuck = shown !== null && stuckKey === shown.key;
  // S179: a page or load card over a live page blocks the frame like a stuck one.
  const pageCard = cardError !== null && cardError.origin !== "server" && shown !== null;
  const blocked = stuck || pageCard;

  // Entering holds for the page that was on screen when the person entered:
  // once it goes (the app stopped, restarted or moved), or the frame is stuck
  // behind its card, the frame is left and goes inert. A frame entered with
  // no page is left at once.
  const [enteredKey, setEnteredKey] = React.useState<string | null>(null);
  if (entered && enteredKey === null && iframeKey !== null) setEnteredKey(iframeKey);
  else if (!entered && enteredKey !== null) setEnteredKey(null);
  const inside = entered && iframeKey !== null && enteredKey === iframeKey && !blocked;
  const stale =
    entered && (blocked || iframeKey === null || (enteredKey !== null && enteredKey !== iframeKey));
  const leaveRef = React.useRef(onLeave);
  React.useLayoutEffect(() => {
    leaveRef.current = onLeave;
  });
  React.useEffect(() => {
    if (stale) leaveRef.current();
  }, [stale]);

  // S156: no picture while the frame shows an error; the last good one stays.
  const requestCapture = useAppFrameCaptures(
    frame.id,
    contentRef,
    loaded && !stuck && error === null,
  );
  // N1 and review note 1: a load's picture waits for both the iframe's load and the page's ready, in
  // either order. The pair resets after it fires; `readyDocument` stays until the document changes.
  const seen = React.useRef<{ key: string | null; load: boolean; ready: boolean }>({
    key: null,
    load: false,
    ready: false,
  });
  const markSeen = React.useCallback(
    (key: string, kind: "load" | "ready") => {
      if (seen.current.key !== key) seen.current = { key, load: false, ready: false };
      seen.current[kind] = true;
      if (!seen.current.load || !seen.current.ready) return;
      seen.current = { key, load: false, ready: false };
      setReadyDocument(key);
      requestCapture();
    },
    [requestCapture],
  );
  const forgetDocument = React.useCallback((key: string | null) => {
    seen.current = { key, load: false, ready: false };
    setReadyDocument(null);
  }, []);

  // S75: one document-level guard while any app frame shows a page. A layout
  // effect, so it is up in the same commit that puts the iframe in the DOM:
  // a passive effect runs a task later, and a focus move in between went
  // unanswered.
  const framing = shown !== null;
  React.useLayoutEffect(() => (framing ? holdAppFrameFocusGuard() : undefined), [framing]);

  // ── The page's bridge: untrusted, bounded, 60 a second ──
  const [page, setPage] = React.useState<{ key: string; path: string | null }>({
    key: "",
    path: null,
  });
  // 4b (S156): the frame's error and updated mark live in the feedback store, which outlives mounts.
  useUpdatedDotClear(frame.id, designLive && feedback.updated, contentRef, now);
  // A new route (3b: canvas_update_frame or the picker retargets the frame)
  // starts clean: the old route's path, error, load and stuck state don't carry over.
  // 3c (S91): the page's breakpoints, for this mount's page only.
  const [breakpoints, setBreakpoints] = React.useState<{
    key: string | null;
    widths: readonly number[];
  }>({ key: null, widths: [] });
  const [routeShown, setRouteShown] = React.useState(route);
  if (routeShown !== route) {
    setRouteShown(route);
    setBreakpoints({ key: null, widths: [] });
    setPage({ key: "", path: null });
    setLoadedKey(null);
    setStuckKey(null);
    setReadyDocument(null);
  }
  const frameId = frame.id;
  // 4b (S156, S181): a new route forgets the old route's errors and mark; a remount keeps them.
  const feedbackRoute = React.useRef(route);
  React.useLayoutEffect(() => {
    if (feedbackRoute.current === route) return;
    feedbackRoute.current = route;
    forgetFrameFeedback(frameId);
  }, [route, frameId]);
  const pageState = shown && page.key === shown.key ? page : { key: shown?.key ?? "", path: null };
  const enteredRef = React.useRef({ entered: inside, onLeave, dark: frame.colorScheme === "dark" });
  React.useLayoutEffect(() => {
    enteredRef.current = { entered: inside, onLeave, dark: frame.colorScheme === "dark" };
  });
  const shownKey = shown?.key ?? null;
  const shownOrigin = shown?.origin ?? null;
  const pageBreakpoints =
    shownKey !== null && breakpoints.key === shownKey ? breakpoints.widths : NO_BREAKPOINTS;
  /** The scheme this mount's page was last told (a page starts light until told). */
  const postedScheme = React.useRef<{ key: string | null; dark: boolean }>({
    key: null,
    dark: false,
  });
  // 4a (S122): which load of this mount's page is on screen; every "ready" is a new one.
  const pageLoads = React.useRef(0);
  // 4b (S176): a mount's first ready isn't a save's signal; a reload's is.
  const readies = React.useRef<{ key: string | null; count: number }>({ key: null, count: 0 });
  // A new route on the same mount starts its count, and its load-and-ready pair, afresh:
  // its first ready isn't a save (S176), and an old route's half never pairs with the new one's.
  const pairedRoute = React.useRef(route);
  React.useLayoutEffect(() => {
    if (pairedRoute.current === route) return;
    pairedRoute.current = route;
    seen.current = { key: null, load: false, ready: false };
    readies.current = { key: null, count: 0 };
  }, [route]);
  const viewportWidthRef = React.useRef(viewport.width);
  viewportWidthRef.current = viewport.width;
  // A layout effect: the frame listens from the commit that shows its page, and a route's old listener never outlives
  // the commit that replaced it. A passive effect left a gap after the iframe was in the page, in which its first
  // message was dropped (or read against the old route's key).
  React.useLayoutEffect(() => {
    if (shownKey === null || shownOrigin === null) return;
    let windowStart = 0;
    let used = 0;
    const receive = (event: MessageEvent) => {
      const guest = iframeRef.current?.contentWindow;
      // A detached frame has no window; a sourceless message must never match.
      if (!guest || event.source !== guest || event.origin !== shownOrigin) return;
      // S326: the budget is counted before `data` is read. Chromium unpacks a message's data only when it
      // is read, so a page flooding megabyte messages has those past the budget dropped unread.
      const now = Date.now();
      if (now - windowStart >= 1000) {
        windowStart = now;
        used = 0;
      }
      if (used >= APP_BRIDGE_MESSAGES_PER_SECOND) return;
      used += 1;
      const message = parseAppBridgeMessage(event.data, event.origin);
      if (!message) return;
      switch (message.type) {
        case "ready":
          // A fresh page starts in its own scheme.
          postedScheme.current = { key: shownKey, dark: enteredRef.current.dark };
          if (enteredRef.current.dark)
            postToAppPage(guest, shownOrigin, { type: "set-scheme", dark: true });
          pageLoads.current += 1;
          if (readies.current.key !== shownKey) readies.current = { key: shownKey, count: 0 };
          readies.current.count += 1;
          noteFrameSignal(frameId, "ready", performance.now(), {
            counts: readies.current.count > 1,
          });
          markSeen(shownKey, "ready");
          deliverFrameEvent(frameId, {
            type: "ready",
            pageKey: `${shownKey}#${pageLoads.current}`,
          });
          return;
        case "route":
          setPage({ key: shownKey, path: message.path });
          return;
        case "error": {
          const error = {
            origin: "page" as const,
            kind: message.kind,
            message: message.message,
            ...(message.at ? { at: message.at } : {}),
            more: 0,
          };
          notePageError(frameId, error, performance.now());
          deliverFrameEvent(frameId, { type: "error", error });
          return;
        }
        case "hmr":
          // S156: an update under an error card takes no picture; the next load after it clears does.
          if (frameFeedback(frameId).error === null) requestCapture();
          noteFrameSignal(frameId, "hmr", performance.now());
          deliverFrameEvent(frameId, { type: "hmr" });
          return;
        case "settled":
          // 4b (S153): the answer to the save feedback's expect-update.
          deliverFrameReply(frameId, `${shownKey}#${pageLoads.current}`, message);
          return;
        case "edit-start":
        case "edit-end":
          // 4b (S173): one request, two answers, so they travel as events.
          if (message.type === "edit-start")
            deliverFrameEvent(frameId, {
              type: "edit-start",
              pageKey: `${shownKey}#${pageLoads.current}`,
              message,
            });
          else
            deliverFrameEvent(frameId, {
              type: "edit-end",
              pageKey: `${shownKey}#${pageLoads.current}`,
              message,
            });
          return;
        case "scroll":
          deliverFrameEvent(frameId, { type: "scroll", x: message.x, y: message.y });
          return;
        case "inspected":
        case "measured":
        case "source":
        case "picked":
        case "anchors":
        case "tokens":
        case "scanned":
          // 4a and 5a (S253): answers to the canvas's requests, matched by the probe (S122).
          deliverFrameReply(frameId, `${shownKey}#${pageLoads.current}`, message);
          return;
        case "escape":
          if (enteredRef.current.entered) enteredRef.current.onLeave();
          return;
        case "breakpoints":
          setBreakpoints({ key: shownKey, widths: message.widths });
          return;
      }
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [shownKey, shownOrigin, requestCapture, frameId, markSeen]);

  // 4b (S171, S187): Edit text. Once the frame is entered (not inert) on the session's page load, the iframe
  // takes focus and its page is asked to edit the inspector's element; leaving with an edit open commits it.
  const pendingEdit = usePendingAppTextEdit(frameId);
  React.useEffect(() => {
    if (!inside || !pendingEdit || shownKey === null || shownOrigin === null) return;
    const requestId = takePendingAppTextEdit(frameId, `${shownKey}#${pageLoads.current}`);
    if (requestId === null) return;
    iframeRef.current?.focus({ preventScroll: true });
    postToAppPage(iframeRef.current?.contentWindow, shownOrigin, { type: "edit-begin", requestId });
  }, [inside, pendingEdit, shownKey, shownOrigin, frameId]);
  const wasInside = React.useRef(false);
  React.useEffect(() => {
    const was = wasInside.current;
    wasInside.current = inside;
    if (!was || inside || shownOrigin === null) return;
    if (leaveAppTextEdit(frameId))
      postToAppPage(iframeRef.current?.contentWindow, shownOrigin, {
        type: "edit-finish",
        cancel: false,
      });
  }, [inside, shownOrigin, frameId]);
  React.useEffect(() => () => dropAppTextEdit(frameId), [frameId]);

  // 4a (S122): the canvas's line to this page, while it is on screen.
  React.useLayoutEffect(() => {
    if (shownKey === null || shownOrigin === null) return;
    const geometry = () => pageGeometry(iframeRef.current, viewportWidthRef.current);
    const probe: FrameProbe = {
      frameId,
      kind: "app",
      get pageKey() {
        return `${shownKey}#${pageLoads.current}`;
      },
      post: (command) =>
        postToAppPage(iframeRef.current?.contentWindow, shownOrigin, command as AppBridgeCommand),
      pagePoint: (clientX, clientY) => geometry()?.pagePoint(clientX, clientY) ?? null,
      screenRect: (page) => geometry()?.screenRect(page, frameId) ?? null,
    };
    return registerFrameProbe(probe);
  }, [shownKey, shownOrigin, frameId]);

  // The Dark switch: posted to this frame's page only, once it has loaded,
  // whenever the page wasn't last told the switch's state (so a press before
  // load is sent at load).
  const dark = frame.colorScheme === "dark";
  React.useEffect(() => {
    if (!loaded || shownKey === null || shownOrigin === null) return;
    const told = postedScheme.current.key === shownKey ? postedScheme.current.dark : false;
    if (told === dark) return;
    postedScheme.current = { key: shownKey, dark };
    postToAppPage(iframeRef.current?.contentWindow, shownOrigin, { type: "set-scheme", dark });
    // 5a (S264): messages from one window arrive in order, so a token read sent after this sees the new scheme.
    deliverFrameEvent(frameId, { type: "scheme", dark });
  }, [dark, loaded, shownKey, shownOrigin, frameId]);

  // S1, D1: main says the window's frame-src left the frame on Chromium's blocked
  // page; it goes back to the last path its own page reported, or its route.
  // Bounded per mount (see APP_FRAME_RESTORES_*), never by what the page says:
  // the restore after one to a path always goes to the route, and a way out
  // past the budget stops the reloads; the frame then says so and offers Reload.
  const lastPathRef = React.useRef<string | null>(null);
  lastPathRef.current =
    pageState.path !== null && isAppRoute(pageState.path) ? pageState.path : null;
  type Restores = { key: string | null; count: number; lastAt: number | null; toPath: boolean };
  const restores = React.useRef<Restores>({ key: null, count: 0, lastAt: null, toPath: false });
  const clockRef = React.useRef(now);
  clockRef.current = now;
  const insideRef = React.useRef(inside);
  insideRef.current = inside;
  const insideSince = React.useRef<number | null>(null);
  React.useEffect(() => {
    if (!inside) {
      insideSince.current = null;
      return;
    }
    // A fresh enter gives the frame its restores back.
    insideSince.current = clockRef.current();
    restores.current = { ...restores.current, count: 0 };
  }, [inside]);
  // The new route gets its own restores.
  React.useLayoutEffect(() => {
    restores.current = { key: null, count: 0, lastAt: null, toPath: false };
  }, [route]);
  const stuckRef = React.useRef(stuck);
  stuckRef.current = stuck;
  const forgetPath = React.useCallback(() => {
    lastPathRef.current = null;
    setPage((current) => (current.key === shownKey ? { ...current, path: null } : current));
  }, [shownKey]);
  const restore = React.useCallback(() => {
    const iframe = iframeRef.current;
    if (!iframe || shownOrigin === null || shownKey === null || stuckRef.current) return;
    const at = clockRef.current();
    const previous: Restores =
      restores.current.key === shownKey
        ? restores.current
        : { key: shownKey, count: 0, lastAt: null, toPath: false };
    const enteredNow = insideRef.current;
    let count = previous.count;
    // The person stayed in the frame a while since entering and since its last way out.
    const stayedFrom = Math.max(
      previous.lastAt ?? Number.NEGATIVE_INFINITY,
      insideSince.current ?? Number.POSITIVE_INFINITY,
    );
    if (enteredNow && at - stayedFrom >= APP_FRAME_RESTORE_STAY_MS) count = 0;
    count += 1;
    if (count > (enteredNow ? APP_FRAME_RESTORES_ENTERED : APP_FRAME_RESTORES_NOT_ENTERED)) {
      restores.current = { key: shownKey, count, lastAt: at, toPath: false };
      stuckRef.current = true;
      setStuckKey(shownKey);
      return;
    }
    let path = lastPathRef.current;
    if (previous.toPath) {
      path = null;
      forgetPath();
    }
    restores.current = {
      key: shownKey,
      count,
      lastAt: at,
      toPath: path !== null && path !== route,
    };
    forgetDocument(shownKey);
    iframe.src = `${shownOrigin}${path ?? route}`;
  }, [shownOrigin, shownKey, route, forgetPath, forgetDocument]);
  const reload = () => {
    const iframe = iframeRef.current;
    restores.current = { key: shownKey, count: 0, lastAt: null, toPath: false };
    stuckRef.current = false;
    forgetPath();
    setStuckKey(null);
    forgetDocument(shownKey);
    if (iframe && shownOrigin !== null) iframe.src = `${shownOrigin}${route}`;
  };
  const onLoadFailed = (event: Extract<DesignAppFrameEvent, { kind: "load-failed" }>) => {
    forgetDocument(shownKey);
    const failure =
      event.reason === "http"
        ? { reason: event.reason, status: event.status }
        : { reason: event.reason, code: event.code };
    noteLoadFailed(frameId, loadFailureSentence(failure, route), performance.now());
  };
  const events = useAppFrameEvents(
    frame.id,
    shown?.token ?? null,
    onOpenInBrowser,
    restore,
    onLoadFailed,
  );

  // 4b (S156): the app's server crashed while this frame shows it; it clears when the phase moves on.
  const crashed = designLive && app?.phase === "crashed";
  const exitCode = app?.exitCode;
  const exitSignal = app?.signal;
  // Server beats every other error, so the card follows the phase at once; the store hears it for the minimap.
  const serverError = React.useMemo<Extract<DesignAppFrameError, { origin: "server" }> | null>(
    () =>
      crashed
        ? {
            origin: "server",
            message: serverStoppedSentence({ exitCode, signal: exitSignal }),
            ...(typeof exitCode === "number" ? { exitCode } : {}),
            ...(exitSignal ? { signal: exitSignal } : {}),
          }
        : null,
    [crashed, exitCode, exitSignal],
  );
  const hasApp = app !== null && app !== undefined;
  React.useEffect(() => {
    if (designLive && hasApp) noteServerState(frameId, serverError);
  }, [designLive, hasApp, serverError, frameId]);
  const serverCard = serverError !== null;
  const [logs, setLogs] = React.useState<{ key: string; lines: string[] } | null>(null);
  const logsKey = serverCard && app ? `${app.appRoot}\n${app.since}\n${app.revision}` : null;
  const attached = app?.source === "attached";
  const appRef = React.useRef(app);
  React.useInsertionEffect(() => {
    appRef.current = app;
  }, [app]);
  React.useEffect(() => {
    const currentApp = appRef.current;
    if (logsKey === null || attached || !currentApp) return;
    let alive = true;
    void crashLogLines(chatId, currentApp).then((lines) => {
      if (alive) setLogs({ key: logsKey, lines });
    });
    return () => {
      alive = false;
    };
    // The key names the run; `app` is read for it.
  }, [logsKey, attached, chatId]);
  const cardLogs: ErrorCardLogs | undefined = !serverCard
    ? undefined
    : attached
      ? { state: "unseen" }
      : logs && logs.key === logsKey
        ? { state: "lines", lines: logs.lines }
        : { state: "loading" };
  const cardSource = useErrorSource(chatId, frameId, error);
  useReportFrameError(
    chatId,
    frameId,
    route,
    designLive,
    app?.phase === "running" ? String(app.since) : null,
    error,
  );
  const sourceLine = cardSource?.state === "found" ? cardSource.text : undefined;

  // 4b (S158): one polite announcement per new page or load error, never per "more"; a crash is the chip's (S183).
  // The same words twice still change the live region, so a second error is heard.
  const [said, setSaid] = React.useState("");
  const announce = React.useCallback(
    (text: string) => setSaid((previous) => (previous === text ? `${text}\u00a0` : text)),
    [],
  );
  const announced = React.useRef<string | null>(null);
  const errorKey = error && error.origin !== "server" ? `${error.origin}\n${error.message}` : null;
  React.useEffect(() => {
    if (errorKey === null) {
      announced.current = null;
      return;
    }
    if (announced.current === errorKey) return;
    announced.current = errorKey;
    announce(`Error in ${frame.title}`);
  }, [announce, errorKey, frame.title]);

  const workspaceId = snapshotOfApps?.workspaceId;
  const fixWithAiden = (shownError: DesignAppFrameError) => {
    if (!workspaceId) return;
    void addErrorChip({
      chatId,
      workspaceId,
      chip: {
        origin: shownError.origin,
        appRoot,
        frameId,
        frameTitle: frame.title,
        route,
        viewport,
        look: frame.colorScheme === "dark" ? "dark" : "light",
        message: shownError.message,
        ...(sourceLine ? { source: sourceLine } : {}),
        ...(shownError.origin === "page" && shownError.more > 0 ? { more: shownError.more } : {}),
      },
      ...(shownError.origin === "server" && !attached ? { logs: { appRoot } } : {}),
      announce,
    });
  };
  const copyError = (shownError: DesignAppFrameError) => {
    const text = errorReference({
      message: shownError.message,
      ...(sourceLine ? { source: sourceLine } : {}),
      route,
      ...(cardLogs?.state === "lines" ? { logs: cardLogs.lines } : {}),
    });
    void navigator.clipboard?.writeText(text).then(
      () => announce("Copied the error"),
      () => toast.error("Couldn't copy that."),
    );
  };
  const errorCard = (shownError: DesignAppFrameError, onRetry?: () => void) => (
    <AppFrameErrorCard
      error={shownError}
      source={cardSource}
      logs={cardLogs}
      onFix={() => fixWithAiden(shownError)}
      onCopy={() => copyError(shownError)}
      onShowPage={() => hideFrameError(frameId)}
      onReload={reload}
      onRetry={onRetry}
    />
  );

  // ── What the body shows ──
  let card: React.ReactNode = null;
  let overlay: Overlay | null = null;
  if (!designLive) card = "Live apps are off";
  else if (snapshotOfApps === null) card = designAppProblemMessage({ problem: "unavailable" });
  else if (snapshotOfApps !== undefined && !app) card = "This app isn't in this workspace";
  else if (app) {
    overlay = phaseOverlay(app, act);
    if (!overlay && live && mount?.key === mountKey && mount?.result)
      overlay = mountOverlay(mount.result, app);
  }

  const statusRow = (
    <>
      <ReadyForDevBadge
        frame={frame}
        lastSavedAtMs={latestSaveEpochMs(feedback.lastChangedEpochMs, appSavedAtMs)}
        openComments={openComments}
      />
      {pageState.path !== null && pageState.path !== route ? (
        <span className="max-w-48 truncate" title={consentDisplayText(pageState.path)}>
          {shownPath(pageState.path)}
        </span>
      ) : null}
      {/* 3c (S92): with design live on, the device button names the size instead. */}
      {designLive ? null : <span>{`${viewport.width} × ${viewport.height}`}</span>}
      {error && feedback.errorHidden ? <ErrorLabel onShow={() => showFrameError(frameId)} /> : null}
      <BlockedLabel {...events} />
    </>
  );

  // Only a page on screen in the live set can be entered (not a card, a picture or a retiring frame).
  const enterable = card === null && live && iframeKey !== null && !blocked;

  let body: React.ReactNode;
  if (card !== null) {
    body = (
      <AppFrameCard title={frame.title} snapshot={snapshot}>
        <span className="text-strong text-secondary">{card}</span>
      </AppFrameCard>
    );
  } else if (overlay && !shown && serverError) {
    body = (
      <AppFrameCard title={frame.title} snapshot={snapshot}>
        {errorCard(serverError, overlay.action?.run)}
      </AppFrameCard>
    );
  } else if (overlay && !shown) {
    body = (
      <AppFrameCard title={frame.title} snapshot={snapshot}>
        <span className="text-strong text-secondary">{overlay.text}</span>
        {overlay.action ? (
          <Button
            variant="muted"
            size="small"
            className="nodrag"
            onPointerDown={(event) => event.stopPropagation()}
            onDoubleClick={(event) => event.stopPropagation()}
            onClick={overlay.action.run}
          >
            {overlay.action.label}
          </Button>
        ) : null}
      </AppFrameCard>
    );
  } else {
    body = (
      <div className="relative h-full w-full overflow-hidden rounded-b-button">
        {!shown || !loaded ? (
          <div className="absolute inset-0">
            <AppFramePicture title={frame.title} snapshot={snapshot} />
          </div>
        ) : null}
        {shown ? (
          <div
            className={cn("absolute inset-0 overflow-hidden", inside && "nodrag nowheel")}
            style={{ pointerEvents: inside ? undefined : "none" }}
          >
            <iframe
              key={shown.key}
              ref={iframeRef}
              data-app-frame-id={frame.id}
              {...(inside ? { [APP_FRAME_ENTERED_ATTRIBUTE]: "" } : {})}
              // S75: nothing inside takes focus until the person enters the frame.
              inert={!inside}
              name={appFrameName(frame.id, shown.token)}
              title={frame.title}
              sandbox={APP_FRAME_SANDBOX}
              allow={APP_FRAME_ALLOW}
              referrerPolicy="no-referrer"
              src={`${shown.origin}${route}`}
              tabIndex={inside ? 0 : -1}
              onLoad={() => {
                setLoadedKey(shown.key);
                markSeen(shown.key, "load");
              }}
              className="block border-0 bg-background"
              style={{
                width: `${viewport.width}px`,
                height: `${scale > 0 ? contentHeight / scale : viewport.height}px`,
                transform: `scale(${scale})`,
                transformOrigin: "0 0",
                opacity: loaded ? 1 : 0,
                // S158: a card covers the page; it stays mounted for a fix's hmr, but none of it shows through.
                ...(blocked ? { visibility: "hidden" as const } : {}),
                colorScheme: dark ? "dark" : "light",
              }}
            />
          </div>
        ) : null}
        {pageCard && cardError && !stuck ? (
          <div className="absolute inset-0">
            <AppFrameCard title={frame.title} snapshot={snapshot}>
              {errorCard(cardError)}
            </AppFrameCard>
          </div>
        ) : null}
        {stuck ? (
          <div className="absolute inset-0">
            <AppFrameCard title={frame.title} snapshot={snapshot}>
              <span className="text-strong text-secondary">This page leads outside the app.</span>
              <Button
                variant="muted"
                size="small"
                className="nodrag"
                onPointerDown={(event) => event.stopPropagation()}
                onDoubleClick={(event) => event.stopPropagation()}
                onClick={reload}
              >
                Reload
              </Button>
            </AppFrameCard>
          </div>
        ) : null}
      </div>
    );
  }

  // 3b (S85): a variant's label follows the title, in muted text.
  const titleText = titleSlot ?? (
    <span className="min-w-0 flex-1 truncate text-strong text-primary">{frame.title}</span>
  );
  // 4b (S155): a save updated this frame; the dot goes once the person could have seen it.
  const dot =
    designLive && feedback.updated ? (
      <span className="flex shrink-0 items-center" data-updated-dot>
        <span aria-hidden className="design-updated-dot" />
        <span className="sr-only">Updated</span>
      </span>
    ) : null;
  const titledRow =
    frame.label || dot ? (
      <>
        {dot}
        {titleText}
        {frame.label ? (
          <span className="max-w-[40%] shrink-0 truncate text-secondary">{frame.label}</span>
        ) : null}
      </>
    ) : (
      titleSlot
    );

  return (
    <div className="h-full w-full" onDoubleClick={enterable ? onEnter : undefined}>
      <CanvasNodeChrome
        title={frame.title}
        titleSlot={titledRow}
        selected={selected}
        flush
        status={statusRow}
        toolbar={actions}
        busy={busy}
      >
        <div ref={contentRef} className="relative h-full w-full overflow-hidden rounded-b-button">
          {body}
          {frame.guide ? <LayoutGuide guide={frame.guide} scale={scale} /> : null}
        </div>
      </CanvasNodeChrome>
      {ruler ? ruler(pageBreakpoints) : null}
      {designLive ? (
        <span aria-live="polite" className="sr-only" data-app-frame-announcement>
          {said}
        </span>
      ) : null}
    </div>
  );
}

/**
 * The final size of a resize, said once politely when it ends (S91): nothing
 * during the drag, and the region stays mounted so the words are read.
 */
function useResizeAnnouncement(
  resizing: boolean,
  viewport: { width: number; height: number },
): string {
  const [said, setSaid] = React.useState("");
  const [was, setWas] = React.useState(resizing);
  if (was !== resizing) {
    setWas(resizing);
    setSaid(resizing ? "" : `Viewport ${viewport.width} by ${viewport.height}`);
  }
  return said;
}

export const AppNode = React.memo(function AppNode({ id, data, selected }: NodeProps<DesignNode>) {
  const { chatId, resizeStart, enter, leave, openInBrowser, flushCanvas } = useDesignNodeActions();
  const { designLive } = useAppCapabilities();
  const { frame } = data;
  const activeResize = useDesignNodeActiveResize(id);
  const resize = designLive ? activeResize : null;
  const live = useDesignNodeLive(id);
  const canvasVisible = useDesignNodeVisible();
  const entered = useDesignNodeEntered(id);
  const trashing = useDesignNodeTrashing(id);
  const openComments = useDesignNodeUnresolvedCommentCount(id);
  const appSavedAtMs = useDesignNodeAppLastSavedAt(frame.appRoot);
  const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
  const scale = frame.scale ?? APP_DEFAULT_SCALE;
  const announcement = useResizeAnnouncement(resize !== null, viewport);
  const ruler = React.useCallback(
    (breakpoints: readonly number[]) =>
      resize === null ? null : (
        <AppViewportRulerToolbar
          nodeId={id}
          side={resize}
          viewport={viewport}
          scale={scale}
          breakpoints={breakpoints}
        />
      ),
    [id, resize, viewport, scale],
  );
  return (
    <>
      {designLive ? (
        // 3c (S89): edges change the viewport, corners scale.
        <AppFrameResizers
          nodeId={id}
          selected={selected}
          minSize={designMinSize("app")}
          scale={scale}
          onStart={(mode) => resizeStart(id, mode)}
        />
      ) : (
        <DesignNodeResizer selected={selected} minSize={designMinSize("app")} keepAspectRatio />
      )}
      <AppFrame
        frame={frame}
        chatId={chatId}
        selected={selected}
        live={live}
        canvasVisible={canvasVisible}
        entered={entered}
        onEnter={() => enter(id)}
        onLeave={() => leave(id)}
        onOpenInBrowser={openInBrowser}
        titleSlot={<FrameTitle frame={frame} />}
        actions={<FrameActions frame={frame} compact={frame.w < APP_COMPACT_HEADER_PX} />}
        ruler={designLive ? ruler : undefined}
        busy={designLive && trashing}
        beforeMount={flushCanvas}
        openComments={openComments}
        appSavedAtMs={appSavedAtMs}
      />
      {designLive ? (
        <span role="status" aria-live="polite" className="sr-only">
          {announcement}
        </span>
      ) : null}
    </>
  );
});
