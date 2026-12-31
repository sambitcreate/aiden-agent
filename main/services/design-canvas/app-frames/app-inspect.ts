// design_inspect's runtime (design mode v2 Phase 4a, S126, S147): a fresh
// load of a live app frame's route in a hidden window, on 3a's export-window
// rules (the default session, registered as an export window, zoom 1, the
// frame's viewport and look, a quiet network, then settled), and one probe
// that reads the matched elements through the inspect core.
//
// One call runs at a time per workspace, across every chat; later calls wait
// their turn, abortably, for at most 30 s. The 30 s load cap starts once a
// call has its slot. An abort or the cap stops the quiet-network wait and
// closes the window at once.
//
// Electron is reached only through `createWindow`, so the queue and the load
// are tested with a fake window; production passes nothing and gets the real
// one.

import type { DesignAppRenderRequest } from "../../../handlers/design-canvas.js";
import type { DesignFrame } from "../../../../renderer/shared/design-canvas/schema.js";
import { APP_DEFAULT_VIEWPORT } from "../../../../renderer/shared/design-canvas/app-frame.js";
import { componentCardPath } from "../../../../renderer/shared/design-canvas/component-frame.js";
import type { DesignZoomGate } from "../zoom-gate.js";
import type { AppFrameRegistry } from "./app-frame-registry.js";
import {
  APP_EXPORT_DARK_SCRIPT,
  APP_EXPORT_SETTLE_SCRIPT,
  AppExportTimeout,
  COMPONENT_SNAPSHOT_MAX_BYTES,
  COMPONENT_SNAPSHOT_READY_SCRIPT,
  abortableSleep,
  appExportWindowOptions,
  encodeBoundedSnapshotPng,
  guardAppExportContents,
  waitForQuietNetwork,
  withAppExportRegistration,
  type SnapshotNativeImage,
} from "./app-export-core.js";
import {
  APP_INSPECT_LIMITS,
  appInspectProbeScript,
  appInspectTokenSet,
  inspectPictureLayout,
  parseAppInspectProbe,
  type AppInspectPicture,
  type AppInspectPictureError,
  type AppInspectResult,
  type AppInspectTarget,
} from "./app-inspect-core.js";
import type {
  AppCssVar,
  DesignMdTokenWire,
} from "../../../../renderer/shared/design-canvas/design-tokens.js";
import { isConcreteRoute } from "../../../../renderer/shared/design-canvas/app-routes.js";
import { parseAppTokensReply } from "../../../../renderer/shared/design-canvas/app-scan-messages.js";
import type { DesignAppRoutesResult, DesignAppServers } from "../app-server/app-server-main.js";
import {
  resolveElementSource,
  type ElementSourceRequest,
  type ResolvedElementSource,
} from "./element-source.js";
import { APP_SHEET_WALK_SOURCE } from "./sheet-walk-source.js";
import { TOKENS_CORE_SOURCE } from "./tokens-core-source.js";
import {
  runningAppOrigin,
  runningBoardOrigin,
  type RunningAppServers,
} from "./running-app-origin.js";

/** The longest a call waits for its workspace's slot before it answers busy. */
export const APP_INSPECT_WAIT_MS = 30_000;

export class AppInspectBusy extends Error {
  constructor() {
    super("Another inspect is still running. Try again in a moment.");
    this.name = "AppInspectBusy";
  }
}

function abortError(): Error {
  const error = new Error("The operation was aborted.");
  error.name = "AbortError";
  return error;
}

type Schedule = (callback: () => void, ms: number) => { cancel(): void };
const realSchedule: Schedule = (callback, ms) => {
  const timer = setTimeout(callback, ms);
  return { cancel: () => clearTimeout(timer) };
};

type Queue = { tail: Promise<void>; calls: number };
const queues = new Map<string, Queue>();

/** How many workspaces have a call running or waiting; for tests. */
export function appInspectQueuedWorkspaces(): number {
  return queues.size;
}

