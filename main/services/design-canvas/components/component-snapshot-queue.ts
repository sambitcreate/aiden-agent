// Sequential per-card offscreen snapshot queue (design mode v2 Phase 6c,
// S443, R2-M1, M4, M5, n4). Runs at global concurrency 1 with bounded queue
// depth (24) and zero retained PNG buffers in main. Supersedence is keyed per
// (workspaceId, senderId, frameId) so two windows on the same workspace never
// ping-pong-abort each other; cancelFrames is likewise sender-scoped.

import type { DesignBoardSnapshot } from "../../../../renderer/shared/design-app.js";
import type {
  ComponentSnapshotError,
  ComponentSnapshotResult,
} from "../../../../renderer/shared/design-canvas/component-frame.js";
import type {
  ComponentSnapshotRenderRequest,
  ComponentSnapshotRenderResult,
} from "../app-frames/app-export.js";

export type { ComponentSnapshotError, ComponentSnapshotResult };

/** Maximum queued jobs waiting behind the 1 active capture; oldest drops as "superseded". */
export const COMPONENT_SNAPSHOT_MAX_QUEUED = 24;

export interface ComponentSnapshotJobInput {
  workspaceId: string;
  appRoot: string;
  frameId: string;
  senderId: number;
  origin: string;
  url: string;
  width: number;
  height: number;
  appScheme: "light" | "dark";
  colorScheme?: "light" | "dark";
  /** Re-checked right before opening the hidden window (M5). */
  verifyRunning(): Promise<"ok" | "app-not-running" | "unavailable">;
  /** Optional pre-load hook (e.g. awaiting `clearSettled(origin)`, n3). */
  beforeRender?(): Promise<void>;
}

export interface ComponentSnapshotQueue {
  enqueue(job: ComponentSnapshotJobInput): Promise<ComponentSnapshotResult>;
  cancelWorkspace(workspaceId: string): void;
  cancelBoard(workspaceId: string, appRoot: string): void;
  cancelSender(senderId: number): void;
  /** Sender-scoped cancellation (M4): cancels only jobs belonging to `senderId` in `workspaceId`. */
  cancelFrames(workspaceId: string, senderId: number, frameIds?: ReadonlySet<string>): void;
  syncBoardStatus(snapshot: DesignBoardSnapshot): void;
  dispose(): void;
  stats(): { active: number; queued: number };
}

interface QueuedEntry {
  job: ComponentSnapshotJobInput;
  resolve(result: ComponentSnapshotResult): void;
  settled: boolean;
  cancelReason: "superseded" | "canceled" | null;
  controller: AbortController | null;
}

function sameSenderFrame(a: ComponentSnapshotJobInput, b: ComponentSnapshotJobInput): boolean {
  return a.workspaceId === b.workspaceId && a.senderId === b.senderId && a.frameId === b.frameId;
}

function boardKey(workspaceId: string, appRoot: string): string {
  return `${workspaceId}\u0000${appRoot}`;
}

