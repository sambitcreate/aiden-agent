// Pictures of design frames that are not live. A file or artifact frame that
// leaves the live set is captured first, so it keeps showing what it showed
// instead of flashing a skeleton. Kept for this app run only.

import * as React from "react";
import { designCanvasApi } from "../lib/ipc-design";

/** The most snapshots kept at once; the least recently used goes first. */
export const DESIGN_SNAPSHOT_LIMIT = 60;
/** Total character/byte cap across all cached data URLs before LRU evicts older snapshots. */
export const DESIGN_SNAPSHOT_MAX_TOTAL_BYTES = 24 * 1024 * 1024;

export type FrameSnapshotKey = number | string;
export type FrameSnapshotSource = "screen" | "offscreen";

/** Pure snapshot cache key for a component card (6c, S445). */
export function componentSnapshotKey(input: {
  boardRunKey: string;
  saveGen: number;
  viewport: { width: number; height: number };
  appScheme: "light" | "dark";
  dark: boolean;
}): string {
  return `c:${input.boardRunKey}|g:${input.saveGen}|${input.viewport.width}x${input.viewport.height}|a:${input.appScheme}|f:${input.dark ? "dark" : "light"}`;
}

/** Stable visual portion of a component snapshot key (independent of `saveGen`) (6c, UI m2). */
export function componentSnapshotStableKey(input: {
  boardRunKey: string;
  viewport: { width: number; height: number };
  appScheme: "light" | "dark";
  dark: boolean;
}): string {
  return `c:${input.boardRunKey}|${input.viewport.width}x${input.viewport.height}|a:${input.appScheme}|f:${input.dark ? "dark" : "light"}`;
}

const COMPONENT_SNAPSHOT_KEY_RE = /^c:(.+)\|g:\d+\|(\d+x\d+\|a:(?:light|dark)\|f:(?:light|dark))$/;

/** Extracts the save-generation-independent stable visual key from a component snapshot key. */
export function stableKeyFromComponentSnapshotKey(key: FrameSnapshotKey): string | null {
  if (typeof key !== "string") return null;
  const match = COMPONENT_SNAPSHOT_KEY_RE.exec(key);
  return match ? `c:${match[1]}|${match[2]}` : null;
}

type Rect = { x: number; y: number; width: number; height: number };

type CacheEntry = {
  version: FrameSnapshotKey;
  dataUrl: string;
  source: FrameSnapshotSource;
  bytes: number;
};

export class FrameSnapshotCache {
  // A Map iterates in insertion order, so the first key is the least recently used.
  private readonly entries = new Map<string, CacheEntry>();
  private totalBytes = 0;
  /** Counts captures starting, pictures kept and pictures forgotten, in the order they happen. */
  private sequence = 0;
  /** Bumped when the canvas hides so in-flight screen captures cannot commit occluded pixels. */
  private captureEpoch = 0;
  /**
   * Per frame, when its picture was last kept (for a capture, when that
   * capture started) or forgotten. A capture that started before then is
   * older than what it would replace.
   */
  private readonly newest = new Map<string, number>();
  private readonly listeners = new Set<() => void>();

  constructor(
    private readonly limit = DESIGN_SNAPSHOT_LIMIT,
    private readonly maxTotalBytes = DESIGN_SNAPSHOT_MAX_TOTAL_BYTES,
  ) {}

  /** Non-touching read for target selection so panning/zooming does not mutate LRU order. */
  peek(
    frameId: string,
    version: FrameSnapshotKey,
  ): { dataUrl: string; source: FrameSnapshotSource } | undefined {
    const entry = this.entries.get(frameId);
    if (!entry || entry.version !== version) return undefined;
    return { dataUrl: entry.dataUrl, source: entry.source };
  }

  /** Non-touching read of the frame's latest cached entry regardless of version (6c, UI m2). */
  peekLatest(
    frameId: string,
  ): { version: FrameSnapshotKey; dataUrl: string; source: FrameSnapshotSource } | undefined {
    const entry = this.entries.get(frameId);
    if (!entry) return undefined;
    return { version: entry.version, dataUrl: entry.dataUrl, source: entry.source };
  }

  /** The frame's picture for this version of its file, if one was taken. */
  get(frameId: string, version: FrameSnapshotKey): string | undefined {
    const entry = this.entries.get(frameId);
    if (!entry || entry.version !== version) return undefined;
    this.entries.delete(frameId);
    this.entries.set(frameId, entry);
    return entry.dataUrl;
  }

  /** Total length of all stored data URLs. */
  byteSize(): number {
    return this.totalBytes;
  }

  /** Taken when a capture starts and handed back to `set`. */
  stamp(_frameId: string): number {
    this.sequence += 1;
    return this.sequence;
  }

