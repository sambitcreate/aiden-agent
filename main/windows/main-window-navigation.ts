// The main window's navigation rules (moved out of `main/index.ts` in design
// mode v2 Phase 3a, D9, D11, S1). They run for every main window Aiden
// creates, including one recreated after close.
//
// With live apps off, the handlers are today's, plus the loopback refusal that
// stands in for the CSP's old `frame-src`: a subframe may not go to a loopback
// `http:` origin other than the renderer's own, and a `frame: null` subframe
// navigation toward the web or an unknown scheme is refused.
//
// With live apps on, admission and the app guard decide for subframes, and a
// subframe redirect never reaches `openExternal` (S1).
//
// Phase 4b (S159, N2): a registered app frame's own document that didn't load
// is reported as `load-failed`, from Chromium's events and never the page: a
// network failure on the frame's own app origin (not an abort or a framing
// refusal, which 3a's guard owns), or a document that answered 400–599.

import type { AppFrameRegistry } from "../services/design-canvas/app-frames/app-frame-registry.js";
import {
  appFrameRef,
  mainFrameIdOf,
  type FrameLike,
} from "../services/design-canvas/app-frames/app-frame-ref.js";
import {
  decideBlockedLoad,
  decideFrameNavigation,
  decideRedirect,
  type GuardContext,
} from "../services/design-canvas/app-frames/app-frame-guard.js";
import { createDesignFrameNavigationGuard } from "../services/design-canvas/frame-navigation.js";
import { mcpAppFrameLeavesDocument } from "../../renderer/shared/mcp-apps.js";

/** -3 is an aborted load; -27 and -30 are framing refusals, which 3a's guard owns (N2). */
const NOT_LOAD_FAILURES = new Set([-3, -27, -30]);

function originOf(url: string): string | null {
  try {
    const parsed = new URL(url);
    return parsed.origin === "null" ? null : parsed.origin;
  } catch {
    return null;
  }
}

type WillNavigateEvent = {
  url: string;
  preventDefault(): void;
};

type WillFrameNavigateEvent = {
  url: string;
  isMainFrame: boolean;
  frame: FrameLike | null;
  initiator?: { frameTreeNodeId: number } | null;
  preventDefault(): void;
};

type WillRedirectEvent = {
  url: string;
  isMainFrame?: boolean;
  frame?: FrameLike | null;
  preventDefault(): void;
};

type DidFailProvisionalLoadListener = (
  event: unknown,
  errorCode: number,
  errorDescription: string,
  validatedUrl: string,
  isMainFrame: boolean,
  processId: number,
  routingId: number,
) => void;

type DidFrameNavigateListener = (
  event: unknown,
  url: string,
  httpResponseCode: number,
  httpStatusText: string,
  isMainFrame: boolean,
  processId: number,
  routingId: number,
) => void;

type SelectBluetoothDeviceListener = (
  event: { preventDefault(): void },
  devices: unknown,
  callback: (id: string) => void,
) => void;

/** The parts of a main window's `webContents` these rules use. */
export type NavigationContents = {
  getURL(): string;
  readonly mainFrame: { readonly frameTreeNodeId: number };
  setWindowOpenHandler(
    handler: (details: { url: string }) => { action: "deny" } | { action: "allow" },
  ): void;
  on(event: "will-navigate", listener: (event: WillNavigateEvent) => void): unknown;
  on(event: "will-redirect", listener: (event: WillRedirectEvent) => void): unknown;
  on(event: "did-fail-provisional-load", listener: DidFailProvisionalLoadListener): unknown;
  on(event: "did-frame-navigate", listener: DidFrameNavigateListener): unknown;
  on(event: "did-navigate", listener: () => void): unknown;
  on(event: "will-frame-navigate", listener: (event: WillFrameNavigateEvent) => void): unknown;
  on(event: "select-bluetooth-device", listener: SelectBluetoothDeviceListener): unknown;
  removeListener(event: "will-navigate", listener: (event: WillNavigateEvent) => void): unknown;
  removeListener(event: "will-redirect", listener: (event: WillRedirectEvent) => void): unknown;
  removeListener(
    event: "did-fail-provisional-load",
    listener: DidFailProvisionalLoadListener,
  ): unknown;
  removeListener(event: "did-frame-navigate", listener: DidFrameNavigateListener): unknown;
  removeListener(event: "did-navigate", listener: () => void): unknown;
  removeListener(
    event: "will-frame-navigate",
    listener: (event: WillFrameNavigateEvent) => void,
  ): unknown;
  removeListener(
    event: "select-bluetooth-device",
    listener: SelectBluetoothDeviceListener,
  ): unknown;
};

