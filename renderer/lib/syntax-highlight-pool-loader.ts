// Lazy loader for HighlightWorkerPool so the worker pool implementation stays
// outside MAIN_WINDOW_INITIAL_JS_BUDGET while remaining synchronously accessible
// once loaded or overridden in tests.

import type { HighlightWorkerPool } from "./highlight-worker-pool";

let poolOverride: HighlightWorkerPool | null = null;
let loadedPool: HighlightWorkerPool | null = null;
let loadPromise: Promise<HighlightWorkerPool> | null = null;

/** Synchronous accessor when a test pool is installed or the pool chunk has already loaded. */
export function getLoadedHighlightWorkerPool(): HighlightWorkerPool | null {
  return poolOverride ?? loadedPool;
}

/** Called by `setHighlightWorkerPoolForTests` to synchronize the lazy loader. */
export function setHighlightWorkerPoolOverride(pool: HighlightWorkerPool | null): void {
  poolOverride = pool;
  if (pool === null) {
    loadedPool = null;
    loadPromise = null;
  }
}

/** Dynamically load the singleton HighlightWorkerPool chunk on first highlight request. */
export function loadHighlightWorkerPool(): Promise<HighlightWorkerPool> {
  if (poolOverride) return Promise.resolve(poolOverride);
  if (loadedPool) return Promise.resolve(loadedPool);
  loadPromise ??= import("./highlight-worker-pool")
    .then((module) => {
      const pool = module.getHighlightWorkerPool();
      loadedPool = pool;
      return pool;
    })
    .catch((error: unknown) => {
      loadPromise = null;
      throw error;
    });
  return loadPromise;
}