  /**
   * Keeps the frame's picture for `version`. False, and nothing kept, when
   * `stamp` is from before the frame's picture was last kept or forgotten:
   * the page may have changed since the capture started, or a capture that
   * started later has already come back.
   */
  set(
    frameId: string,
    version: FrameSnapshotKey,
    dataUrl: string,
    stamp?: number,
    source: FrameSnapshotSource = "screen",
  ): boolean {
    const at = stamp ?? this.stamp(frameId);
    if (at <= (this.newest.get(frameId) ?? 0)) return false;
    this.newest.set(frameId, at);
    const existing = this.entries.get(frameId);
    if (existing) {
      this.totalBytes -= existing.bytes;
      this.entries.delete(frameId);
    }
    const bytes = dataUrl.length;
    this.entries.set(frameId, { version, dataUrl, source, bytes });
    this.totalBytes += bytes;
    while (
      this.entries.size > this.limit ||
      (this.entries.size > 1 && this.totalBytes > this.maxTotalBytes)
    ) {
      const oldestKey = this.entries.keys().next().value as string | undefined;
      if (oldestKey === undefined) break;
      const oldest = this.entries.get(oldestKey);
      this.entries.delete(oldestKey);
      if (oldest) this.totalBytes -= oldest.bytes;
    }
    for (const listener of this.listeners) listener();
    return true;
  }

  /** Drops the frame's picture, and any capture still on its way: what it showed is no longer what its page shows. */
  forget(frameId: string): void {
    this.newest.set(frameId, this.stamp(frameId));
    const existing = this.entries.get(frameId);
    if (!existing) return;
    this.entries.delete(frameId);
    this.totalBytes -= existing.bytes;
    for (const listener of this.listeners) listener();
  }

  /** Current screen-capture epoch; bumped whenever the canvas hides. */
  currentCaptureEpoch(): number {
    return this.captureEpoch;
  }

  /** Invalidates every in-flight screen capture so hiding the canvas cannot cache occluded pixels. */
  invalidateInFlight(): void {
    this.captureEpoch += 1;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

export const designFrameSnapshots = new FrameSnapshotCache();

/**
 * Captures `rect` of this window and keeps it as the frame's picture for
 * `version`, unless the frame's picture was forgotten, the canvas hid while
 * the capture ran, or another picture was kept in the meantime.
 */
export async function captureFrameSnapshot(
  cache: FrameSnapshotCache,
  frameId: string,
  version: FrameSnapshotKey,
  rect: Rect,
): Promise<string | undefined> {
  const stamp = cache.stamp(frameId);
  const epoch = cache.currentCaptureEpoch();
  try {
    const result = await designCanvasApi.captureDesignFrame({
      x: rect.x,
      y: rect.y,
      width: rect.width,
      height: rect.height,
    });
    if (!("dataUrl" in result)) return undefined;
    // The canvas hid while the capture ran: its pixels may belong to the pane covering it.
    if (cache.currentCaptureEpoch() !== epoch) return undefined;
    // The page changed under a capture that took a while: its picture is of before.
    if (!cache.set(frameId, version, result.dataUrl, stamp, "screen")) return undefined;
    return result.dataUrl;
  } catch {
    // The frame keeps the picture it had, or its skeleton.
    return undefined;
  }
}

/**
 * The frame's snapshot for `version` of its file, and `capture` to take a new
 * one of the frame's on-screen rectangle (from `getBoundingClientRect`).
 */
export function useFrameSnapshot(
  frameId: string,
  version: FrameSnapshotKey = 0,
): { snapshot: string | undefined; capture(rect: DOMRect): void } {
  const snapshot = React.useSyncExternalStore(
    React.useCallback((listener: () => void) => designFrameSnapshots.subscribe(listener), []),
    () => designFrameSnapshots.get(frameId, version),
  );
  const capture = React.useCallback(
    (rect: DOMRect) => {
      void captureFrameSnapshot(designFrameSnapshots, frameId, version, rect);
    },
    [frameId, version],
  );
  return { snapshot, capture };
}

/**
 * Reads a component card's snapshot straight from `designFrameSnapshots` with
 * zero per-card React state retention (6c, UI m2). During a save-settle window
 * (`saveGen` bumped while `stableVisualKey` is unchanged and not skipped),
 * falls back to the cache's existing entry for the same `stableVisualKey` so
 * save refreshes stay flicker-free while the 24 MiB / 60-entry LRU budget
 * strictly owns every retained data URL.
 */
export function useComponentFrameSnapshot(
  frameId: string,
  snapshotKey: string | null,
  stableVisualKey: string | null,
  skipped: boolean,
): string | undefined {
  return React.useSyncExternalStore(
    React.useCallback((listener: () => void) => designFrameSnapshots.subscribe(listener), []),
    () => {
      if (!snapshotKey) return undefined;
      const exact = designFrameSnapshots.peek(frameId, snapshotKey);
      if (exact) return exact.dataUrl;
      if (!stableVisualKey || skipped) return undefined;
      const latest = designFrameSnapshots.peekLatest(frameId);
      if (!latest) return undefined;
      return stableKeyFromComponentSnapshotKey(latest.version) === stableVisualKey
        ? latest.dataUrl
        : undefined;
    },
  );
}