/**
 * Waits for the workspace's one slot and resolves with its release. An abort
 * while waiting rejects at once and leaves the queue; a wait past 30 s (or
 * `waitMs`, for a draft's token probe, S240) rejects with `AppInspectBusy`. The workspace's entry goes once its last
 * call is released.
 */
export function acquireAppInspectSlot(
  workspaceId: string,
  signal?: AbortSignal,
  options: { schedule?: Schedule; waitMs?: number } = {},
): Promise<() => void> {
  if (signal?.aborted) return Promise.reject(abortError());
  let queue = queues.get(workspaceId);
  if (!queue) {
    queue = { tail: Promise.resolve(), calls: 0 };
    queues.set(workspaceId, queue);
  }
  const entry = queue;
  entry.calls += 1;
  const previous = entry.tail;
  let free!: () => void;
  const mine = new Promise<void>((resolve) => (free = resolve));
  entry.tail = mine;
  let released = false;
  const release = () => {
    if (released) return;
    released = true;
    free();
    entry.calls -= 1;
    if (entry.calls === 0 && queues.get(workspaceId) === entry) queues.delete(workspaceId);
  };
  return new Promise<() => void>((resolve, reject) => {
    let settled = false;
    const stop = () => {
      timer.cancel();
      signal?.removeEventListener("abort", onAbort);
    };
    const leave = (error: Error) => {
      if (settled) return;
      settled = true;
      stop();
      reject(error);
      // Its turn passes straight on to the next call.
      void previous.then(release);
    };
    const onAbort = () => leave(abortError());
    const timer = (options.schedule ?? realSchedule)(
      () => leave(new AppInspectBusy()),
      options.waitMs ?? APP_INSPECT_WAIT_MS,
    );
    signal?.addEventListener("abort", onAbort, { once: true });
    void previous.then(() => {
      if (settled) return;
      settled = true;
      stop();
      resolve(release);
    });
  });
}

/** The parts of Electron's window the load uses. */
export type AppInspectWindow = {
  webContents: {
    id: number;
    on(...args: never[]): unknown;
    setZoomFactor(factor: number): void;
    setWindowOpenHandler(handler: () => { action: "deny" }): void;
    setWebRTCIPHandlingPolicy(policy: "disable_non_proxied_udp"): void;
    executeJavaScript(code: string, userGesture?: boolean): Promise<unknown>;
    capturePage?(
      rect: { x: number; y: number; width: number; height: number },
      opts?: { stayHidden?: boolean },
    ): Promise<SnapshotNativeImage>;
  };
  loadURL(url: string): Promise<void>;
  setContentSize?(width: number, height: number): void;
  getContentSize?(): number[];
  isDestroyed(): boolean;
  destroy(): void;
};

export type AppInspectWindowDeps = {
  createWindow?: (options: ReturnType<typeof appExportWindowOptions>) => AppInspectWindow;
  zoomGate?: DesignZoomGate;
  /** For tests: the load's cap (30 s) and the quiet-network wait (500 ms). */
  timeoutMs?: number;
  quietMs?: number;
  /** For tests: the load cap's timer. */
  schedule?: Schedule;
  /** For tests: delay between empty capturePage retries (default 150 ms) and max PNG bytes (default 512 KiB). */
  pictureRetryDelayMs?: number;
  pictureMaxBytes?: number;
};

async function electronWindow(
  options: ReturnType<typeof appExportWindowOptions>,
): Promise<AppInspectWindow> {
  const [{ BrowserWindow }, { markAuxiliaryWindow }] = await Promise.all([
    import("../../../platform.js"),
    import("../../../windows/auxiliary-windows.js"),
  ]);
  const window = new BrowserWindow(options);
  markAuxiliaryWindow(window);
  return window as unknown as AppInspectWindow;
}

/** What a fresh hidden load needs: main's own address for the route, and its viewport and look. */
type AppLoadRequest = Pick<
  DesignAppRenderRequest,
  "url" | "origin" | "width" | "height" | "colorScheme"
>;

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

