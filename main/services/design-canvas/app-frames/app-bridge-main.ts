// Injects the live app bridge into the main window's admitted app frames
// (design mode v2 Phase 3a, D12, S11), with live apps on only.
//
// A frame gets the bridge only if it is itself an admitted app frame (not a
// frame nested inside one) and its current origin is a running app's. It is
// injected at each of the frame's `dom-ready`s and again at
// `did-frame-finish-load` with the same per-document nonce, so the bridge's
// once-guard installs it once per document; `did-frame-navigate` starts a new
// document and a new nonce.
//
// A frame whose last committed document answered 400 or more isn't bridged
// (Phase 4b, S169): an error page from the dev server posts no `ready`, so it
// can't clear its own load card or be pictured. The set is bounded like the
// nonces (N1).
//
// `executeJavaScript` runs with `userGesture` false, so injection never grants
// the page user activation, and main never waits on what the page returns.

import { randomUUID } from "node:crypto";

import { createLazyModule, type LazyModule } from "../../../lazy-module.js";

const MAX_NONCES = 512;

export type AppBridgeSourceModule = {
  appBridgeInjection(nonce: string): string;
};

const defaultAppBridgeSourceModule: LazyModule<AppBridgeSourceModule> = createLazyModule(
  () => import("./app-bridge-source.js"),
);

export type AppBridgeFrame = {
  readonly frameTreeNodeId: number;
  readonly origin: string;
  executeJavaScript(code: string, userGesture?: boolean): unknown;
  on?(event: "dom-ready", listener: () => void): unknown;
  isDestroyed?(): boolean;
};

type Contents = {
  on(event: string, listener: (...args: unknown[]) => void): unknown;
  removeListener(event: string, listener: (...args: unknown[]) => void): unknown;
};

export type AppBridgeDeps = {
  enabled: boolean;
  registry(): { isAppFrame(frameTreeNodeId: number): boolean } | null;
  isAppOrigin(origin: string): boolean;
  /** `webFrameMain.fromId`. */
  fromId(processId: number, routingId: number): AppBridgeFrame | null | undefined;
  nonce?(): string;
  /** Lazy bridge script loader, injectable for tests. */
  sourceModule?: LazyModule<AppBridgeSourceModule>;
};

export function installAppBridge(contents: Contents, deps: AppBridgeDeps): () => void {
  if (!deps.enabled) return () => undefined;
  const makeNonce = deps.nonce ?? randomUUID;
  const sourceModule = deps.sourceModule ?? defaultAppBridgeSourceModule;
  const nonces = new Map<number, string>();
  const nonceFor = (frameTreeNodeId: number): string => {
    let nonce = nonces.get(frameTreeNodeId);
    if (!nonce) {
      if (nonces.size >= MAX_NONCES) nonces.delete(nonces.keys().next().value as number);
      nonce = makeNonce();
      nonces.set(frameTreeNodeId, nonce);
    }
    return nonce;
  };

  const failed = new Set<number>();
  const noteDocument = (frameTreeNodeId: number, code: number) => {
    failed.delete(frameTreeNodeId);
    if (!(typeof code === "number" && code >= 400)) return;
    if (failed.size >= MAX_NONCES) failed.delete(failed.values().next().value as number);
    failed.add(frameTreeNodeId);
  };

  const pendingByFrame = new Map<number, { cancelled: boolean }>();
  const cancelPending = (frameTreeNodeId: number): void => {
    const pending = pendingByFrame.get(frameTreeNodeId);
    if (!pending) return;
    pending.cancelled = true;
    pendingByFrame.delete(frameTreeNodeId);
  };

  let disposed = false;
  const canInject = (frame: AppBridgeFrame | null | undefined): frame is AppBridgeFrame => {
    if (disposed || !frame || frame.isDestroyed?.()) return false;
    const registry = deps.registry();
    if (!registry?.isAppFrame(frame.frameTreeNodeId) || !deps.isAppOrigin(frame.origin)) {
      return false;
    }
    return !failed.has(frame.frameTreeNodeId);
  };

  const runInjection = (
    frame: AppBridgeFrame,
    appBridgeInjection: (nonce: string) => string,
  ): void => {
    const pending = frame.executeJavaScript(
      appBridgeInjection(nonceFor(frame.frameTreeNodeId)),
      false,
    );
    // Only Electron's own promise is watched, and only for its rejection.
    if (pending instanceof Promise) pending.catch(() => undefined);
  };

  const inject = (frame: AppBridgeFrame | null | undefined): void => {
    try {
      if (!canInject(frame)) return;
      const loaded = sourceModule.peek();
      if (loaded) {
        runInjection(frame, loaded.appBridgeInjection);
        return;
      }
      const frameTreeNodeId = frame.frameTreeNodeId;
      let loadToken = pendingByFrame.get(frameTreeNodeId);
      if (!loadToken) {
        loadToken = { cancelled: false };
        pendingByFrame.set(frameTreeNodeId, loadToken);
      }
      const token = loadToken;
      void sourceModule
        .load()
        .then(({ appBridgeInjection }) => {
          if (pendingByFrame.get(frameTreeNodeId) === token) {
            pendingByFrame.delete(frameTreeNodeId);
          }
          try {
            if (token.cancelled) return;
            if (!canInject(frame)) return;
            runInjection(frame, appBridgeInjection);
          } catch {
            // The frame went away between the event and the call.
          }
        })
        .catch(() => {
          if (pendingByFrame.get(frameTreeNodeId) === token) {
            pendingByFrame.delete(frameTreeNodeId);
          }
        });
    } catch {
      // The frame went away between the event and the call.
    }
  };

  // Every document the frame loads, so a reload or full navigation is bridged
  // before its load event too. Main keeps no list of frames: the listener
  // lives as long as the frame and does nothing once the bridge is removed.
  const onCreated = (_event: unknown, details: { frame?: AppBridgeFrame | null }) => {
    const frame = details?.frame;
    frame?.on?.("dom-ready", () => inject(frame));
  };
  const onFinished = (
    _event: unknown,
    isMainFrame: boolean,
    processId: number,
    routingId: number,
  ) => {
    if (!isMainFrame) inject(deps.fromId(processId, routingId));
  };
  const onNavigated = (
    _event: unknown,
    _url: string,
    code: number,
    _status: string,
    isMainFrame: boolean,
    processId: number,
    routingId: number,
  ) => {
    if (isMainFrame) return;
    const frame = deps.fromId(processId, routingId);
    if (!frame) return;
    cancelPending(frame.frameTreeNodeId);
    nonces.delete(frame.frameTreeNodeId);
    noteDocument(frame.frameTreeNodeId, code);
  };

  contents.on("frame-created", onCreated as never);
  contents.on("did-frame-finish-load", onFinished as never);
  contents.on("did-frame-navigate", onNavigated as never);
  return () => {
    contents.removeListener("frame-created", onCreated as never);
    contents.removeListener("did-frame-finish-load", onFinished as never);
    contents.removeListener("did-frame-navigate", onNavigated as never);
    disposed = true;
    nonces.clear();
    failed.clear();
    for (const pending of pendingByFrame.values()) pending.cancelled = true;
    pendingByFrame.clear();
  };
}
