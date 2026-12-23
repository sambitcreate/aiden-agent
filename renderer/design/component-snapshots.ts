// Offscreen snapshot scheduler for off-live-set component cards (design mode
// v2 Phase 6c, S445, S446). Selects visible off-live component cards whose
// board is running, respects a 150 ms pan/zoom debounce and 850 ms trailing
// save settle, validates returned rendered metadata, stores offscreen PNGs in
// FrameSnapshotCache, and cancels promptly when cards enter the live set or
// the canvas unmounts.

import * as React from "react";
import {
  readAppliedAppearanceScheme,
  subscribeAppliedAppearanceScheme,
} from "../lib/appearance-runtime";
import { designCanvasApi } from "../lib/ipc-design";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../shared/design-app";
import type { DesignAppSaved } from "../shared/design-canvas/app-saved";
import { COMPONENT_DEFAULT_VIEWPORT } from "../shared/design-canvas/component-frame";
import type { DesignFrame } from "../shared/design-canvas/schema";
import { boardStatusFor } from "./design-board-client";
import {
  componentSnapshotKey,
  componentSnapshotStableKey,
  designFrameSnapshots,
  type FrameSnapshotCache,
} from "./frame-snapshots";
import { DESIGN_LIVE_MIN_ZOOM } from "./live-set-core";

export const COMPONENT_SNAPSHOT_DEBOUNCE_MS = 150;
export const COMPONENT_SNAPSHOT_SAVE_SETTLE_MS = 850;
export const COMPONENT_SNAPSHOT_SAVE_RECHECK_MS = 1000;
export const COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS = 500;
export const COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS = 1500;
export const COMPONENT_SNAPSHOT_MAX_RETRIES = 2;
export const COMPONENT_SNAPSHOT_MAX_TIMEOUT_RETRIES = 1;
export const COMPONENT_SNAPSHOT_MAX_BATCH = 24;

export type BoardSaveState = { gen: number; lastSavedAt: number };
const EMPTY_SAVE_STATE: BoardSaveState = { gen: 0, lastSavedAt: 0 };

// ── Module-level board save generation store (M2, M3) ──────────────────────
// Lives beside designFrameSnapshots so saves arriving while the canvas is
// unmounted or while the user is in another chat still increment `gen` and
// update `lastSavedAt` without ever resetting back to 0 on remount.

const boardSaveGenerations = new Map<string, BoardSaveState>();
const boardSaveListeners = new Set<() => void>();
let boardSaveStoreVersion = 0;
let boardSaveUnsubscribe: (() => void) | null = null;

function saveKey(workspaceId: string, appRoot: string): string {
  return `${workspaceId}\u0000${appRoot}`;
}

function recordBoardSave(
  saved: Pick<DesignAppSaved, "workspaceId" | "appRoot">,
  now = Date.now(),
): void {
  const key = saveKey(saved.workspaceId, saved.appRoot);
  const prev = boardSaveGenerations.get(key) ?? EMPTY_SAVE_STATE;
  boardSaveGenerations.set(key, { gen: prev.gen + 1, lastSavedAt: now });
  boardSaveStoreVersion += 1;
  for (const listener of boardSaveListeners) listener();
}

function ensureBoardSaveSubscription(): void {
  if (boardSaveUnsubscribe !== null) return;
  boardSaveUnsubscribe = designCanvasApi.onDesignAppSaved((event) => {
    recordBoardSave(event);
  });
}

export function getBoardSaveState(workspaceId: string, appRoot: string): BoardSaveState {
  return boardSaveGenerations.get(saveKey(workspaceId, appRoot)) ?? EMPTY_SAVE_STATE;
}

export function subscribeBoardSaveGenerations(listener: () => void): () => void {
  boardSaveListeners.add(listener);
  return () => boardSaveListeners.delete(listener);
}

export function recordBoardSaveForTests(
  saved: Pick<DesignAppSaved, "workspaceId" | "appRoot">,
  now?: number,
): void {
  recordBoardSave(saved, now);
}