export type MainWindowNavigationDeps = {
  openExternal(url: string): void;
  warn(message: string): void;
  designLive: boolean;
  /** The app frame registry, or null when it isn't installed. */
  registry(): AppFrameRegistry | null;
  rendererOrigin: string;
  ownPorts(): ReadonlySet<number>;
  /** The frame a load event names by process and routing id (`webFrameMain.fromId`), or null. */
  frameFromId?(processId: number, routingId: number): FrameLike | null;
};

export function installMainWindowNavigation(
  contents: NavigationContents,
  deps: MainWindowNavigationDeps,
): () => void {
  const designFrames = createDesignFrameNavigationGuard();
  const cleanups: Array<() => void> = [];

  const guardContext = (): GuardContext => {
    const registry = deps.designLive ? deps.registry() : null;
    // The registry decides only for the window it is bound to (D6).
    const bound = registry && registry.mainContents() === contents ? registry : null;
    return {
      designLive: deps.designLive,
      registry: bound,
      v1: designFrames,
      rendererOrigin: deps.rendererOrigin,
      ownPorts: deps.ownPorts(),
    };
  };

  contents.setWindowOpenHandler(({ url }) => {
    deps.openExternal(url);
    return { action: "deny" };
  });

  const onWillNavigate = (event: WillNavigateEvent) => {
    const current = contents.getURL();
    if (event.url === current) return;
    event.preventDefault();
    deps.openExternal(event.url);
  };
  contents.on("will-navigate", onWillNavigate);
  cleanups.push(() => contents.removeListener("will-navigate", onWillNavigate));

  const onWillRedirect = (event: WillRedirectEvent) => {
    const url = event.url;
    const context = guardContext();
    if (!deps.designLive) {
      event.preventDefault();
      deps.openExternal(url);
      return;
    }
    const mainId = mainFrameIdOf(contents);
    const frame = event.frame ? appFrameRef(event.frame, mainId) : null;
    const verdict = decideRedirect(
      { url, isMainFrame: event.isMainFrame === true, frame },
      context,
    );
    if (verdict.action === "proceed") return;
    event.preventDefault();
    if (verdict.action === "prevent-and-open") {
      deps.openExternal(url);
      return;
    }
    report(context, frame, verdict);
  };
  contents.on("will-redirect", onWillRedirect);
  cleanups.push(() => contents.removeListener("will-redirect", onWillRedirect));

  const report = (
    context: GuardContext,
    frame: ReturnType<typeof appFrameRef> | null,
    verdict: { blocked?: string; refusedUrl?: string },
  ) => {
    const registry = context.registry;
    if (!registry || !frame) return;
    if (verdict.blocked !== undefined) registry.reportBlocked(frame, verdict.blocked);
    if (verdict.refusedUrl !== undefined) {
      try {
        registry.emitFor(frame.frameTreeNodeId, {
          kind: "navigation-refused",
          url: verdict.refusedUrl,
        });
      } catch {
        // A destroyed frame has nothing to show the toast in.
      }
    }
  };

  // S159: the frame itself is registered, and the URL is on the origin it was
  // admitted on, so about:blank, data: and other loopback pages never count.
  const ownAppFrame = (
    context: GuardContext,
    frame: ReturnType<typeof appFrameRef> | null,
    url: string,
  ): number | null => {
    const registry = context.registry;
    if (!registry || !frame) return null;
    try {
      const id = frame.frameTreeNodeId;
      if (!registry.isAppFrame(id)) return null;
      const admitted = registry.admittedOrigin(frame);
      return admitted !== null && originOf(url) === admitted ? id : null;
    } catch {
      return null;
    }
  };
  const emitLoadFailed = (
    context: GuardContext,
    id: number,
    event:
      | { kind: "load-failed"; reason: "network"; code: number }
      | { kind: "load-failed"; reason: "http"; status: number },
  ) => {
    try {
      context.registry?.emitFor(id, event);
    } catch {
      // A destroyed frame has nothing to show the card in.
    }
  };

  // S1, D1: the window's frame-src refuses an app frame's way out before the
  // handlers above see it, and Chromium shows its blocked page in the frame.
  // Answer it as the guard would have, and have the renderer put the frame back.
  const onDidFailProvisionalLoad: DidFailProvisionalLoadListener = (
    _event,
    errorCode,
    _description,
    validatedUrl,
    isMainFrame,
    processId,
    routingId,
  ) => {
    if (!deps.designLive || isMainFrame || !deps.frameFromId) return;
    const context = guardContext();
    let found: FrameLike | null = null;
    try {
      found = deps.frameFromId(processId, routingId);
    } catch {
      found = null;
    }
    const frame = found ? appFrameRef(found, mainFrameIdOf(contents)) : null;
    const verdict = decideBlockedLoad(
      { url: validatedUrl, errorCode, isMainFrame, frame },
      context,
    );
    if (!verdict || !frame) {
      if (
        !Number.isInteger(errorCode) ||
        errorCode > -1 ||
        errorCode < -1000 ||
        NOT_LOAD_FAILURES.has(errorCode)
      )
        return;
      const id = ownAppFrame(context, frame, validatedUrl);
      if (id !== null)
        emitLoadFailed(context, id, { kind: "load-failed", reason: "network", code: errorCode });
      return;
    }
    report(context, frame, verdict);
    try {
      context.registry?.emitFor(frame.frameTreeNodeId, { kind: "navigation-restore" });
    } catch {
      // A destroyed frame has nothing to put back.
    }
  };
  contents.on("did-fail-provisional-load", onDidFailProvisionalLoad);
  cleanups.push(() =>
    contents.removeListener("did-fail-provisional-load", onDidFailProvisionalLoad),
  );

  // S159, S169: a document that answered 400–599.
  const onDidFrameNavigate: DidFrameNavigateListener = (
    _event,
    url,
    httpResponseCode,
    _httpStatusText,
    isMainFrame,
    processId,
    routingId,
  ) => {
    if (!deps.designLive || isMainFrame || !deps.frameFromId) return;
    if (!Number.isInteger(httpResponseCode) || httpResponseCode < 400 || httpResponseCode > 599)
      return;
    const context = guardContext();
    let found: FrameLike | null = null;
    try {
      found = deps.frameFromId(processId, routingId);
    } catch {
      found = null;
    }
    const frame = found ? appFrameRef(found, mainFrameIdOf(contents)) : null;
    const id = ownAppFrame(context, frame, url);
    if (id !== null)
      emitLoadFailed(context, id, {
        kind: "load-failed",
        reason: "http",
        status: httpResponseCode,
      });
  };
  contents.on("did-frame-navigate", onDidFrameNavigate);
  cleanups.push(() => contents.removeListener("did-frame-navigate", onDidFrameNavigate));

  // A design canvas frame runs a workspace page's own scripts; it must never leave its
  // aiden-design: host for the web or a blank page that keeps the frame's window.
  const onDidNavigate = () => designFrames.reset();
  contents.on("did-navigate", onDidNavigate);
  cleanups.push(() => contents.removeListener("did-navigate", onDidNavigate));

  const onWillFrameNavigate = (event: WillFrameNavigateEvent) => {
    const context = guardContext();
    const mainId = mainFrameIdOf(contents);
    const frame = event.frame ? appFrameRef(event.frame, mainId) : null;
    let initiator: "main-frame" | "none" | "other" = "none";
    try {
      if (event.initiator)
        initiator =
          mainId !== null && event.initiator.frameTreeNodeId === mainId ? "main-frame" : "other";
    } catch {
      initiator = "other";
    }
    // An MCP App stays on the document Aiden served it, under that document's policy.
    let currentFrameUrl: string | undefined;
    try {
      currentFrameUrl = event.frame?.url;
    } catch {
      currentFrameUrl = undefined;
    }
    if (!event.isMainFrame && mcpAppFrameLeavesDocument(event.url, currentFrameUrl)) {
      event.preventDefault();
      deps.warn("Blocked an MCP app frame from leaving its document");
      return;
    }
    const verdict = decideFrameNavigation(
      { url: event.url, isMainFrame: event.isMainFrame, frame, initiator },
      context,
    );
    if (verdict.allow) return;
    event.preventDefault();
    report(context, frame, verdict);
    deps.warn("Blocked a design canvas frame from leaving its workspace page");
  };
  contents.on("will-frame-navigate", onWillFrameNavigate);
  cleanups.push(() => contents.removeListener("will-frame-navigate", onWillFrameNavigate));

  if (deps.designLive) {
    // Electron otherwise picks the first device for a Web Bluetooth request.
    const onSelectBluetoothDevice: SelectBluetoothDeviceListener = (event, _devices, callback) => {
      event.preventDefault();
      callback("");
    };
    contents.on("select-bluetooth-device", onSelectBluetoothDevice);
    cleanups.push(() =>
      contents.removeListener("select-bluetooth-device", onSelectBluetoothDevice),
    );
  }

  return () => {
    for (const cleanup of cleanups.splice(0)) cleanup();
  };
}