type CapturedInspectPicture =
  | { picture: AppInspectPicture; pictureError?: undefined }
  | { picture?: undefined; pictureError: AppInspectPictureError };

async function captureInspectPicture(
  window: AppInspectWindow,
  viewport: { width: number; height: number },
  inner: AbortSignal,
  deps: AppInspectWindowDeps,
): Promise<CapturedInspectPicture> {
  const contents = window.webContents;
  if (!contents.capturePage) return { pictureError: "failed" };
  const retryDelayMs = deps.pictureRetryDelayMs ?? 150;
  let image: SnapshotNativeImage | null = null;
  try {
    const rawContentSize = !window.isDestroyed() ? window.getContentSize?.() : undefined;
    const contentSize =
      Array.isArray(rawContentSize) &&
      rawContentSize.length >= 2 &&
      typeof rawContentSize[0] === "number" &&
      typeof rawContentSize[1] === "number" &&
      Number.isFinite(rawContentSize[0]) &&
      Number.isFinite(rawContentSize[1]) &&
      rawContentSize[0] > 0 &&
      rawContentSize[1] > 0
        ? { width: rawContentSize[0], height: rawContentSize[1] }
        : undefined;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      if (inner.aborted) throw abortError();
      const shot = await contents.capturePage(
        { x: 0, y: 0, width: viewport.width, height: viewport.height },
        { stayHidden: true },
      );
      if (inner.aborted) throw abortError();
      const shotSize = shot.isEmpty() ? { width: 0, height: 0 } : shot.getSize();
      if (!shot.isEmpty() && shotSize.width > 0 && shotSize.height > 0) {
        image = shot;
        break;
      }
      if (attempt < 2) await abortableSleep(retryDelayMs, inner);
    }
    if (!image) return { pictureError: "empty" };
    const got = image.getSize();
    const layout = inspectPictureLayout(got, viewport, { ...(contentSize ? { contentSize } : {}) });
    if (layout.target.width !== got.width || layout.target.height !== got.height) {
      image = image.resize({
        width: layout.target.width,
        height: layout.target.height,
        quality: "best",
      });
    }
    const encoded = encodeBoundedSnapshotPng(
      image,
      deps.pictureMaxBytes ?? COMPONENT_SNAPSHOT_MAX_BYTES,
    );
    if (!encoded.ok) return { pictureError: encoded.reason };
    return {
      picture: {
        data: encoded.png.toString("base64"),
        mimeType: "image/png",
        width: encoded.width,
        height: encoded.height,
        ...(layout.covered ? { covered: layout.covered } : {}),
        ...(layout.unmappable ? { unmappable: true as const } : {}),
      },
    };
  } catch (error) {
    if (inner.aborted || isAbortError(error)) throw error;
    return { pictureError: "failed" };
  }
}

/**
 * Loads the route fresh in a hidden export window, optionally runs `script`
 * once settled, and optionally captures a bounded 1× PNG screenshot in the same
 * window. Rejects with `AppExportTimeout` at the cap and with the caller's
 * AbortError on abort; the window is closed on every path.
 */