export function resetBoardSaveGenerationsForTests(): void {
  boardSaveUnsubscribe?.();
  boardSaveUnsubscribe = null;
  boardSaveGenerations.clear();
  boardSaveStoreVersion = 0;
  for (const listener of boardSaveListeners) listener();
}

/**
 * Reads monotonic per-(workspaceId, appRoot) save generations and lastSavedAt
 * timestamps from the module-level store. Subscribes permanently on first use
 * when `enabled` is true so saves during unmount still invalidate cached keys.
 */
export function useBoardSaveGenerations(
  workspaceId: string,
  enabled: boolean,
): {
  version: number;
  saveStateOf: (appRoot: string) => BoardSaveState;
  saveGenOf: (appRoot: string) => number;
} {
  React.useEffect(() => {
    if (!enabled) return;
    ensureBoardSaveSubscription();
  }, [enabled]);

  const version = React.useSyncExternalStore(
    subscribeBoardSaveGenerations,
    () => boardSaveStoreVersion,
    () => 0,
  );

  return React.useMemo(
    () => ({
      version,
      saveStateOf: (appRoot: string) => getBoardSaveState(workspaceId, appRoot),
      saveGenOf: (appRoot: string) => getBoardSaveState(workspaceId, appRoot).gen,
    }),
    [workspaceId, version],
  );
}

/** Reactive read of the applied Aiden appearance scheme ("light" | "dark") (B1). */
export function useAppliedAppearanceScheme(): "light" | "dark" {
  return React.useSyncExternalStore(
    subscribeAppliedAppearanceScheme,
    readAppliedAppearanceScheme,
    () => "light",
  );
}

/** Run key identifying one running board process instance, or null when not running. */
export function boardRunKeyFor(board: DesignBoardStatus | undefined): string | null {
  return board && board.phase === "running" && board.origin
    ? `${board.origin}#${board.since}`
    : null;
}

export interface ComponentSnapshotTarget {
  frameId: string;
  appRoot: string;
  boardRunKey: string;
  origin: string;
  viewport: { width: number; height: number };
  appScheme: "light" | "dark";
  dark: boolean;
  saveGen: number;
  lastSavedAt: number;
  key: string;
  stableKey: string;
  area: number;
  order: number;
}

/**
 * Pure selector of visible off-live component cards that need an offscreen
 * snapshot. Uses non-touching `cache.peek` (m9) and still selects cards whose
 * cached entry came from a retiring `"screen"` capture so offscreen captures
 * upgrade them to exact viewport resolution (M1).
 */