export function createComponentSnapshotQueue(deps: {
  render(
    req: ComponentSnapshotRenderRequest,
    signal: AbortSignal,
  ): Promise<ComponentSnapshotRenderResult>;
}): ComponentSnapshotQueue {
  const queue: QueuedEntry[] = [];
  let active: QueuedEntry | null = null;
  let pumping = false;
  let disposed = false;
  /** Tracks last seen running `${origin}#${since}` per `${workspaceId}\0${appRoot}`. */
  const runningBoards = new Map<string, string>();

  const finish = (entry: QueuedEntry, result: ComponentSnapshotResult): void => {
    if (entry.settled) return;
    entry.settled = true;
    entry.resolve(result);
  };

  const abortEntry = (entry: QueuedEntry, reason: "superseded" | "canceled"): void => {
    if (entry.settled) return;
    if (entry.cancelReason === null) entry.cancelReason = reason;
    entry.controller?.abort();
  };

  const cancelMatching = (
    predicate: (job: ComponentSnapshotJobInput) => boolean,
    reason: "superseded" | "canceled",
  ): void => {
    for (let i = queue.length - 1; i >= 0; i -= 1) {
      const entry = queue[i]!;
      if (!predicate(entry.job)) continue;
      queue.splice(i, 1);
      entry.cancelReason = reason;
      finish(entry, { error: reason });
    }
    if (active && predicate(active.job)) {
      abortEntry(active, reason);
    }
  };

  const drain = async (): Promise<void> => {
    if (pumping) return;
    pumping = true;
    try {
      while (queue.length > 0) {
        const entry = queue.shift()!;
        if (entry.settled) continue;
        if (disposed || entry.cancelReason !== null) {
          finish(entry, { error: entry.cancelReason ?? "canceled" });
          continue;
        }
        const controller = new AbortController();
        entry.controller = controller;
        active = entry;
        try {
          let check: "ok" | "app-not-running" | "unavailable";
          try {
            check = await entry.job.verifyRunning();
          } catch {
            check = "unavailable";
          }
          if (entry.cancelReason !== null || controller.signal.aborted || disposed) {
            finish(entry, { error: entry.cancelReason ?? "canceled" });
            continue;
          }
          if (check !== "ok") {
            finish(entry, { error: check });
            continue;
          }
          if (entry.job.beforeRender) {
            try {
              await entry.job.beforeRender();
            } catch {
              // Best-effort SW settle check; continue unless aborted.
            }
            if (entry.cancelReason !== null || controller.signal.aborted || disposed) {
              finish(entry, { error: entry.cancelReason ?? "canceled" });
              continue;
            }
          }
          const rendered = await deps.render(
            {
              url: entry.job.url,
              origin: entry.job.origin,
              width: entry.job.width,
              height: entry.job.height,
              appScheme: entry.job.appScheme,
              ...(entry.job.colorScheme ? { colorScheme: entry.job.colorScheme } : {}),
            },
            controller.signal,
          );
          if (entry.cancelReason !== null || controller.signal.aborted || disposed) {
            finish(entry, { error: entry.cancelReason ?? "canceled" });
            continue;
          }
          if (rendered.ok) {
            finish(entry, {
              dataUrl: rendered.dataUrl,
              origin: entry.job.origin,
              viewport: { width: entry.job.width, height: entry.job.height },
              appScheme: entry.job.appScheme,
              frameDark: entry.job.colorScheme === "dark",
              width: rendered.width,
              height: rendered.height,
              bytes: rendered.bytes,
            });
          } else if (rendered.reason === "too-large") {
            finish(entry, { error: "too-large" });
          } else if (rendered.reason === "timeout") {
            finish(entry, { error: "timeout" });
          } else {
            finish(entry, { error: "failed" });
          }
        } catch {
          if (entry.cancelReason !== null || controller.signal.aborted || disposed) {
            finish(entry, { error: entry.cancelReason ?? "canceled" });
          } else {
            finish(entry, { error: "failed" });
          }
        } finally {
          if (active === entry) active = null;
          entry.controller = null;
        }
      }
    } finally {
      pumping = false;
      if (queue.length > 0 && !disposed) {
        void drain();
      }
    }
  };

  return {
    enqueue(job) {
      if (disposed) return Promise.resolve({ error: "canceled" });
      // R2-M1: supersedence is keyed per (workspaceId, senderId, frameId) so two windows never ping-pong-abort each other.
      cancelMatching((existing) => sameSenderFrame(existing, job), "superseded");
      while (queue.length >= COMPONENT_SNAPSHOT_MAX_QUEUED) {
        // Main n2: prefer evicting the same sender's oldest job before another window's.
        const sameSenderIdx = queue.findIndex((entry) => entry.job.senderId === job.senderId);
        const dropIdx = sameSenderIdx >= 0 ? sameSenderIdx : 0;
        const [dropped] = queue.splice(dropIdx, 1);
        if (!dropped) break;
        dropped.cancelReason = "superseded";
        finish(dropped, { error: "superseded" });
      }
      return new Promise<ComponentSnapshotResult>((resolve) => {
        queue.push({
          job,
          resolve,
          settled: false,
          cancelReason: null,
          controller: null,
        });
        void drain();
      });
    },

    cancelWorkspace(workspaceId) {
      cancelMatching((job) => job.workspaceId === workspaceId, "canceled");
      for (const key of [...runningBoards.keys()]) {
        if (key.startsWith(`${workspaceId}\u0000`)) runningBoards.delete(key);
      }
    },

    cancelBoard(workspaceId, appRoot) {
      cancelMatching(
        (job) => job.workspaceId === workspaceId && job.appRoot === appRoot,
        "canceled",
      );
      runningBoards.delete(boardKey(workspaceId, appRoot));
    },

    cancelSender(senderId) {
      cancelMatching((job) => job.senderId === senderId, "canceled");
    },

    cancelFrames(workspaceId, senderId, frameIds) {
      cancelMatching(
        (job) =>
          job.workspaceId === workspaceId &&
          job.senderId === senderId &&
          (frameIds === undefined || frameIds.has(job.frameId)),
        "canceled",
      );
    },

    syncBoardStatus(snapshot) {
      const seenRoots = new Set<string>();
      for (const board of snapshot.boards) {
        seenRoots.add(board.appRoot);
        const key = boardKey(snapshot.workspaceId, board.appRoot);
        const nextRun =
          board.phase === "running" && board.origin ? `${board.origin}#${board.since}` : null;
        const prevRun = runningBoards.get(key) ?? null;
        if (nextRun === null) {
          runningBoards.delete(key);
          cancelMatching(
            (job) => job.workspaceId === snapshot.workspaceId && job.appRoot === board.appRoot,
            "canceled",
          );
        } else {
          if (prevRun !== null && prevRun !== nextRun) {
            cancelMatching(
              (job) => job.workspaceId === snapshot.workspaceId && job.appRoot === board.appRoot,
              "canceled",
            );
          }
          runningBoards.set(key, nextRun);
        }
      }
      // Any previously tracked board in this workspace that disappeared from snapshot is no longer running.
      const prefix = `${snapshot.workspaceId}\u0000`;
      for (const key of [...runningBoards.keys()]) {
        if (!key.startsWith(prefix)) continue;
        const appRoot = key.slice(prefix.length);
        if (!seenRoots.has(appRoot)) {
          runningBoards.delete(key);
          cancelMatching(
            (job) => job.workspaceId === snapshot.workspaceId && job.appRoot === appRoot,
            "canceled",
          );
        }
      }
    },

    dispose() {
      disposed = true;
      runningBoards.clear();
      cancelMatching(() => true, "canceled");
    },

    stats() {
      return { active: active ? 1 : 0, queued: queue.length };
    },
  };
}