async function loadAppRouteAndInspect(
  request: AppLoadRequest,
  options: {
    script?: string;
    picture?: boolean;
    componentCard?: boolean;
    /** When false for the probe text, skip capturing a picture that would be discarded. */
    shouldCapturePicture?: (text: string) => boolean;
  },
  registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null,
  signal: AbortSignal | undefined,
  deps: AppInspectWindowDeps,
): Promise<{ text: string; picture?: AppInspectPicture; pictureError?: AppInspectPictureError }> {
  const gate = deps.zoomGate ?? (await import("../frame-render.js")).designFrameZoomGate;
  const leave = await gate.enter(1, signal);
  try {
    const live = registry();
    const windowOptions = appExportWindowOptions({ width: request.width, height: request.height });
    const window = deps.createWindow
      ? deps.createWindow(windowOptions)
      : await electronWindow(windowOptions);
    try {
      const contents = window.webContents;
      const guard = guardAppExportContents(contents as never, request.origin);
      return await withAppExportRegistration(
        live,
        contents.id,
        async (inner) => {
          const onAbort = () => {
            if (!window.isDestroyed()) window.destroy();
          };
          if (inner.aborted) {
            onAbort();
            throw abortError();
          }
          inner.addEventListener("abort", onAbort, { once: true });
          try {
            const startedAt = Date.now();
            await window.loadURL(request.url);
            guard.markLoaded();
            if (inner.aborted) throw abortError();
            // `prefers-color-scheme` follows `nativeTheme` here (matching the values probe);
            // the frame's own dark toggle applies the three DOM scheme flags via APP_EXPORT_DARK_SCRIPT.
            if (request.colorScheme === "dark")
              await contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT);
            // Post-load setContentSize bypasses Linux/X11's screen-bound creation clamp on every load.
            if (!window.isDestroyed()) window.setContentSize?.(request.width, request.height);
            await waitForQuietNetwork({
              lastRequestAt: () => live?.lastExportRequest(contents.id),
              now: Date.now,
              sleep: abortableSleep,
              startedAt,
              signal: inner,
              ...(deps.quietMs !== undefined ? { quietMs: deps.quietMs } : {}),
            });
            await contents.executeJavaScript(APP_EXPORT_SETTLE_SCRIPT);
            if (inner.aborted) throw abortError();
            let text = "";
            if (options.script !== undefined) {
              // No user gesture: the probe only reads.
              const raw = await contents.executeJavaScript(options.script, false);
              text = typeof raw === "string" ? raw : "";
            }
            if (!options.picture) return { text };
            if (options.shouldCapturePicture && !options.shouldCapturePicture(text)) {
              return { text };
            }
            if (options.componentCard) {
              if (inner.aborted) throw abortError();
              const mounted = Boolean(
                await contents.executeJavaScript(COMPONENT_SNAPSHOT_READY_SCRIPT, false),
              );
              if (inner.aborted) throw abortError();
              if (!mounted) return { text, pictureError: "not-mounted" };
            }
            const captured = await captureInspectPicture(
              window,
              { width: request.width, height: request.height },
              inner,
              deps,
            );
            return {
              text,
              ...(captured.picture ? { picture: captured.picture } : {}),
              ...(captured.pictureError ? { pictureError: captured.pictureError } : {}),
            };
          } finally {
            inner.removeEventListener("abort", onAbort);
          }
        },
        {
          timeoutMs: deps.timeoutMs ?? APP_INSPECT_LIMITS.timeoutMs,
          ...(deps.schedule ? { schedule: deps.schedule } : {}),
          ...(signal ? { signal } : {}),
        },
      );
    } finally {
      if (!window.isDestroyed()) window.destroy();
    }
  } finally {
    leave();
  }
}

/**
 * Loads the route fresh in a hidden export window and runs `script` once the
 * page is settled, resolving with its text answer. Rejects with
 * `AppExportTimeout` at the cap and with the caller's AbortError on abort;
 * the window is closed on every path.
 */
async function loadAppRouteAndRun(
  request: AppLoadRequest,
  script: string,
  registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null,
  signal: AbortSignal | undefined,
  deps: AppInspectWindowDeps,
): Promise<string> {
  const loaded = await loadAppRouteAndInspect(request, { script }, registry, signal, deps);
  return loaded.text;
}

/**
 * Loads the route fresh and runs the probe, resolving with its JSON text.
 * Rejects with `AppExportTimeout` at the cap and with the caller's AbortError
 * on abort; the window is closed on every path.
 */
export async function inspectAppFrame(
  request: Omit<DesignAppRenderRequest, "format"> & { target: AppInspectTarget; limit: number },
  registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null,
  signal?: AbortSignal,
  deps: AppInspectWindowDeps = {},
): Promise<string> {
  return loadAppRouteAndRun(
    request,
    appInspectProbeScript(request.target, request.limit),
    registry,
    signal,
    deps,
  );
}

