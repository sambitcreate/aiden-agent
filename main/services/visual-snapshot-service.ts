import type {
  VisualPreviewJob,
  VisualPreviewOutcome,
  VisualSnapshotJob,
} from "./visual-snapshot-core.js";

/**
 * The process-wide snapshot queue, installed by the main process at startup.
 * Kept free of Electron imports so generation code can enqueue work without
 * pulling in a window implementation (and stays testable without one).
 */
export interface SnapshotQueue {
  enqueue(job: VisualSnapshotJob): void;
  preview(job: VisualPreviewJob, signal?: AbortSignal): Promise<VisualPreviewOutcome>;
  cancelChat(chatId: string): void;
  dispose(): void;
  idle(): Promise<void>;
}

/**
 * Lightweight lazy proxy for the process-wide snapshot queue. Defers loading
 * the Electron capture window and HTML scanner (`parse5`) until a snapshot or
 * preview is actually requested, while preserving per-chat cancellation and
 * disposal guarantees across the async load boundary.
 */
export function createLazyVisualSnapshotQueue(
  load: () => Promise<SnapshotQueue | null>,
  onError?: (error: unknown) => void,
): SnapshotQueue {
  let loaded: SnapshotQueue | null = null;
  let loading: Promise<SnapshotQueue | null> | null = null;
  let disposed = false;
  const cancelledChats = new Set<string>();
  const cancelGenerations = new Map<string, number>();

  const cancelGeneration = (chatId: string): number => cancelGenerations.get(chatId) ?? 0;

  const ensureLoaded = (): Promise<SnapshotQueue | null> => {
    if (disposed) return Promise.resolve(null);
    if (loaded) return Promise.resolve(loaded);
    if (!loading) {
      let pending: Promise<SnapshotQueue | null>;
      try {
        pending = Promise.resolve(load());
      } catch (error) {
        onError?.(error);
        return Promise.resolve(null);
      }
      loading = pending
        .then((queue) => {
          if (!queue || disposed) {
            queue?.dispose();
            loading = null;
            return null;
          }
          loaded = queue;
          for (const chatId of cancelledChats) {
            queue.cancelChat(chatId);
          }
          return queue;
        })
        .catch((error: unknown) => {
          loading = null;
          onError?.(error);
          return null;
        });
    }
    return loading;
  };

  return {
    enqueue(job: VisualSnapshotJob): void {
      if (disposed || job.visuals.length === 0) return;
      cancelledChats.delete(job.chatId);
      if (loaded) {
        loaded.enqueue(job);
        return;
      }
      const generation = cancelGeneration(job.chatId);
      void ensureLoaded().then((queue) => {
        if (!queue || disposed || cancelGeneration(job.chatId) !== generation) return;
        queue.enqueue(job);
      });
    },

    async preview(job: VisualPreviewJob, signal?: AbortSignal): Promise<VisualPreviewOutcome> {
      if (disposed) return { status: "unavailable" };
      if (signal?.aborted) return { status: "cancelled" };
      if (cancelledChats.has(job.chatId)) return { status: "unavailable" };
      const generation = cancelGeneration(job.chatId);
      const queue = await ensureLoaded();
      if (
        !queue ||
        disposed ||
        cancelGeneration(job.chatId) !== generation ||
        cancelledChats.has(job.chatId)
      ) {
        return { status: "unavailable" };
      }
      if (signal?.aborted) return { status: "cancelled" };
      return queue.preview(job, signal);
    },

    cancelChat(chatId: string): void {
      cancelledChats.add(chatId);
      cancelGenerations.set(chatId, cancelGeneration(chatId) + 1);
      loaded?.cancelChat(chatId);
    },

    dispose(): void {
      if (disposed) return;
      disposed = true;
      if (loaded) {
        loaded.dispose();
        loaded = null;
        return;
      }
      if (loading) {
        void loading.then((queue) => queue?.dispose()).catch(() => undefined);
      }
    },

    async idle(): Promise<void> {
      if (loaded) {
        await loaded.idle();
        return;
      }
      if (loading) {
        const queue = await loading;
        if (queue && !disposed) await queue.idle();
      }
    },
  };
}

let installed: SnapshotQueue | null = null;

export function installVisualSnapshotQueue(queue: SnapshotQueue): void {
  installed = queue;
}

/** Best-effort and non-blocking: never delays the reply it follows. */
export function enqueueVisualSnapshots(job: VisualSnapshotJob): void {
  installed?.enqueue(job);
}

/**
 * Draws one visual now for `preview_visual`. "unavailable" until the desktop
 * installs its capture window, and always in a process without one.
 */
export function previewVisualSnapshot(
  job: VisualPreviewJob,
  signal?: AbortSignal,
): Promise<VisualPreviewOutcome> {
  return installed
    ? installed.preview(job, signal)
    : Promise.resolve({ status: "unavailable" as const });
}

export function cancelVisualSnapshots(chatId: string): void {
  installed?.cancelChat(chatId);
}

export function disposeVisualSnapshots(): void {
  installed?.dispose();
  installed = null;
}
