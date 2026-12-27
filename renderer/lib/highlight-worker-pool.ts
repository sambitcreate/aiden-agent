// Reference-counted highlight.js Web Worker pool with bounded LRU caching,
// 120-second idle worker teardown, and monotonic stale-request cancellation.

import { resolveHighlightLanguage } from "./syntax-highlight-languages";
import { setHighlightWorkerPoolOverride } from "./syntax-highlight-pool-loader";
import {
  HIGHLIGHT_CACHE_LIMIT,
  HIGHLIGHT_WORKER_IDLE_TTL_MS,
  type HighlightContinuationState,
  type HighlightWorkerRequest,
  type HighlightWorkerResponse,
} from "./syntax-highlight-protocol";

export interface HighlightWorkerLike {
  postMessage: (message: HighlightWorkerRequest) => void;
  terminate: () => void;
  onmessage: ((event: { data: HighlightWorkerResponse }) => void) | null;
  onerror: ((event: unknown) => void) | null;
}

export type HighlightWorkerFactory = () =>
  | HighlightWorkerLike
  | null
  | Promise<HighlightWorkerLike | null>;

export interface HighlightWorkerPoolOptions {
  hardwareConcurrency?: number;
  idleTtlMs?: number;
  cacheLimit?: number;
  workerFactory?: HighlightWorkerFactory;
  setTimeoutFn?: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeoutFn?: (handle: ReturnType<typeof setTimeout>) => void;
}

interface PendingRequest {
  workerIndex: number;
  resolve: (response: HighlightWorkerResponse | null) => void;
}

interface WorkerSlot {
  worker: HighlightWorkerLike | null;
  creating: Promise<HighlightWorkerLike | null> | null;
}

/**
 * Compute worker pool size from logical CPU cores, clamped between 2 and 6:
 * `Math.max(2, Math.min(6, Math.floor(cores / 2)))`.
 */
export function computeHighlightWorkerPoolSize(hardwareConcurrency?: number): number {
  const detected =
    typeof hardwareConcurrency === "number" &&
    Number.isFinite(hardwareConcurrency) &&
    hardwareConcurrency > 0
      ? hardwareConcurrency
      : typeof navigator !== "undefined" &&
          typeof navigator.hardwareConcurrency === "number" &&
          Number.isFinite(navigator.hardwareConcurrency) &&
          navigator.hardwareConcurrency > 0
        ? navigator.hardwareConcurrency
        : 4;
  return Math.max(2, Math.min(6, Math.floor(detected / 2)));
}

async function createDefaultHighlightWorker(): Promise<HighlightWorkerLike | null> {
  if (typeof Worker === "undefined") return null;
  try {
    // Dynamic import inside a function keeps the worker entry and all 39 lazy
    // highlight.js grammar chunks outside MAIN_WINDOW_INITIAL_JS_BUDGET.
    const module = await import("./syntax-highlight.worker?worker");
    const WorkerCtor = module.default;
    return new WorkerCtor() as unknown as HighlightWorkerLike;
  } catch {
    return null;
  }
}

export class HighlightWorkerPool {
  readonly poolSize: number;
  readonly idleTtlMs: number;
  readonly cacheLimit: number;

  private readonly workerFactory: HighlightWorkerFactory;
  private readonly setTimeoutFn: (
    callback: () => void,
    ms: number,
  ) => ReturnType<typeof setTimeout>;
  private readonly clearTimeoutFn: (handle: ReturnType<typeof setTimeout>) => void;

  private readonly slots: WorkerSlot[] = [];
  private readonly pending = new Map<number, PendingRequest>();
  private readonly awaitingWorker = new Set<number>();
  private readonly cancelled = new Set<number>();
  private readonly cache = new Map<string, string | readonly string[]>();

  private consumerCount = 0;
  private nextRequestId = 0;
  private nextWorkerIndex = 0;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private workerCreationFailed = false;
  private poolEpoch = 0;

  constructor(options: HighlightWorkerPoolOptions = {}) {
    this.poolSize = computeHighlightWorkerPoolSize(options.hardwareConcurrency);
    this.idleTtlMs = options.idleTtlMs ?? HIGHLIGHT_WORKER_IDLE_TTL_MS;
    this.cacheLimit = options.cacheLimit ?? HIGHLIGHT_CACHE_LIMIT;
    this.workerFactory = options.workerFactory ?? createDefaultHighlightWorker;
    this.setTimeoutFn = options.setTimeoutFn ?? ((cb, ms) => globalThis.setTimeout(cb, ms));
    this.clearTimeoutFn = options.clearTimeoutFn ?? ((handle) => globalThis.clearTimeout(handle));
  }