export type DesignInspectError = {
  error:
    | "app-not-running"
    | "busy"
    | "not-settled"
    | "invalid-selector"
    | "no-page"
    | "unreadable"
    | "picture-failed";
};

/**
 * The tool's `inspectApp`: the running check (S147), the workspace's slot,
 * the load and the probe (plus optional 1× PNG capture, F4), then each source
 * resolved by main (S120). An abort rejects; everything else answers.
 */
export async function runDesignInspect(
  input: {
    workspaceId: string;
    workspaceRoot: string;
    frame: DesignFrame;
    target?: AppInspectTarget;
    limit: number;
    picture?: boolean;
    signal?: AbortSignal;
  },
  deps: {
    servers: RunningAppServers & { clearSettled?(origin: string): Promise<void> };
    registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null;
    inspectWindow?: AppInspectWindowDeps;
    resolveSource?: (
      workspaceRoot: string,
      request: ElementSourceRequest,
    ) => Promise<ResolvedElementSource | null>;
    /**
     * 5a (S265): the app root's DESIGN.md tokens, read with `report: false`;
     * undefined when it isn't ok. Left out, the answer has CSS variables only.
     */
    designMdTokens?: (
      workspaceRoot: string,
      appRoot: string,
      signal?: AbortSignal,
    ) => Promise<readonly DesignMdTokenWire[] | undefined>;
  },
): Promise<AppInspectResult | DesignInspectError> {
  const { frame, signal } = input;
  if (!input.target && !input.picture) return { error: "unreadable" };
  const isApp = frame.kind === "app" && typeof frame.appRoot === "string";
  const isComponent =
    frame.kind === "component" &&
    typeof frame.appRoot === "string" &&
    typeof frame.componentFile === "string" &&
    typeof frame.exportName === "string";
  if (!isApp && !isComponent) return { error: "app-not-running" };
  const appRoot = frame.appRoot!;
  const resolveOrigin = () =>
    isComponent
      ? runningBoardOrigin(deps.servers, input.workspaceId, appRoot)
      : runningAppOrigin(deps.servers, input.workspaceId, appRoot);
  const framePath = isComponent
    ? componentCardPath(frame.componentFile!, frame.exportName!)
    : (frame.route ?? "/");
  // Checked before queueing, to refuse at once, and again once the slot is ours.
  if (!(await resolveOrigin())) return { error: "app-not-running" };
  let release: () => void;
  try {
    release = await acquireAppInspectSlot(input.workspaceId, signal);
  } catch (error) {
    if (error instanceof AppInspectBusy) return { error: "busy" };
    throw error;
  }
  try {
    // The server may have stopped or moved port while this call waited: a freed
    // port could now be another local service, so the origin is read again.
    const origin = await resolveOrigin();
    if (!origin) return { error: "app-not-running" };
    // A page that loads while its origin's workers are cleared could lose its own (S76).
    await deps.servers.clearSettled?.(origin).catch(() => undefined);
    if (signal?.aborted) throw abortError();
    const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
    let loaded: {
      text: string;
      picture?: AppInspectPicture;
      pictureError?: AppInspectPictureError;
    };
    try {
      loaded = await loadAppRouteAndInspect(
        {
          url: `${origin}${framePath}`,
          origin,
          width: viewport.width,
          height: viewport.height,
          ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}),
        },
        {
          ...(input.target
            ? {
                script: appInspectProbeScript(input.target, input.limit),
                shouldCapturePicture: (text: string) => !("error" in parseAppInspectProbe(text)),
              }
            : {}),
          ...(input.picture ? { picture: true } : {}),
          ...(isComponent ? { componentCard: true } : {}),
        },
        deps.registry,
        signal,
        deps.inspectWindow ?? {},
      );
    } catch (error) {
      // A stopped turn is an abort wherever it landed, the zoom gate included,
      // whose own refusal isn't an AbortError.
      if (signal?.aborted)
        throw error instanceof Error && error.name === "AbortError" ? error : abortError();
      if (error instanceof AppExportTimeout) return { error: "not-settled" };
      return { error: "no-page" };
    }
    if (!input.target) {
      if (loaded.picture) return { matched: 0, elements: [], picture: loaded.picture };
      return { error: "picture-failed" };
    }
    const parsed = parseAppInspectProbe(loaded.text);
    if ("error" in parsed) return parsed;
    const resolve = deps.resolveSource ?? resolveElementSource;
    const elements = await Promise.all(
      parsed.elements.map(async (element) => {
        const source = element.source;
        if (!source?.path) return element;
        const resolved = await resolve(input.workspaceRoot, {
          appRoot,
          path: source.path,
          ...(source.line !== undefined ? { line: source.line } : {}),
          ...(source.base ? { base: source.base } : {}),
        }).catch(() => null);
        return resolved ? { ...element, resolved } : element;
      }),
    );
    // 5a (S230): only a page that sent its variables gets token fields; DESIGN.md is read then.
    const designMd =
      parsed.tokens && deps.designMdTokens
        ? await deps.designMdTokens(input.workspaceRoot, appRoot, signal).catch(() => undefined)
        : undefined;
    if (signal?.aborted) throw abortError();
    const tokenSet = appInspectTokenSet(designMd, parsed.tokens);
    return {
      matched: parsed.matched,
      elements,
      ...(tokenSet ? { tokenSet } : {}),
      ...(loaded.picture ? { picture: loaded.picture } : {}),
      ...(loaded.pictureError ? { pictureError: loaded.pictureError } : {}),
    };
  } finally {
    release();
  }
}

