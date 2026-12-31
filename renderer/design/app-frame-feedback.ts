// What each live app frame tells the person after a save or a failure
// (design mode v2 Phase 4b, S153, S155, S156, S170, S176, S181): one error per
// frame, whether it was updated by a save, and when its page last changed.
//
// It is keyed by frame id and outlives mounts: a chat switch or the app
// coming back keeps the entry, and only a route change or the frame's removal
// from the canvas forgets it. Nothing here is stored in the canvas document.
//
// - Errors: `server` beats `load` beats `page`. The first page error since the
//   page's last clean load is kept and later ones add to `more`; it clears
//   500 ms after the next `ready` or `hmr` unless another error arrives in
//   that window, which then replaces it. A load error clears on the next
//   `ready`; a server error when the app leaves `crashed`. `settled` never
//   starts the clear (S170).
// - Signals: `hmr`, a reload's `ready` and `settled {changed}` record
//   `lastSignalAt` and reach `onFrameSignal`'s listeners; a mount's first
//   `ready` clears errors but isn't a signal (S176).
//
// Error text is page-reported or Aiden's own fixed sentences; it is shown
// escaped and decides nothing.

import * as React from "react";
import {
  APP_FRAME_ERROR_LIMITS,
  type DesignAppFrameError,
} from "../shared/design-canvas/app-frame-errors";

export type FrameFeedback = {
  error: DesignAppFrameError | null;
  errorHidden: boolean;
  updated: boolean;
  /** `performance.now()` of the last hmr, reload ready or settled-changed. */
  lastSignalAt: number | null;
  /** Wall-clock epoch ms of the last counted update or save signal (for Ready for Dev staleness). */
  lastChangedEpochMs: number | null;
  /** The signal the last counted save used (S176). */
  lastCountedAt: number | null;
  /** When the frame last reported an error (S170). */
  lastErrorAt: number | null;
};

type PageError = Extract<DesignAppFrameError, { origin: "page" }>;
type ServerError = Extract<DesignAppFrameError, { origin: "server" }>;

/** A page error clears this long after the next ready or hmr (S156). */
export const PAGE_ERROR_CLEAR_MS = 500;
/**
 * S327: a repeat error (more, or only `lastErrorAt`) is in the entry at once but tells
 * listeners at most this often, so a page throwing in a loop doesn't redraw its frame each time.
 */
export const PAGE_ERROR_REPEAT_MS = 250;

const EMPTY: FrameFeedback = Object.freeze({
  error: null,
  errorHidden: false,
  updated: false,
  lastSignalAt: null,
  lastChangedEpochMs: null,
  lastCountedAt: null,
  lastErrorAt: null,
});
const NO_ERRORS: ReadonlySet<string> = Object.freeze(new Set<string>()) as ReadonlySet<string>;

const entries = new Map<string, FrameFeedback>();
const clears = new Map<string, ReturnType<typeof setTimeout>>();
const listeners = new Set<() => void>();
const signalListeners = new Set<(frameId: string, at: number) => void>();
let withErrors: ReadonlySet<string> = NO_ERRORS;
let repeatTell: ReturnType<typeof setTimeout> | null = null;
let withCards: ReadonlySet<string> = NO_ERRORS;

const sameIds = (a: ReadonlySet<string>, b: ReadonlySet<string>) =>
  a.size === b.size && [...a].every((id) => b.has(id));

function emit(): void {
  const ids = new Set<string>();
  const cards = new Set<string>();
  for (const [frameId, entry] of entries) {
    if (entry.error) ids.add(frameId);
    if (entry.error && !entry.errorHidden) cards.add(frameId);
  }
  if (!sameIds(ids, withErrors)) withErrors = ids.size === 0 ? NO_ERRORS : ids;
  if (!sameIds(cards, withCards)) withCards = cards.size === 0 ? NO_ERRORS : cards;
  for (const listener of [...listeners]) listener();
}

function update(
  frameId: string,
  change: (current: FrameFeedback) => FrameFeedback,
  options: { repeat?: boolean } = {},
): void {
  const current = entries.get(frameId) ?? EMPTY;
  const next = change(current);
  if (next === current) return;
  entries.set(frameId, next);
  if (options.repeat) {
    repeatTell ??= setTimeout(() => {
      repeatTell = null;
      emit();
    }, PAGE_ERROR_REPEAT_MS);
    return;
  }
  // Anything else is told now, repeats with it.
  if (repeatTell !== null) {
    clearTimeout(repeatTell);
    repeatTell = null;
  }
  emit();
}

