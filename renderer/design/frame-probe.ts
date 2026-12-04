// The canvas's line to each live frame's page (design mode v2 Phase 4a, S122,
// S128). A frame node registers a probe while its page is on screen, and
// hands the probe the page's replies and events from its own message
// listener, after its own origin, source and rate checks. Inspect asks the
// page through `requestFromFrame`, which resolves with the reply to that
// request from that page, or null: no probe, another page key (the page
// reloaded), the frame went away, or no answer in time. A late reply is
// dropped.
//
// Phase 4b: the probe also carries the app bridge's own commands
// (`expect-update`, `edit-begin`, `edit-finish`, S184), and the frame's
// events carry its errors and text-edit messages, so canvas-level hooks hear
// them without a second message listener (S173).

import type {
  AppBridgeCommand,
  AppBridgeMessage,
} from "../shared/design-canvas/app-bridge-messages";
import type { DesignAppFrameError } from "../shared/design-canvas/app-frame-errors";
import type {
  DesignBridgeCommand,
  DesignBridgeMessage,
} from "../shared/design-canvas/bridge-messages";
import type { DesignRect } from "../shared/design-canvas/schema";
import type { InspectCommand, InspectReply } from "../shared/design-canvas/inspect-values";

export type FrameProbe = {
  frameId: string;
  kind: "app" | "file";
  /** Which page load this is; a reply from another one is dropped. */
  pageKey: string;
  post(command: InspectCommand | DesignBridgeCommand | AppBridgeCommand): void;
  /** A screen point as a point of the page's viewport, in its CSS px, or null outside the page. */
  pagePoint(clientX: number, clientY: number): [number, number] | null;
  /** A rect in the page's document CSS px (scroll included) as a screen rect, or null when the page isn't on screen. */
  screenRect(page: DesignRect): DOMRect | null;
};

export type FrameEvent =
  | { type: "ready"; pageKey: string }
  | { type: "hmr" }
  | { type: "scroll"; x: number; y: number }
  /** Phase 4b (S156): an error the frame now shows. */
  | { type: "error"; error: DesignAppFrameError }
  /** Phase 4b (S173): a text edit's messages, with the page load they came from. */
  | {
      type: "edit-start";
      pageKey: string;
      message: Extract<AppBridgeMessage, { type: "edit-start" }>;
    }
  | { type: "edit-end"; pageKey: string; message: Extract<AppBridgeMessage, { type: "edit-end" }> }
  /** Phase 5a (S264): the frame was just told its colour scheme; a later read sees it. */
  | { type: "scheme"; dark: boolean };

type Reply = InspectReply | DesignBridgeMessage | AppBridgeMessage;
type Pending = { frameId: string; pageKey: string; settle(reply: Reply | null): void };

const probes = new Map<string, FrameProbe>();
const scrolls = new Map<string, { x: number; y: number }>();
const listeners = new Map<string, Set<(event: FrameEvent) => void>>();
const everyFrame = new Set<(frameId: string, event: FrameEvent) => void>();
const pending = new Map<string, Pending>();
const TOP = Object.freeze({ x: 0, y: 0 });

function settleFrame(frameId: string, keep?: (request: Pending) => boolean): void {
  for (const [requestId, request] of pending) {
    if (request.frameId !== frameId || keep?.(request)) continue;
    pending.delete(requestId);
    request.settle(null);
  }
}

const goneListeners = new Map<string, Set<() => void>>();

export function registerFrameProbe(probe: FrameProbe): () => void {
  const previous = probes.get(probe.frameId);
  if (previous && previous !== probe) settleFrame(probe.frameId);
  probes.set(probe.frameId, probe);
  return () => {
    if (probes.get(probe.frameId) !== probe) return;
    probes.delete(probe.frameId);
    scrolls.delete(probe.frameId);
    settleFrame(probe.frameId);
    for (const listener of [...(goneListeners.get(probe.frameId) ?? [])]) listener();
  };
}

/** Called when the frame's page stops being on the canvas (its app stopped, it left the live set). */
export function onFrameProbeGone(frameId: string, listener: () => void): () => void {
  let set = goneListeners.get(frameId);
  if (!set) {
    set = new Set();
    goneListeners.set(frameId, set);
  }
  set.add(listener);
  return () => {
    const current = goneListeners.get(frameId);
    current?.delete(listener);
    if (current?.size === 0) goneListeners.delete(frameId);
  };
}

export function frameProbe(frameId: string): FrameProbe | null {
  return probes.get(frameId) ?? null;
}

/** The page's latest scroll, {0, 0} until it reports one. */
export function frameScroll(frameId: string): { x: number; y: number } {
  return scrolls.get(frameId) ?? TOP;
}

export function deliverFrameEvent(frameId: string, event: FrameEvent): void {
  if (event.type === "scroll") scrolls.set(frameId, { x: event.x, y: event.y });
  else if (event.type === "ready") {
    // A new page: it starts at the top, and the old page's answers aren't coming.
    scrolls.delete(frameId);
    settleFrame(frameId, (request) => request.pageKey === event.pageKey);
  }
  for (const listener of [...(listeners.get(frameId) ?? [])]) listener(event);
  for (const listener of [...everyFrame]) listener(frameId, event);
}

/** Every frame's events, for what follows all pages at once (comment pins). */
export function onAnyFrameEvent(
  listener: (frameId: string, event: FrameEvent) => void,
): () => void {
  everyFrame.add(listener);
  return () => {
    everyFrame.delete(listener);
  };
}

export function onFrameEvent(frameId: string, listener: (event: FrameEvent) => void): () => void {
  let set = listeners.get(frameId);
  if (!set) {
    set = new Set();
    listeners.set(frameId, set);
  }
  set.add(listener);
  return () => {
    const current = listeners.get(frameId);
    current?.delete(listener);
    if (current?.size === 0) listeners.delete(frameId);
  };
}

/** A reply the frame's own listener checked and parsed; only the request it answers, from the page it was sent to, takes it. */
export function deliverFrameReply(frameId: string, pageKey: string, reply: Reply): void {
  const requestId =
    "requestId" in reply && typeof reply.requestId === "string" ? reply.requestId : null;
  if (requestId === null) return;
  const request = pending.get(requestId);
  if (!request || request.frameId !== frameId) return;
  pending.delete(requestId);
  request.settle(request.pageKey === pageKey ? reply : null);
}

export function requestFromFrame<T extends Reply = Reply>(
  frameId: string,
  command: { requestId: string } & (InspectCommand | DesignBridgeCommand | AppBridgeCommand),
  timeoutMs: number,
): Promise<T | null> {
  const probe = probes.get(frameId);
  if (!probe) return Promise.resolve(null);
  return new Promise<T | null>((resolve) => {
    const timer = setTimeout(() => {
      if (pending.get(command.requestId)?.frameId === frameId) pending.delete(command.requestId);
      resolve(null);
    }, timeoutMs);
    pending.set(command.requestId, {
      frameId,
      pageKey: probe.pageKey,
      settle: (reply) => {
        clearTimeout(timer);
        resolve(reply as T | null);
      },
    });
    probe.post(command);
  });
}