// ---- The draft's live tokens (design mode v2 Phase 5b, S240) ----

/** One deadline over the whole token probe: the slot wait, the load and the script. */
export const APP_DRAFT_TOKENS_DEADLINE_MS = 10_000;

/**
 * The tokens-only probe: the same tokens core and sheet walk as the bridge
 * and design_inspect, and nothing else. It resolves to the JSON of
 * `{rootFontSize, vars, truncated}`, trimmed from the end to `maxBytes`.
 */
export function appDraftTokensScript(maxBytes: number = APP_INSPECT_LIMITS.tokensBytes): string {
  return `(async (window, maxBytes) => {
  "use strict";
  const tokensCore = (${TOKENS_CORE_SOURCE})(window, ${APP_SHEET_WALK_SOURCE});
  const size = (text) => (typeof TextEncoder === "function" ? new TextEncoder().encode(text).length : text.length * 3);
  let tokens = null;
  try { tokens = tokensCore.read(); } catch (error) { tokens = null; }
  if (!tokens || !Array.isArray(tokens.vars)) return JSON.stringify({ error: "unreadable" });
  while (tokens.vars.length > 0 && size(JSON.stringify(tokens)) > maxBytes) {
    tokens.vars.pop();
    tokens.truncated = true;
  }
  return JSON.stringify(tokens);
})(window, ${JSON.stringify(maxBytes)})`;
}

/** The probe's answer through 5a's own parser; anything malformed or over 64 KiB is null. */
export function parseAppDraftTokens(
  text: unknown,
): { vars: AppCssVar[]; rootFontSize: number } | null {
  if (typeof text !== "string" || Buffer.byteLength(text, "utf8") > APP_INSPECT_LIMITS.resultBytes)
    return null;
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return null;
  const reply = parseAppTokensReply({
    ...(raw as Record<string, unknown>),
    requestId: "design-draft",
  });
  return reply ? { vars: reply.vars, rootFontSize: reply.rootFontSize } : null;
}

/** The route a draft probe loads: `/` when it's one of the app's routes, else the first concrete one, else `/`. */
function draftProbeRoute(routes: DesignAppRoutesResult): string {
  if (!("routes" in routes)) return "/";
  const listed = routes.routes.map((entry) => entry.route);
  if (listed.includes("/")) return "/";
  return listed.find((route) => isConcreteRoute(route)) ?? "/";
}