export function selectOffLiveComponentTargets(input: {
  frames: readonly DesignFrame[];
  viewport: { x: number; y: number; zoom: number };
  view: { w: number; h: number };
  live: ReadonlySet<string>;
  boardSnapshot: DesignBoardSnapshot | null | undefined;
  workspaceId: string;
  saveStateOf: (appRoot: string) => BoardSaveState;
  appScheme: "light" | "dark";
  cache: Pick<FrameSnapshotCache, "peek">;
  skipped: ReadonlyMap<string, string>;
  capturedKeys?: ReadonlyMap<string, string>;
  forced?: ReadonlyMap<string, string>;
  enabled: boolean;
  hidden: boolean;
}): ComponentSnapshotTarget[] {
  if (!input.enabled || input.hidden || !(input.viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)) return [];
  const { viewport, view } = input;
  const targets: ComponentSnapshotTarget[] = [];

  input.frames.forEach((frame, order) => {
    if (frame.kind !== "component" || frame.hidden || input.live.has(frame.id)) return;
    const appRoot = frame.appRoot ?? ".";
    const board = boardStatusFor(input.boardSnapshot, appRoot);
    const boardRunKey = boardRunKeyFor(board);
    if (!boardRunKey || !board?.origin) return;

    const left = Math.max(0, frame.x * viewport.zoom + viewport.x);
    const top = Math.max(0, frame.y * viewport.zoom + viewport.y);
    const right = Math.min(view.w, (frame.x + frame.w) * viewport.zoom + viewport.x);
    const bottom = Math.min(view.h, (frame.y + frame.h) * viewport.zoom + viewport.y);
    const visible = Math.max(0, right - left) * Math.max(0, bottom - top);
    if (visible <= 0) return;

    const viewportBox = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT;
    const dark = frame.colorScheme === "dark";
    const { gen: saveGen, lastSavedAt } = input.saveStateOf(appRoot);
    const key = componentSnapshotKey({
      boardRunKey,
      saveGen,
      viewport: viewportBox,
      appScheme: input.appScheme,
      dark,
    });
    const isForced = input.forced?.get(frame.id) === key;
    if (!isForced) {
      const cached = input.cache.peek(frame.id, key);
      // M1 & m9: skip only exact-key offscreen snapshots; screen captures upgrade in place.
      if (cached?.source === "offscreen") return;
      // R1-M1 / R2-m1: once an exact key succeeded, never re-target it on LRU eviction until the key changes,
      // but still allow a lower-res retiring "screen" capture at the same key to upgrade back to offscreen (S446).
      if (!cached && input.capturedKeys?.get(frame.id) === key) return;
    }
    if (input.skipped.get(frame.id) === key) return;

    const stableKey = componentSnapshotStableKey({
      boardRunKey,
      viewport: viewportBox,
      appScheme: input.appScheme,
      dark,
    });
    targets.push({
      frameId: frame.id,
      appRoot,
      boardRunKey,
      origin: board.origin,
      viewport: viewportBox,
      appScheme: input.appScheme,
      dark,
      saveGen,
      lastSavedAt,
      key,
      stableKey,
      area: visible,
      order,
    });
  });

  targets.sort((a, b) => b.area - a.area || a.order - b.order);
  return targets.slice(0, COMPONENT_SNAPSHOT_MAX_BATCH);
}

export type ComponentSnapshotApi = Pick<
  typeof designCanvasApi,
  "captureComponentSnapshot" | "cancelComponentSnapshots"
>;

export interface UseComponentSnapshotsInput {
  chatId: string;
  workspaceId: string;
  frames: readonly DesignFrame[];
  viewport?: { x: number; y: number; zoom: number };
  getViewport?: () => { x: number; y: number; zoom: number };
  view: { w: number; h: number };
  live: ReadonlySet<string>;
  boardSnapshot: DesignBoardSnapshot | null | undefined;
  appScheme: "light" | "dark";
  saveStateOf: (appRoot: string) => BoardSaveState;
  saveVersion: number;
  enabled: boolean;
  hidden: boolean;
  flushCanvas: () => Promise<boolean>;
  cache?: FrameSnapshotCache;
  api?: ComponentSnapshotApi;
  now?: () => number;
}

function targetRetryKey(frameId: string, key: string): string {
  return `${frameId}\u0000${key}`;
}

type SnapshotFingerprint = { stableKey: string; length: number; hashA: number; hashB: number };

/** Compact 96-bit fingerprint so identical-bytes save detection retains zero full data URLs outside FrameSnapshotCache. */
function snapshotDataUrlFingerprint(stableKey: string, dataUrl: string): SnapshotFingerprint {
  let hashA = 0x811c9dc5;
  let hashB = 5381;
  for (let i = 0; i < dataUrl.length; i += 1) {
    const ch = dataUrl.charCodeAt(i);
    hashA = Math.imul(hashA ^ ch, 0x01000193);
    hashB = ((hashB << 5) + hashB + ch) | 0;
  }
  return { stableKey, length: dataUrl.length, hashA: hashA >>> 0, hashB: hashB >>> 0 };
}

function sameSnapshotFingerprint(
  a: SnapshotFingerprint | undefined,
  b: SnapshotFingerprint,
): boolean {
  return (
    a !== undefined &&
    a.stableKey === b.stableKey &&
    a.length === b.length &&
    a.hashA === b.hashA &&
    a.hashB === b.hashB
  );
}

