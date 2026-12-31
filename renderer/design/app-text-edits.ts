// Edit text on a live app frame (design mode v2 Phase 4b, S163, S171, S173,
// S187): the one edit session the person started from the inspector, and the
// text-edit chip its end becomes.
//
// - Edit text starts a `pending` session for the inspected element, and the
//   canvas enters the frame. Once the frame is entered `AppFrame` takes the
//   pending session and posts `edit-begin {requestId}` (S171). A frame not
//   entered within 1 s, or a new page load, drops it.
// - The page's `edit-start` and `edit-end` echo that request id. They are
//   accepted only in order, once each, for the session's frame, page load and
//   request; anything else is dropped (S173). The chip's element fields come
//   from the session (the inspector's own element and main's source), never
//   from the page's message.
// - Leaving the frame with an edit open asks the page to commit and keeps the
//   session `finishing` for 1 s, so the `edit-end` the leave caused still
//   becomes a chip (S187).
// - The chip ticket is taken at the Edit text press (N3): a clear or a
//   workspace move before the end makes the add stale.

import * as React from "react";
import { toast } from "../components/ui";
import { textEditChipFrom, type DesignElementChip } from "../shared/design-canvas/element-chips";
import {
  addDesignElementChip,
  designElementChipRoom,
  type DesignElementChipTicket,
} from "./element-chip-store";
import { onAnyFrameEvent, type FrameEvent } from "./frame-probe";

/** A pending edit the frame doesn't take within this long is dropped (S171). */
export const APP_TEXT_EDIT_ENTER_MS = 1000;
/** After leaving the frame, the session still takes its own `edit-end` this long (S187). */
export const APP_TEXT_EDIT_FINISH_MS = 1000;

export const TEXT_EDIT_ADDED = "Added a text change to your message";
export const TEXT_EDIT_TOO_LONG =
  "That text change is too long to send. Tell Aiden in words instead.";
const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";

type Session = {
  frameId: string;
  pageKey: string;
  requestId: string;
  state: "pending" | "begun" | "editing" | "finishing";
  timer: ReturnType<typeof setTimeout> | null;
  chatId: string;
  workspaceId: string;
  ticket: DesignElementChipTicket;
  stale(): boolean;
  /** The inspected element as a chip, with main's source once it resolved. */
  element(): Promise<DesignElementChip | null>;
  crop(): Promise<string | undefined>;
  leave(): void;
  announce(text: string): void;
  pointUsed(): void;
};

let session: Session | null = null;
let offEvents: (() => void) | null = null;
const listeners = new Set<() => void>();

function emit(): void {
  for (const listener of [...listeners]) listener();
}

function end(): void {
  if (!session) return;
  if (session.timer !== null) clearTimeout(session.timer);
  session = null;
  offEvents?.();
  offEvents = null;
  emit();
}

function arm(current: Session, ms: number): void {
  if (current.timer !== null) clearTimeout(current.timer);
  current.timer = setTimeout(() => {
    if (session === current) end();
  }, ms);
}

async function finish(
  current: Session,
  message: Extract<FrameEvent, { type: "edit-end" }>["message"],
): Promise<void> {
  const left = current.state === "finishing";
  end();
  if (!left) current.leave();
  if (message.cancelled || current.stale()) return;
  const element = await current.element();
  if (!element || current.stale()) return;
  const chip = textEditChipFrom({
    id: crypto.randomUUID(),
    element,
    edit: {
      plain: message.plain,
      changes: message.changes,
      ...(message.text !== undefined ? { text: message.text } : {}),
    },
  });
  if (chip === "unchanged") return;
  if (chip === "too-long") {
    current.announce(TEXT_EDIT_TOO_LONG);
    toast.info(TEXT_EDIT_TOO_LONG);
    return;
  }
  const room = designElementChipRoom(current.chatId, current.workspaceId, chip);
  if (room === "full" || room === "already") {
    current.announce(FULL_MESSAGE);
    toast.info(FULL_MESSAGE);
    return;
  }
  const picture = await current.crop();
  if (current.stale()) return;
  const added = addDesignElementChip(
    current.chatId,
    current.workspaceId,
    chip,
    picture,
    current.ticket,
  );
  if (added === "stale") return;
  if (added === "full" || added === "already") {
    current.announce(FULL_MESSAGE);
    toast.info(FULL_MESSAGE);
    return;
  }
  // A replaced chip sends nothing: the person already pointed at that element (S180).
  if (added === "added") current.pointUsed();
  current.announce(TEXT_EDIT_ADDED);
}

function hear(frameId: string, event: FrameEvent): void {
  const current = session;
  if (!current || current.frameId !== frameId) return;
  if (event.type === "ready") {
    // A new page load: the edit's element is gone.
    if (event.pageKey !== current.pageKey) end();
    return;
  }
  if (event.type !== "edit-start" && event.type !== "edit-end") return;
  if (event.pageKey !== current.pageKey || event.message.requestId !== current.requestId) return;
  if (event.type === "edit-start") {
    if (current.state !== "begun") return;
    current.state = "editing";
    if (current.timer !== null) clearTimeout(current.timer);
    current.timer = null;
    return;
  }
  if (current.state !== "editing" && current.state !== "finishing") return;
  void finish(current, event.message);
}

/** Edit text: replaces any session with a pending one for this frame's page load. */
export function startAppTextEdit(input: Omit<Session, "requestId" | "state" | "timer">): void {
  end();
  const current: Session = {
    ...input,
    requestId: crypto.randomUUID(),
    state: "pending",
    timer: null,
  };
  session = current;
  offEvents = onAnyFrameEvent(hear);
  arm(current, APP_TEXT_EDIT_ENTER_MS);
  emit();
}

/** The request id `AppFrame` posts as `edit-begin`, once, when its entered page load is the session's. */
export function takePendingAppTextEdit(frameId: string, pageKey: string): string | null {
  const current = session;
  if (!current || current.frameId !== frameId || current.state !== "pending") return null;
  if (current.pageKey !== pageKey) {
    end();
    return null;
  }
  current.state = "begun";
  // The page answers edit-start at once; one that never does is dropped like a frame never entered.
  arm(current, APP_TEXT_EDIT_ENTER_MS);
  emit();
  return current.requestId;
}

/** Leaving the frame: true when the page should be told `edit-finish {cancel: false}` (S187). */
export function leaveAppTextEdit(frameId: string): boolean {
  const current = session;
  if (!current || current.frameId !== frameId) return false;
  if (current.state === "pending") {
    end();
    return false;
  }
  if (current.state === "finishing") return false;
  current.state = "finishing";
  arm(current, APP_TEXT_EDIT_FINISH_MS);
  return true;
}

/** The frame unmounted: its session goes. */
export function dropAppTextEdit(frameId: string): void {
  if (session?.frameId === frameId) end();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Whether this frame has a pending edit to begin. */
export function usePendingAppTextEdit(frameId: string): boolean {
  return React.useSyncExternalStore(
    subscribe,
    () => session?.frameId === frameId && session.state === "pending",
    () => false,
  );
}

export function resetAppTextEditsForTests(): void {
  end();
}