/** `pending`, or the signal's abort, whichever is first. */
function untilAborted<T>(pending: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(abortError());
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(abortError());
    signal.addEventListener("abort", onAbort, { once: true });
    pending.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

/**
 * The running app's root CSS variables for `design_system draft` (S240): a
 * token-only probe of the app's own dev server, under design_inspect's
 * one-at-a-time slot, within one 10 s deadline for the slot, the load and the
 * script. The app must be running by main's own snapshot, before the slot and
 * again after it (the origin is read again, and its workers cleared, as
 * design_inspect does). Null when it isn't running, the slot stays busy, the
 * load fails, the deadline passes or the reply doesn't parse; the caller's
 * abort rejects. Nothing is kept.
 */
export async function readAppTokensForDraft(
  deps: {
    servers: RunningAppServers & {
      clearSettled?(origin: string): Promise<void>;
      apps: RunningAppServers["apps"] & Pick<DesignAppServers, "routes">;
    };
    registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null;
    inspectWindow?: AppInspectWindowDeps;
    /** For tests: the deadline's and the slot's timers, and the clock that splits the deadline. */
    schedule?: Schedule;
    now?: () => number;
  },
  input: { workspaceId: string; appRoot: string; signal?: AbortSignal },
): Promise<{ vars: AppCssVar[]; rootFontSize: number } | null> {
  const { workspaceId, appRoot, signal } = input;
  if (signal?.aborted) throw abortError();
  const schedule = deps.schedule ?? realSchedule;
  const now = deps.now ?? Date.now;
  const startedAt = now();
  const left = () => APP_DRAFT_TOKENS_DEADLINE_MS - (now() - startedAt);
  const deadline = new AbortController();
  const deadlineTimer = schedule(() => deadline.abort(), APP_DRAFT_TOKENS_DEADLINE_MS);
  const probeSignal = signal ? AbortSignal.any([signal, deadline.signal]) : deadline.signal;
  /** The caller's abort goes on up; anything else, the deadline included, is no live source. */
  const quietly = (error: unknown): null => {
    if (signal?.aborted)
      throw error instanceof Error && error.name === "AbortError" ? error : abortError();
    return null;
  };
  try {
    if (!(await untilAborted(runningAppOrigin(deps.servers, workspaceId, appRoot), probeSignal)))
      return null;
    const routes = await untilAborted(
      deps.servers.apps
        .routes(workspaceId, appRoot)
        .catch((): DesignAppRoutesResult => ({ error: "unavailable" })),
      probeSignal,
    );
    let release: () => void;
    try {
      release = await acquireAppInspectSlot(workspaceId, probeSignal, {
        schedule,
        waitMs: Math.max(0, left()),
      });
    } catch (error) {
      return quietly(error);
    }
    try {
      // The app may have stopped or moved port while this probe waited. Both reads end with the deadline
      // or the turn's stop, so a stalled one doesn't keep design_inspect's slot.
      const origin = await untilAborted(
        runningAppOrigin(deps.servers, workspaceId, appRoot),
        probeSignal,
      );
      if (!origin) return null;
      await untilAborted(
        deps.servers.clearSettled?.(origin).catch(() => undefined) ?? Promise.resolve(),
        probeSignal,
      );
      const remaining = left();
      if (probeSignal.aborted || remaining <= 0) return quietly(abortError());
      const text = await loadAppRouteAndRun(
        {
          url: `${origin}${draftProbeRoute(routes)}`,
          origin,
          width: APP_DEFAULT_VIEWPORT.width,
          height: APP_DEFAULT_VIEWPORT.height,
        },
        appDraftTokensScript(),
        deps.registry,
        probeSignal,
        {
          ...deps.inspectWindow,
          timeoutMs: Math.min(remaining, deps.inspectWindow?.timeoutMs ?? remaining),
          ...(deps.schedule ? { schedule: deps.schedule } : {}),
        },
      );
      return parseAppDraftTokens(text);
    } finally {
      release();
    }
  } catch (error) {
    return quietly(error);
  } finally {
    deadlineTimer.cancel();
  }
}
