// designCanvas:appSaved (design mode v2 Phase 4b, S152): main's save watcher
// saw a burst of saves under a running app's root. It carries no paths and no
// names of files the person saved: only how long ago the burst began, and
// for Aiden's own writes, the latest file's name and how many there were.

import { isAppRoot } from "./app-frame.js";
import { pageText } from "./page-text.js";

export const DESIGN_APP_SAVED_CHANNEL = "designCanvas:appSaved";

export const DESIGN_APP_SAVED_LIMITS = {
  elapsedMs: 2300,
  name: 120,
  count: 10_000,
  workspaceId: 256,
} as const;

export type DesignAppSaved = {
  workspaceId: string;
  appRoot: string;
  elapsedMs: number;
  own?: { name: string; count: number };
};

const KEYS = new Set(["workspaceId", "appRoot", "elapsedMs", "own"]);

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** Checked field by field; a field it doesn't know, a path or a bad count makes it null. */
export function parseDesignAppSaved(value: unknown): DesignAppSaved | null {
  const raw = record(value);
  if (!raw || Object.keys(raw).some((key) => !KEYS.has(key))) return null;
  const { workspaceId, appRoot, elapsedMs } = raw;
  if (
    typeof workspaceId !== "string" ||
    workspaceId.length === 0 ||
    workspaceId.length > DESIGN_APP_SAVED_LIMITS.workspaceId
  )
    return null;
  if (!isAppRoot(appRoot)) return null;
  if (
    typeof elapsedMs !== "number" ||
    !Number.isInteger(elapsedMs) ||
    elapsedMs < 0 ||
    elapsedMs > DESIGN_APP_SAVED_LIMITS.elapsedMs
  )
    return null;
  const saved: DesignAppSaved = { workspaceId, appRoot, elapsedMs };
  if (raw.own !== undefined) {
    const own = record(raw.own);
    if (!own || typeof own.name !== "string" || own.name.length > DESIGN_APP_SAVED_LIMITS.name * 4)
      return null;
    if (own.name.includes("/") || own.name.includes("\\")) return null;
    const name = pageText(own.name, DESIGN_APP_SAVED_LIMITS.name + 1);
    if (!name || name.length > DESIGN_APP_SAVED_LIMITS.name) return null;
    const { count } = own;
    if (
      typeof count !== "number" ||
      !Number.isInteger(count) ||
      count < 1 ||
      count > DESIGN_APP_SAVED_LIMITS.count
    )
      return null;
    saved.own = { name, count };
  }
  return saved;
}

// designCanvas:appSaveWatchOff (S312): main's watch for a running app gave up
// for this run (a cap, a watch error, or a folder it couldn't open), so its
// saves won't be told. It names the app, never a path or an error.
export const DESIGN_APP_SAVE_WATCH_OFF_CHANNEL = "designCanvas:appSaveWatchOff";

/** S325: `since` is the app run's `since` from the status stream, so the canvas can tell an ended run's notice. */
export type DesignAppSaveWatchOff = { workspaceId: string; appRoot: string; since: number };

const WATCH_OFF_KEYS = new Set(["workspaceId", "appRoot", "since"]);

/** Exactly a workspace id, an app root and the run's `since` (S314, S325); anything else makes it null. */
export function parseDesignAppSaveWatchOff(value: unknown): DesignAppSaveWatchOff | null {
  const raw = record(value);
  if (
    !raw ||
    Object.keys(raw).length !== WATCH_OFF_KEYS.size ||
    Object.keys(raw).some((key) => !WATCH_OFF_KEYS.has(key))
  )
    return null;
  const { workspaceId, appRoot, since } = raw;
  if (
    typeof workspaceId !== "string" ||
    workspaceId.length === 0 ||
    workspaceId.length > DESIGN_APP_SAVED_LIMITS.workspaceId
  )
    return null;
  if (!isAppRoot(appRoot)) return null;
  if (typeof since !== "number" || !Number.isSafeInteger(since) || since < 0) return null;
  return { workspaceId, appRoot, since };
}