function matchesRenderedMetadata(
  res: {
    origin: string;
    viewport: { width: number; height: number };
    appScheme: "light" | "dark";
    frameDark: boolean;
  },
  target: ComponentSnapshotTarget,
): boolean {
  return (
    res.origin === target.origin &&
    res.viewport.width === target.viewport.width &&
    res.viewport.height === target.viewport.height &&
    res.appScheme === target.appScheme &&
    res.frameDark === target.dark
  );
}

/**
 * Schedules offscreen snapshots for visible off-live component cards with
 * debounce, trailing save settle, bounded retries, identical-bytes recheck,
 * and automatic sender-scoped cancellation.
 */
export function useComponentSnapshots(input: UseComponentSnapshotsInput): {
  isSkipped: (frameId: string, key: string) => boolean;
  notifyViewportChange: () => void;
} {
  const cache = input.cache ?? designFrameSnapshots;
  const api = input.api ?? designCanvasApi;
  const clock = input.now ?? Date.now;

  const latestRef = React.useRef(input);
  latestRef.current = input;
  const cacheRef = React.useRef(cache);
  cacheRef.current = cache;
  const apiRef = React.useRef(api);
  apiRef.current = api;
  const clockRef = React.useRef(clock);
  clockRef.current = clock;

  const skippedRef = React.useRef(new Map<string, string>());
  // R1-M1: tracks the exact key last stored in cache per frame so LRU eviction
  // under budget pressure never triggers an infinite recapture loop.
  const capturedKeyRef = React.useRef(new Map<string, string>());
  // R1-m1: 1-shot forced recapture keys scheduled by identical-bytes save rechecks,
  // executed through the same serialized runBatch/inFlightRef/cancel pipeline.
  const forceRecaptureRef = React.useRef(new Map<string, string>());
  // R2-n1: separate retry counters for foreign canceled/superseded vs cold-compile timeout.
  const cancelRetriesRef = React.useRef(new Map<string, number>());
  const timeoutRetriesRef = React.useRef(new Map<string, number>());
  const mismatchRetriesRef = React.useRef(new Map<string, number>());
  const retryAfterRef = React.useRef(new Map<string, number>());
  const recheckedRef = React.useRef(new Set<string>());
  const lastCapturedRef = React.useRef(new Map<string, SnapshotFingerprint>());
  const recheckTimersRef = React.useRef(
    new Map<string, { key: string; timer: ReturnType<typeof setTimeout> }>(),
  );

  const inFlightRef = React.useRef<{
    frameId: string;
    key: string;
    chatId: string;
    locallyCanceled: boolean;
  } | null>(null);
  const runningRef = React.useRef(false);
  const rescheduleNeededRef = React.useRef(false);
  const mountedRef = React.useRef(true);
  const sessionTokenRef = React.useRef(0);
  const scheduleTimerRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);

  const [skipVersion, setSkipVersion] = React.useState(0);
  const [scheduleTick, setScheduleTick] = React.useState(0);

  const bumpSchedule = React.useCallback(() => {
    if (mountedRef.current) setScheduleTick((n) => n + 1);
  }, []);

  const markSkipped = React.useCallback((frameId: string, key: string) => {
    if (skippedRef.current.get(frameId) === key) return;
    skippedRef.current.set(frameId, key);
    if (mountedRef.current) setSkipVersion((n) => n + 1);
  }, []);

  const readViewport = React.useCallback((): { x: number; y: number; zoom: number } => {
    const cur = latestRef.current;
    return cur.getViewport?.() ?? cur.viewport ?? { x: 0, y: 0, zoom: 1 };
  }, []);

  const computeTargets = React.useCallback((): ComponentSnapshotTarget[] => {
    const cur = latestRef.current;
    return selectOffLiveComponentTargets({
      frames: cur.frames,
      viewport: readViewport(),
      view: cur.view,
      live: cur.live,
      boardSnapshot: cur.boardSnapshot,
      workspaceId: cur.workspaceId,
      saveStateOf: cur.saveStateOf,
      appScheme: cur.appScheme,
      cache: cacheRef.current,
      skipped: skippedRef.current,
      capturedKeys: capturedKeyRef.current,
      forced: forceRecaptureRef.current,
      enabled: cur.enabled,
      hidden: cur.hidden,
    });
  }, [readViewport]);

  /**
   * Computes whether `frameId` is currently still off-live, visible, running,
   * and matching `expectedKey` (for both normal passes and R2-n2 rechecks).
   */
  const currentTargetState = React.useCallback(
    (frameId: string, expectedKey: string): ComponentSnapshotTarget | null => {
      const cur = latestRef.current;
      const viewport = readViewport();
      if (!cur.enabled || cur.hidden || !(viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)) return null;
      if (cur.live.has(frameId)) return null;
      const frame = cur.frames.find(
        (candidate) =>
          candidate.id === frameId && candidate.kind === "component" && !candidate.hidden,
      );
      if (!frame) return null;
      const appRoot = frame.appRoot ?? ".";
      const board = boardStatusFor(cur.boardSnapshot, appRoot);
      const boardRunKey = boardRunKeyFor(board);
      if (!boardRunKey || !board?.origin) return null;
      const left = Math.max(0, frame.x * viewport.zoom + viewport.x);
      const top = Math.max(0, frame.y * viewport.zoom + viewport.y);
      const right = Math.min(cur.view.w, (frame.x + frame.w) * viewport.zoom + viewport.x);
      const bottom = Math.min(cur.view.h, (frame.y + frame.h) * viewport.zoom + viewport.y);
      const visible = Math.max(0, right - left) * Math.max(0, bottom - top);
      if (visible <= 0) return null;
      const viewportBox = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT;
      const dark = frame.colorScheme === "dark";
      const { gen: saveGen, lastSavedAt } = cur.saveStateOf(appRoot);
      const key = componentSnapshotKey({
        boardRunKey,
        saveGen,
        viewport: viewportBox,
        appScheme: cur.appScheme,
        dark,
      });
      if (key !== expectedKey) return null;
      const stableKey = componentSnapshotStableKey({
        boardRunKey,
        viewport: viewportBox,
        appScheme: cur.appScheme,
        dark,
      });
      return {
        frameId,
        appRoot,
        boardRunKey,
        origin: board.origin,
        viewport: viewportBox,
        appScheme: cur.appScheme,
        dark,
        saveGen,
        lastSavedAt,
        key,
        stableKey,
        area: visible,
        order: 0,
      };
    },
    [readViewport],
  );

  const runBatch = React.useCallback(
    async (sessionToken: number) => {
      if (runningRef.current) {
        rescheduleNeededRef.current = true;
        return;
      }
      runningRef.current = true;
      rescheduleNeededRef.current = false;

      let stoppedOnTransientBoard = false;

      try {
        const nowTs = clockRef.current();
        const initialTargets = computeTargets().filter((target) => {
          const isForced = forceRecaptureRef.current.get(target.frameId) === target.key;
          if (isForced) return true;
          const rKey = targetRetryKey(target.frameId, target.key);
          const after = retryAfterRef.current.get(rKey) ?? 0;
          if (after > nowTs) return false;
          if (target.saveGen > 0 && target.lastSavedAt + COMPONENT_SNAPSHOT_SAVE_SETTLE_MS > nowTs)
            return false;
          return true;
        });

        for (const candidate of initialTargets) {
          if (!mountedRef.current || sessionTokenRef.current !== sessionToken) return;

          // m2: flush unsaved canvas edits before asking main to capture; abort pass on failure.
          const flushed = await latestRef.current.flushCanvas().catch(() => false);
          if (!flushed || !mountedRef.current || sessionTokenRef.current !== sessionToken) return;

          // Re-check eligibility and key freshness after awaiting flushCanvas.
          const target = currentTargetState(candidate.frameId, candidate.key);
          if (!target) {
            if (forceRecaptureRef.current.get(candidate.frameId) === candidate.key) {
              forceRecaptureRef.current.delete(candidate.frameId);
            }
            continue;
          }
          const isForcedRecheck = forceRecaptureRef.current.get(target.frameId) === target.key;
          if (!isForcedRecheck) {
            const cached = cacheRef.current.peek(target.frameId, target.key);
            if (cached?.source === "offscreen") continue;
            if (!cached && capturedKeyRef.current.get(target.frameId) === target.key) continue;
          } else {
            forceRecaptureRef.current.delete(target.frameId);
          }
          if (skippedRef.current.get(target.frameId) === target.key) continue;

          const rKey = targetRetryKey(target.frameId, target.key);
          const chatId = latestRef.current.chatId;
          const stamp = cacheRef.current.stamp(target.frameId);
          const active = {
            frameId: target.frameId,
            key: target.key,
            chatId,
            locallyCanceled: false,
          };
          inFlightRef.current = active;

          let res;
          try {
            res = await apiRef.current.captureComponentSnapshot(chatId, target.frameId);
          } catch {
            res = { error: "failed" as const };
          } finally {
            if (inFlightRef.current === active) inFlightRef.current = null;
          }

          if (!mountedRef.current || sessionTokenRef.current !== sessionToken) return;
          if (active.locallyCanceled) continue;

          // If the card changed key, went live, or left view while capturing, discard silently.
          const postTarget = currentTargetState(target.frameId, target.key);
          if (!postTarget) continue;

          if ("dataUrl" in res) {
            // B1 & m2: verify main's rendered metadata matches the renderer's target key.
            if (!matchesRenderedMetadata(res, postTarget)) {
              if (isForcedRecheck) continue;
              const count = (mismatchRetriesRef.current.get(rKey) ?? 0) + 1;
              mismatchRetriesRef.current.set(rKey, count);
              if (count <= 1) {
                retryAfterRef.current.set(
                  rKey,
                  clockRef.current() + COMPONENT_SNAPSHOT_DEBOUNCE_MS,
                );
              } else {
                markSkipped(target.frameId, target.key);
              }
              continue;
            }

            const nextFingerprint = snapshotDataUrlFingerprint(target.stableKey, res.dataUrl);
            const prevCaptured = lastCapturedRef.current.get(target.frameId);
            const identicalSaveRecapture =
              !isForcedRecheck &&
              target.saveGen > 0 &&
              sameSnapshotFingerprint(prevCaptured, nextFingerprint);

            const stored = cacheRef.current.set(
              target.frameId,
              target.key,
              res.dataUrl,
              stamp,
              "offscreen",
            );
            if (stored) {
              capturedKeyRef.current.set(target.frameId, target.key);
            }
            lastCapturedRef.current.set(target.frameId, nextFingerprint);
            skippedRef.current.delete(target.frameId);
            cancelRetriesRef.current.delete(rKey);
            timeoutRetriesRef.current.delete(rKey);
            mismatchRetriesRef.current.delete(rKey);
            retryAfterRef.current.delete(rKey);

            // M3, R2-n2 & R1-m1: if a save recapture matched the previous bytes, schedule 1 bounded
            // recheck routed through the same serialized runBatch/inFlightRef/cancel pipeline.
            if (identicalSaveRecapture && !recheckedRef.current.has(rKey)) {
              recheckedRef.current.add(rKey);
              const existingTimer = recheckTimersRef.current.get(target.frameId);
              if (existingTimer) clearTimeout(existingTimer.timer);
              const timer = setTimeout(() => {
                recheckTimersRef.current.delete(target.frameId);
                if (!mountedRef.current || sessionTokenRef.current !== sessionToken) return;
                if (!currentTargetState(target.frameId, target.key)) return;
                forceRecaptureRef.current.set(target.frameId, target.key);
                if (runningRef.current) {
                  rescheduleNeededRef.current = true;
                } else {
                  void runBatch(sessionToken);
                }
              }, COMPONENT_SNAPSHOT_SAVE_RECHECK_MS);
              recheckTimersRef.current.set(target.frameId, { key: target.key, timer });
            }
            continue;
          }

          // For a 1-shot save recheck, keep the already-cached snapshot on per-card failures.
          if (isForcedRecheck) {
            if (
              res.error === "app-not-running" ||
              res.error === "live-off" ||
              res.error === "unavailable"
            ) {
              stoppedOnTransientBoard = true;
              break;
            }
            continue;
          }

          // R2-n1: error handling with separate retry counters, continuing the batch
          // on per-card failures and stopping only on board/live unavailability.
          switch (res.error) {
            case "too-large":
            case "failed":
              markSkipped(target.frameId, target.key);
              continue;
            case "canceled":
            case "superseded": {
              const count = (cancelRetriesRef.current.get(rKey) ?? 0) + 1;
              cancelRetriesRef.current.set(rKey, count);
              if (count <= COMPONENT_SNAPSHOT_MAX_RETRIES) {
                retryAfterRef.current.set(
                  rKey,
                  clockRef.current() + COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS,
                );
              } else {
                markSkipped(target.frameId, target.key);
              }
              continue;
            }
            case "timeout": {
              const count = (timeoutRetriesRef.current.get(rKey) ?? 0) + 1;
              timeoutRetriesRef.current.set(rKey, count);
              if (count <= COMPONENT_SNAPSHOT_MAX_TIMEOUT_RETRIES) {
                retryAfterRef.current.set(
                  rKey,
                  clockRef.current() + COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS,
                );
              } else {
                markSkipped(target.frameId, target.key);
              }
              continue;
            }
            case "app-not-running":
            case "live-off":
            case "unavailable":
              stoppedOnTransientBoard = true;
              break;
          }
          if (stoppedOnTransientBoard) break;
        }
      } finally {
        runningRef.current = false;
        // R1-n4: honor rescheduleNeededRef even across sessionToken changes so a
        // pending batch from a newer session can never stall behind an exiting one.
        if (mountedRef.current) {
          if (rescheduleNeededRef.current) {
            rescheduleNeededRef.current = false;
            bumpSchedule();
          } else if (
            sessionTokenRef.current === sessionToken &&
            !stoppedOnTransientBoard &&
            computeTargets().length > 0
          ) {
            bumpSchedule();
          }
        }
      }
    },
    [bumpSchedule, computeTargets, currentTargetState, markSkipped],
  );

  const cancelStaleCaptures = React.useCallback(() => {
    const curChatId = latestRef.current.chatId;
    const active = inFlightRef.current;
    if (active && !active.locallyCanceled) {
      if (active.chatId !== curChatId || !currentTargetState(active.frameId, active.key)) {
        active.locallyCanceled = true;
        void apiRef.current
          .cancelComponentSnapshots(active.chatId, [active.frameId])
          .catch(() => undefined);
      }
    }
    for (const [frameId, entry] of recheckTimersRef.current) {
      if (!currentTargetState(frameId, entry.key)) {
        clearTimeout(entry.timer);
        recheckTimersRef.current.delete(frameId);
      }
    }
    for (const [frameId, key] of forceRecaptureRef.current) {
      if (!currentTargetState(frameId, key)) {
        forceRecaptureRef.current.delete(frameId);
      }
    }
  }, [currentTargetState]);

  const clearScheduleTimer = React.useCallback(() => {
    if (scheduleTimerRef.current !== null) {
      clearTimeout(scheduleTimerRef.current);
      scheduleTimerRef.current = null;
    }
  }, []);

  const scheduleCaptures = React.useCallback(() => {
    clearScheduleTimer();
    const targets = computeTargets();
    if (targets.length === 0) return;

    const nowTs = clockRef.current();
    let minWait = Number.POSITIVE_INFINITY;
    for (const target of targets) {
      const rKey = targetRetryKey(target.frameId, target.key);
      const retryWait = Math.max(0, (retryAfterRef.current.get(rKey) ?? 0) - nowTs);
      const saveWait =
        target.saveGen > 0
          ? Math.max(0, target.lastSavedAt + COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - nowTs)
          : 0;
      const targetWait = Math.max(COMPONENT_SNAPSHOT_DEBOUNCE_MS, retryWait, saveWait);
      if (targetWait < minWait) minWait = targetWait;
    }

    const sessionToken = sessionTokenRef.current;
    scheduleTimerRef.current = setTimeout(() => {
      scheduleTimerRef.current = null;
      void runBatch(sessionToken);
    }, minWait);
  }, [clearScheduleTimer, computeTargets, runBatch]);

  const notifyViewportChange = React.useCallback(() => {
    cancelStaleCaptures();
    scheduleCaptures();
  }, [cancelStaleCaptures, scheduleCaptures]);

  // Cancel in-flight capture or pending recheck timer/force entry immediately if its
  // target entered live, changed key, dropped off-screen, or zoomed out.
  React.useEffect(() => {
    cancelStaleCaptures();
  }, [
    input.chatId,
    input.workspaceId,
    input.frames,
    input.viewport,
    input.view,
    input.live,
    input.boardSnapshot,
    input.appScheme,
    input.saveVersion,
    input.enabled,
    input.hidden,
    cancelStaleCaptures,
  ]);

  // Schedule debounced + save-settled batch capture whenever eligible targets exist.
  React.useEffect(() => {
    scheduleCaptures();
    return clearScheduleTimer;
  }, [
    input.chatId,
    input.workspaceId,
    input.frames,
    input.viewport,
    input.view,
    input.live,
    input.boardSnapshot,
    input.appScheme,
    input.saveVersion,
    input.enabled,
    input.hidden,
    skipVersion,
    scheduleTick,
    scheduleCaptures,
    clearScheduleTimer,
  ]);

  // Cancel all captures for this sender when switching chats/workspaces or unmounting.
  React.useEffect(() => {
    mountedRef.current = true;
    const chatId = input.chatId;
    const recheckTimers = recheckTimersRef.current;
    const skipped = skippedRef.current;
    const capturedKey = capturedKeyRef.current;
    const forceRecapture = forceRecaptureRef.current;
    const cancelRetries = cancelRetriesRef.current;
    const timeoutRetries = timeoutRetriesRef.current;
    const mismatchRetries = mismatchRetriesRef.current;
    const retryAfter = retryAfterRef.current;
    const rechecked = recheckedRef.current;
    const lastCaptured = lastCapturedRef.current;
    return () => {
      sessionTokenRef.current += 1;
      clearScheduleTimer();
      if (inFlightRef.current) {
        inFlightRef.current.locallyCanceled = true;
        inFlightRef.current = null;
      }
      for (const entry of recheckTimers.values()) clearTimeout(entry.timer);
      recheckTimers.clear();
      skipped.clear();
      capturedKey.clear();
      forceRecapture.clear();
      cancelRetries.clear();
      timeoutRetries.clear();
      mismatchRetries.clear();
      retryAfter.clear();
      rechecked.clear();
      lastCaptured.clear();
      void apiRef.current.cancelComponentSnapshots(chatId).catch(() => undefined);
    };
  }, [input.chatId, input.workspaceId, clearScheduleTimer]);

  React.useEffect(
    () => () => {
      mountedRef.current = false;
      clearScheduleTimer();
    },
    [clearScheduleTimer],
  );

  const isSkipped = React.useCallback(
    (frameId: string, key: string) => {
      void skipVersion;
      return skippedRef.current.get(frameId) === key;
    },
    [skipVersion],
  );

  return { isSkipped, notifyViewportChange };
}
