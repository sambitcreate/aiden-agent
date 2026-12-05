// Aiden's canvas_focus requests, kept for a few seconds per chat. When Aiden
// opens design mode from its card and focuses its first frames in the same
// reply, the request can arrive before the canvas has loaded; the canvas
// takes it from here once it mounts.

import * as React from "react";
import { onDesignCanvasFocus } from "../lib/ipc";

/**
 * One focus request: the frames to fit (the whole page when empty), the page
 * they are on, and main's `focusId` for the page change, which the canvas
 * echoes back in its view reports. `own` marks the person's own placement
 * (Add ▸ Page from app…), which shows its frame even while they work.
 * `select` (only the renderer's Find a frame makes one) selects the frames
 * after the fit and focuses the canvas; it may cross to another page (S203).
 */
/** `keepFocus`: select without moving keyboard focus to the canvas (Checks' Show, whose panel stays open). */
export type CanvasFocusRequest = {
  ids: string[];
  pageId?: string;
  focusId?: number;
  own?: true;
  select?: true;
  keepFocus?: true;
  at: number;
};

const latest = new Map<string, CanvasFocusRequest>();
let installed = false;

/** Parses a `designCanvas:focus` payload; null for another shape. */
export function canvasFocusFrom(
  payload: unknown,
): { chatId: string; request: CanvasFocusRequest } | null {
  if (!payload || typeof payload !== "object") return null;
  const { chatId, frameIds, pageId, focusId, own } = payload as {
    chatId?: unknown;
    frameIds?: unknown;
    pageId?: unknown;
    focusId?: unknown;
    own?: unknown;
  };
  if (typeof chatId !== "string") return null;
  const ids = Array.isArray(frameIds)
    ? frameIds.filter((id): id is string => typeof id === "string")
    : [];
  return {
    chatId,
    request: {
      ids,
      ...(typeof pageId === "string" && pageId.length > 0 ? { pageId } : {}),
      ...(typeof focusId === "number" && Number.isSafeInteger(focusId) && focusId >= 0
        ? { focusId }
        : {}),
      ...(own === true ? { own: true as const } : {}),
      at: Date.now(),
    },
  };
}

/**
 * Whether a focus request gives way to the person: Aiden's never takes the
 * view while they drag or within `quietMs` of their last move on the canvas.
 * The person's own placement is what they just asked for, so it never waits.
 */
export function focusYieldsToPerson(
  request: Pick<CanvasFocusRequest, "own">,
  person: { gesture: boolean; sinceInteractionMs: number; quietMs: number },
): boolean {
  return request.own !== true && (person.gesture || person.sinceInteractionMs < person.quietMs);
}

/**
 * Whether focus is the canvas's to take back after a change it made
 * (`focusCanvas({unlessMoved})`): focus went nowhere, is already in the
 * canvas `host`, or is still inside a popover that is closing (S363). A
 * popover's content stays mounted through its closing animation, so the
 * button pressed in it (Adopt's Cancel, which held focus while Adopt ran) is
 * still focused for a frame or two and then drops to the page; that is lost
 * focus, not focus the person moved. A closed trigger outside the canvas
 * (`data-state="closed"` on a button) is somewhere the person put it.
 */
export function canvasFocusLost(active: Element | null, host: Element | null): boolean {
  if (!active || !active.isConnected || active === active.ownerDocument.body) return true;
  if (host?.contains(active)) return true;
  return active.closest('[data-slot="popover-content"][data-state="closed"]') !== null;
}

/** Mounted once with the chat area, so a request is kept even while the canvas is still loading. */
export function useCanvasFocusRequests(enabled: boolean): void {
  React.useEffect(() => {
    if (!enabled || installed) return;
    installed = true;
    onDesignCanvasFocus((payload) => {
      const parsed = canvasFocusFrom(payload);
      if (parsed) latest.set(parsed.chatId, parsed.request);
    });
  }, [enabled]);
}

/**
 * The chat's newest focus request, once, however old: the canvas still
 * applies an old request's page change and only skips fitting its frames.
 */
export function takeCanvasFocus(chatId: string): CanvasFocusRequest | null {
  const request = latest.get(chatId);
  latest.delete(chatId);
  return request ?? null;
}

/** Forgets a request the canvas already acted on. */
export function forgetCanvasFocus(chatId: string): void {
  latest.delete(chatId);
}