  getConsumerCount(): number {
    return this.consumerCount;
  }

  getWorkerCount(): number {
    let count = 0;
    for (const slot of this.slots) {
      if (slot.worker !== null) count += 1;
    }
    return count;
  }

  getCacheSize(): number {
    return this.cache.size;
  }

  /**
   * Register an active consumer. Cancels any pending idle teardown timer.
   * Returns an idempotent release function; when active consumers reach 0,
   * pooled workers are scheduled for termination after `idleTtlMs` (120s).
   */
  acquire(): () => void {
    this.consumerCount += 1;
    this.cancelIdleTimer();
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.consumerCount = Math.max(0, this.consumerCount - 1);
      if (this.consumerCount === 0) {
        this.scheduleIdleTeardown();
      }
    };
  }

  /** Cancel an in-flight request by ID so any delayed worker reply is ignored. */
  cancelRequest(requestId: number): void {
    const entry = this.pending.get(requestId);
    if (entry) {
      this.pending.delete(requestId);
      entry.resolve(null);
      if (this.consumerCount === 0 && this.pending.size === 0) {
        this.scheduleIdleTeardown();
      }
      return;
    }
    if (this.awaitingWorker.has(requestId)) {
      this.cancelled.add(requestId);
    }
  }

  /** Immediately terminate all live workers and reject/nullify pending work. */
  terminateAll(): void {
    this.cancelIdleTimer();
    this.poolEpoch += 1;
    for (const slot of this.slots) {
      if (slot.worker) {
        slot.worker.onmessage = null;
        slot.worker.onerror = null;
        try {
          slot.worker.terminate();
        } catch {
          // Ignore termination errors during teardown.
        }
      }
    }
    this.slots.length = 0;
    this.nextWorkerIndex = 0;
    const pendingEntries = [...this.pending.values()];
    this.pending.clear();
    this.awaitingWorker.clear();
    this.cancelled.clear();
    for (const entry of pendingEntries) {
      entry.resolve(null);
    }
  }

  /** Allocate a monotonic request ID for caller-side cancellation tracking. */
  allocateRequestId(): number {
    this.nextRequestId += 1;
    return this.nextRequestId;
  }

  async highlightBlock(
    code: string,
    label: string | undefined,
    requestId = this.allocateRequestId(),
  ): Promise<string | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;

    const cacheKey = `b\0${language}\0${code}`;
    const cached = this.getCached(cacheKey);
    if (typeof cached === "string") return cached;

    const response = await this.dispatch({ id: requestId, kind: "block", code, language });
    if (!response || !response.ok || response.kind !== "block") return null;
    this.setCached(cacheKey, response.html);
    return response.html;
  }

  async highlightLines(
    lines: readonly string[],
    label: string | undefined,
    requestId = this.allocateRequestId(),
  ): Promise<readonly string[] | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;
    if (lines.length === 0) return [];

    const cacheKey = `l\0${language}\0${lines.join("\0")}`;
    const cached = this.getCached(cacheKey);
    if (Array.isArray(cached)) return cached;

    const response = await this.dispatch({ id: requestId, kind: "lines", lines, language });
    if (!response || !response.ok || response.kind !== "lines") return null;
    this.setCached(cacheKey, response.htmlLines);
    return response.htmlLines;
  }

  async highlightIncremental(
    lines: readonly string[],
    label: string | undefined,
    continuation: HighlightContinuationState | null,
    requestId = this.allocateRequestId(),
  ): Promise<{
    htmlLines: string[];
    continuation: HighlightContinuationState | null;
  } | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;
    if (lines.length === 0) return { htmlLines: [], continuation };

    const response = await this.dispatch({
      id: requestId,
      kind: "incremental",
      lines,
      language,
      continuation,
    });
    if (!response || !response.ok || response.kind !== "incremental") return null;
    return { htmlLines: response.htmlLines, continuation: response.continuation };
  }

  private getCached(key: string): string | readonly string[] | undefined {
    const existing = this.cache.get(key);
    if (existing === undefined) return undefined;
    // Refresh recency for LRU ordering.
    this.cache.delete(key);
    this.cache.set(key, existing);
    return existing;
  }

  private setCached(key: string, value: string | readonly string[]): void {
    if (this.cacheLimit <= 0) return;
    if (this.cache.has(key)) {
      this.cache.delete(key);
    } else if (this.cache.size >= this.cacheLimit) {
      const oldestKey = this.cache.keys().next().value;
      if (oldestKey !== undefined) this.cache.delete(oldestKey);
    }
    this.cache.set(key, value);
  }

  private cancelIdleTimer(): void {
    if (this.idleTimer !== null) {
      this.clearTimeoutFn(this.idleTimer);
      this.idleTimer = null;
    }
  }

  private scheduleIdleTeardown(): void {
    if (this.consumerCount > 0 || this.getWorkerCount() === 0) return;
    this.cancelIdleTimer();
    const timer = this.setTimeoutFn(() => {
      this.idleTimer = null;
      if (this.consumerCount === 0 && this.pending.size === 0) {
        this.terminateAll();
      } else if (this.consumerCount === 0) {
        this.scheduleIdleTeardown();
      }
    }, this.idleTtlMs);
    (timer as { unref?: () => void }).unref?.();
    this.idleTimer = timer;
  }

  private async ensureWorkerAt(slotIndex: number): Promise<HighlightWorkerLike | null> {
    if (this.workerCreationFailed) return null;
    while (this.slots.length <= slotIndex) {
      this.slots.push({ worker: null, creating: null });
    }
    const slot = this.slots[slotIndex]!;
    if (slot.worker) return slot.worker;
    if (slot.creating) return slot.creating;

    const epoch = this.poolEpoch;
    slot.creating = Promise.resolve()
      .then(() => this.workerFactory())
      .then(
        (worker) => {
          slot.creating = null;
          if (!worker) {
            this.workerCreationFailed = true;
            return null;
          }
          if (epoch !== this.poolEpoch) {
            try {
              worker.terminate();
            } catch {
              // Ignore teardown races.
            }
            return null;
          }
          worker.onmessage = (event) => {
            this.handleWorkerMessage(event.data);
          };
          worker.onerror = () => {
            this.handleWorkerError(slotIndex);
          };
          slot.worker = worker;
          return worker;
        },
        () => {
          slot.creating = null;
          this.workerCreationFailed = true;
          return null;
        },
      );

    return slot.creating;
  }

  private handleWorkerMessage(response: HighlightWorkerResponse): void {
    const entry = this.pending.get(response.id);
    if (!entry) return;
    this.pending.delete(response.id);
    entry.resolve(response);
    if (this.consumerCount === 0 && this.pending.size === 0) {
      this.scheduleIdleTeardown();
    }
  }

  private handleWorkerError(slotIndex: number): void {
    const slot = this.slots[slotIndex];
    if (slot?.worker) {
      slot.worker.onmessage = null;
      slot.worker.onerror = null;
      try {
        slot.worker.terminate();
      } catch {
        // Ignore termination errors on a broken worker.
      }
      slot.worker = null;
    }
    for (const [id, entry] of [...this.pending.entries()]) {
      if (entry.workerIndex === slotIndex) {
        this.pending.delete(id);
        entry.resolve(null);
      }
    }
    if (this.consumerCount === 0 && this.pending.size === 0) {
      this.scheduleIdleTeardown();
    }
  }

  private async dispatch(request: HighlightWorkerRequest): Promise<HighlightWorkerResponse | null> {
    if (this.cancelled.delete(request.id)) return null;
    this.cancelIdleTimer();
    const slotIndex = this.nextWorkerIndex % this.poolSize;
    this.nextWorkerIndex = (this.nextWorkerIndex + 1) % this.poolSize;

    this.awaitingWorker.add(request.id);
    const worker = await this.ensureWorkerAt(slotIndex);
    this.awaitingWorker.delete(request.id);
    if (!worker || this.cancelled.delete(request.id)) {
      if (this.consumerCount === 0 && this.pending.size === 0) {
        this.scheduleIdleTeardown();
      }
      return null;
    }

    return new Promise<HighlightWorkerResponse | null>((resolve) => {
      this.pending.set(request.id, { workerIndex: slotIndex, resolve });
      try {
        worker.postMessage(request);
      } catch {
        this.pending.delete(request.id);
        if (this.consumerCount === 0 && this.pending.size === 0) {
          this.scheduleIdleTeardown();
        }
        resolve(null);
      }
    });
  }
}

let sharedPool: HighlightWorkerPool | null = null;

export function getHighlightWorkerPool(): HighlightWorkerPool {
  sharedPool ??= new HighlightWorkerPool();
  return sharedPool;
}

/** Test-only helper to swap the singleton worker pool (pass `null` to restore default). */
export function setHighlightWorkerPoolForTests(pool: HighlightWorkerPool | null): void {
  sharedPool?.terminateAll();
  sharedPool = pool;
  setHighlightWorkerPoolOverride(pool);
}