function cancelClear(frameId: string): boolean {
  const timer = clears.get(frameId);
  if (timer === undefined) return false;
  clearTimeout(timer);
  clears.delete(frameId);
  return true;
}

const rank = (error: DesignAppFrameError | null) =>
  error === null ? 0 : error.origin === "page" ? 1 : error.origin === "load" ? 2 : 3;

export function frameFeedback(frameId: string): FrameFeedback {
  return entries.get(frameId) ?? EMPTY;
}

/** Called after the store changes; repeat errors are told at most every PAGE_ERROR_REPEAT_MS (S327). */
export function subscribeFrameFeedback(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useFrameFeedback(frameId: string): FrameFeedback {
  return React.useSyncExternalStore(
    subscribeFrameFeedback,
    () => frameFeedback(frameId),
    () => EMPTY,
  );
}

/** 4c (S198): the ids of frames whose error card is showing (an error the person hasn't hidden). */
export function useFramesShowingErrorCard(): ReadonlySet<string> {
  return React.useSyncExternalStore(
    subscribeFrameFeedback,
    () => withCards,
    () => NO_ERRORS,
  );
}

/** The ids of frames with an error, for the minimap (S164). */
export function useAnyFrameError(): ReadonlySet<string> {
  return React.useSyncExternalStore(
    subscribeFrameFeedback,
    () => withErrors,
    () => NO_ERRORS,
  );
}

/** A bridge error: the first since the last clean load is kept, the rest add to `more` (S156). */
export function notePageError(frameId: string, error: PageError, now: number): void {
  // An error inside the clear window replaces the old one.
  const replacing = cancelClear(frameId);
  const current = frameFeedback(frameId);
  // S327: only a new error is told at once; one that adds to more, or sits under a load or server error, is a repeat.
  const repeat = current.error !== null && (current.error.origin !== "page" || !replacing);
  update(
    frameId,
    (entry) => {
      const base = { ...entry, lastErrorAt: now };
      if (entry.error && entry.error.origin !== "page") return base;
      if (entry.error && !replacing) {
        return {
          ...base,
          error: {
            ...entry.error,
            more: Math.min(entry.error.more + 1, APP_FRAME_ERROR_LIMITS.more),
          },
        };
      }
      return { ...base, error: { ...error, more: 0 }, errorHidden: false };
    },
    { repeat },
  );
}

/** Main's `load-failed`, as its fixed sentence. */
export function noteLoadFailed(frameId: string, message: string, now: number): void {
  update(frameId, (current) => {
    if (rank(current.error) > 2) return { ...current, lastErrorAt: now };
    cancelClear(frameId);
    return { ...current, error: { origin: "load", message }, errorHidden: false, lastErrorAt: now };
  });
}

/** The app's server crashed (an error), or left `crashed` (null). */
export function noteServerState(frameId: string, error: ServerError | null): void {
  update(frameId, (current) => {
    if (error === null)
      return current.error?.origin === "server"
        ? { ...current, error: null, errorHidden: false }
        : current;
    if (current.error?.origin === "server" && current.error.message === error.message)
      return current;
    cancelClear(frameId);
    return { ...current, error, errorHidden: false };
  });
}

/**
 * `hmr`, `ready` or `settled` (changed) from the frame's page. `counts: false`
 * is a mount's first ready: it clears errors as any clean load does, but
 * isn't a signal a save can count (S176).
 */
export function noteFrameSignal(
  frameId: string,
  signal: "hmr" | "ready" | "settled",
  now: number,
  options: { counts?: boolean } = {},
): void {
  const counts = options.counts !== false;
  const current = frameFeedback(frameId);
  if (signal === "ready" && current.error?.origin === "load") {
    update(frameId, (entry) => ({ ...entry, error: null, errorHidden: false }));
  } else if (signal !== "settled" && current.error?.origin === "page" && !clears.has(frameId)) {
    const kept = current.error;
    clears.set(
      frameId,
      setTimeout(() => {
        clears.delete(frameId);
        update(frameId, (entry) =>
          entry.error === kept ? { ...entry, error: null, errorHidden: false } : entry,
        );
      }, PAGE_ERROR_CLEAR_MS),
    );
  }
  if (!counts) return;
  update(frameId, (entry) => ({ ...entry, lastSignalAt: now }));
  for (const listener of [...signalListeners]) listener(frameId, now);
}

/** Every counted signal, for the save feedback. */
export function onFrameSignal(listener: (frameId: string, at: number) => void): () => void {
  signalListeners.add(listener);
  return () => {
    signalListeners.delete(listener);
  };
}

/** Show page: the card steps aside until the next error. */
export function hideFrameError(frameId: string): void {
  update(frameId, (current) =>
    current.error && !current.errorHidden ? { ...current, errorHidden: true } : current,
  );
}

/** The status row's Error label: the hidden card shows again. */
export function showFrameError(frameId: string): void {
  update(frameId, (current) =>
    current.errorHidden ? { ...current, errorHidden: false } : current,
  );
}

export function markFrameUpdated(frameId: string): void {
  const changedEpochMs = Date.now();
  update(frameId, (current) => ({ ...current, updated: true, lastChangedEpochMs: changedEpochMs }));
}

/** A save counted this frame on the signal at `at` (S176). */
export function markFrameCounted(frameId: string, at: number): void {
  update(frameId, (current) => ({
    ...current,
    lastCountedAt: Math.max(current.lastCountedAt ?? Number.NEGATIVE_INFINITY, at),
  }));
}

export function clearFrameUpdated(frameId: string): void {
  update(frameId, (current) => (current.updated ? { ...current, updated: false } : current));
}

// 5c round 1 (M1): an app a page action is writing. Its saves still mark the
// frames they update, but don't toast: the action's own toast says what
// changed, and 4b's would stack over it and hide its Undo.
type PageActionWindow = { from: number; until: number };
const pageActionWrites = new Map<string, Set<PageActionWindow>>();
const writeKey = (workspaceId: string, appRoot: string) => `${workspaceId}\u0000${appRoot}`;

/** The note a page action keeps while its writes may still be told as saves. */
export type PageActionWriteNote = {
  /** The window now ends at `until` (the reply's time plus the save window). */
  setUntil(until: number): void;
  /** Forgets the window: the action wrote nothing to keep quiet about. */
  clear(): void;
};

/** A page action writes this app's files from `from` to at most `until` (the save feedback's clock). */
export function notePageActionWrite(
  workspaceId: string,
  appRoot: string,
  from: number,
  until: number,
): PageActionWriteNote {
  const key = writeKey(workspaceId, appRoot);
  const windows = pageActionWrites.get(key) ?? new Set<PageActionWindow>();
  // Windows that ended before this one started can't hold a save any more.
  for (const old of windows) if (old.until < from) windows.delete(old);
  const span: PageActionWindow = { from, until };
  windows.add(span);
  pageActionWrites.set(key, windows);
  return {
    setUntil(next) {
      span.until = next;
    },
    clear() {
      const current = pageActionWrites.get(key);
      if (!current) return;
      current.delete(span);
      if (current.size === 0) pageActionWrites.delete(key);
    },
  };
}

/** Whether a save of this app broadcast at `at` falls inside a page action's write window. */
export function pageActionWrote(workspaceId: string, appRoot: string, at: number): boolean {
  const windows = pageActionWrites.get(writeKey(workspaceId, appRoot));
  return windows !== undefined && [...windows].some((span) => at >= span.from && at <= span.until);
}

// Session-scoped last-saved timestamps for static file frames, keyed by
// (workspaceId, path), so file frames match app/component frames across chat
// switches and canvas remounts without persisting to the canvas document.
const fileSavedAt = new Map<string, number>();
const fileSaveKey = (workspaceId: string, filePath: string) => `${workspaceId}\u0000${filePath}`;

export function noteFileSaved(
  workspaceId: string,
  filePath: string,
  at: number = Date.now(),
): void {
  fileSavedAt.set(fileSaveKey(workspaceId, filePath), at);
  emit();
}

export function fileLastChangedEpochMs(
  workspaceId: string,
  filePath: string | undefined,
): number | null {
  if (!filePath) return null;
  return fileSavedAt.get(fileSaveKey(workspaceId, filePath)) ?? null;
}

/** A route change or the frame's removal from the canvas; a remount keeps the entry (S181). */
export function forgetFrameFeedback(frameId: string): void {
  cancelClear(frameId);
  if (!entries.delete(frameId)) return;
  emit();
}

export function resetFrameFeedbackForTests(): void {
  if (repeatTell !== null) clearTimeout(repeatTell);
  repeatTell = null;
  for (const timer of clears.values()) clearTimeout(timer);
  clears.clear();
  entries.clear();
  fileSavedAt.clear();
  signalListeners.clear();
  pageActionWrites.clear();
  withErrors = NO_ERRORS;
  withCards = NO_ERRORS;
  for (const listener of [...listeners]) listener();
}
