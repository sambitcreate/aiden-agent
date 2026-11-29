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
import type { DesignZoomGate } from "../zoom-gate.js";
import type { AppFrameRegistry } from "./app-frame-registry.js";
import {
  APP_EXPORT_DARK_SCRIPT,
  APP_EXPORT_SETTLE_SCRIPT,
  AppExportTimeout,
  abortableSleep,
  appExportWindowOptions,
  guardAppExportContents,
  waitForQuietNetwork,
  withAppExportRegistration,
} from "./app-export-core.js";
import {
  APP_INSPECT_LIMITS,
  appInspectProbeScript,
  appInspectTokenSet,
  parseAppInspectProbe,
  type AppInspectResult,
  type AppInspectTarget,
} from "./app-inspect-core.js";
import type { DesignMdTokenWire } from "../../../../renderer/shared/design-canvas/design-tokens.js";
import { resolveElementSource, type ElementSourceRequest, type ResolvedElementSource } from "./element-source.js";
import { runningAppOrigin, type RunningAppServers } from "./running-app-origin.js";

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
 * while waiting rejects at once and leaves the queue; a wait past 30 s
 * rejects with `AppInspectBusy`. The workspace's entry goes once its last
 * call is released.
 */
export function acquireAppInspectSlot(workspaceId: string, signal?: AbortSignal, options: { schedule?: Schedule } = {}): Promise<() => void> {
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
    const timer = (options.schedule ?? realSchedule)(() => leave(new AppInspectBusy()), APP_INSPECT_WAIT_MS);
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
  };
  loadURL(url: string): Promise<void>;
  isDestroyed(): boolean;
  destroy(): void;
};

export type AppInspectWindowDeps = {
  createWindow?: (options: ReturnType<typeof appExportWindowOptions>) => AppInspectWindow;
  zoomGate?: DesignZoomGate;
  /** For tests: the load's cap (30 s) and the quiet-network wait (500 ms). */
  timeoutMs?: number;
  quietMs?: number;
};

async function electronWindow(options: ReturnType<typeof appExportWindowOptions>): Promise<AppInspectWindow> {
  const [{ BrowserWindow }, { markAuxiliaryWindow }] = await Promise.all([import("../../../platform.js"), import("../../../windows/auxiliary-windows.js")]);
  const window = new BrowserWindow(options);
  markAuxiliaryWindow(window);
  return window as unknown as AppInspectWindow;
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
  const gate = deps.zoomGate ?? (await import("../frame-render.js")).designFrameZoomGate;
  const leave = await gate.enter(1, signal);
  try {
    const live = registry();
    const options = appExportWindowOptions({ width: request.width, height: request.height });
    const window = deps.createWindow ? deps.createWindow(options) : await electronWindow(options);
    try {
      const contents = window.webContents;
      const guard = guardAppExportContents(contents as never, request.origin);
      return await withAppExportRegistration(
        live,
        contents.id,
        async (inner) => {
          const startedAt = Date.now();
          await window.loadURL(request.url);
          guard.markLoaded();
          if (request.colorScheme === "dark") await contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT);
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
          // No user gesture: the probe only reads.
          const text = await contents.executeJavaScript(appInspectProbeScript(request.target, request.limit), false);
          return typeof text === "string" ? text : "";
        },
        { timeoutMs: deps.timeoutMs ?? APP_INSPECT_LIMITS.timeoutMs, ...(signal ? { signal } : {}) },
      );
    } finally {
      if (!window.isDestroyed()) window.destroy();
    }
  } finally {
    leave();
  }
}

export type DesignInspectError = { error: "app-not-running" | "busy" | "not-settled" | "invalid-selector" | "no-page" | "unreadable" };

/**
 * The tool's `inspectApp`: the running check (S147), the workspace's slot,
 * the load and the probe, then each source resolved by main (S120). An abort
 * rejects; everything else answers.
 */
export async function runDesignInspect(
  input: { workspaceId: string; workspaceRoot: string; frame: DesignFrame; target: AppInspectTarget; limit: number; signal?: AbortSignal },
  deps: {
    servers: RunningAppServers & { clearSettled?(origin: string): Promise<void> };
    registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null;
    inspectWindow?: AppInspectWindowDeps;
    resolveSource?: (workspaceRoot: string, request: ElementSourceRequest) => Promise<ResolvedElementSource | null>;
    /**
     * 5a (S265): the app root's DESIGN.md tokens, read with `report: false`;
     * undefined when it isn't ok. Left out, the answer has CSS variables only.
     */
    designMdTokens?: (workspaceRoot: string, appRoot: string, signal?: AbortSignal) => Promise<readonly DesignMdTokenWire[] | undefined>;
  },
): Promise<AppInspectResult | DesignInspectError> {
  const { frame, signal } = input;
  if (frame.kind !== "app" || typeof frame.appRoot !== "string") return { error: "app-not-running" };
  const appRoot = frame.appRoot;
  // Checked before queueing, to refuse at once, and again once the slot is ours.
  if (!(await runningAppOrigin(deps.servers, input.workspaceId, appRoot))) return { error: "app-not-running" };
  let release: () => void;
  try {
    release = await acquireAppInspectSlot(input.workspaceId, signal);
  } catch (error) {
    if (error instanceof AppInspectBusy) return { error: "busy" };
    throw error;
  }
  try {
    // The app may have stopped or moved port while this call waited: a freed
    // port could now be another local service, so the origin is read again.
    const origin = await runningAppOrigin(deps.servers, input.workspaceId, appRoot);
    if (!origin) return { error: "app-not-running" };
    // A page that loads while its origin's workers are cleared could lose its own (S76).
    await deps.servers.clearSettled?.(origin).catch(() => undefined);
    if (signal?.aborted) throw abortError();
    const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
    let text: string;
    try {
      text = await inspectAppFrame(
        {
          url: `${origin}${frame.route ?? "/"}`,
          origin,
          width: viewport.width,
          height: viewport.height,
          ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}),
          target: input.target,
          limit: input.limit,
        },
        deps.registry,
        signal,
        deps.inspectWindow,
      );
    } catch (error) {
      // A stopped turn is an abort wherever it landed, the zoom gate included,
      // whose own refusal isn't an AbortError.
      if (signal?.aborted) throw error instanceof Error && error.name === "AbortError" ? error : abortError();
      if (error instanceof AppExportTimeout) return { error: "not-settled" };
      return { error: "no-page" };
    }
    const parsed = parseAppInspectProbe(text);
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
    const designMd = parsed.tokens && deps.designMdTokens ? await deps.designMdTokens(input.workspaceRoot, appRoot, signal).catch(() => undefined) : undefined;
    if (signal?.aborted) throw abortError();
    const tokenSet = appInspectTokenSet(designMd, parsed.tokens);
    return { matched: parsed.matched, elements, ...(tokenSet ? { tokenSet } : {}) };
  } finally {
    release();
  }
}
