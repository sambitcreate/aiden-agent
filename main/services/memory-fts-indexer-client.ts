/**
 * Manages the off-thread SQLite FTS5 indexer worker for `MemoryStore`.
 *
 * Resolves the bundled `memory-fts-indexer-worker.js` in Electron dev,
 * packaged ASAR, and CLI builds, or `memory-fts-indexer-worker.ts` directly
 * under `tsx`.
 */
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

export const MEMORY_FTS_INDEXER_BUSY_TIMEOUT_MS = 5_000;
export const MEMORY_FTS_INDEXER_BATCH_LIMIT = 64;
export const MEMORY_FTS_INDEXER_BATCH_TIME_BUDGET_MS = 4;
export const MEMORY_FTS_INDEXER_TERMINATE_GRACE_MS = 250;
export const MEMORY_FTS_INDEXER_CLOSE_DRAIN_TIMEOUT_MS = 1_500;

export interface MemoryFtsIndexerOptions {
  busyTimeoutMs?: number;
  batchLimit?: number;
  batchTimeBudgetMs?: number;
  /** Explicit worker URL override (primarily for tests). */
  workerUrl?: URL;
  /** Explicit execArgv override (primarily for tests). */
  execArgv?: string[];
}

type WorkerReply =
  | { type: "drained"; requestId?: unknown; remaining?: unknown }
  | { type: "stopped"; requestId?: unknown }
  | { type: "error"; message?: unknown };

const isTsxImport = (value: string | undefined): boolean =>
  value === "tsx" ||
  (value !== undefined && /[\\/]tsx[\\/]dist[\\/](loader|esm\/index)\.m?js$/.test(value));

const VALUE_FLAGS_UNSAFE_FOR_WORKER = new Set([
  "-e",
  "--eval",
  "-p",
  "--print",
  "--input-type",
  "--test-name-pattern",
  "--test-reporter",
  "--test-reporter-destination",
  "--test-shard",
  "--test-concurrency",
  "--test-timeout",
]);

const STANDALONE_FLAGS_UNSAFE_FOR_WORKER = new Set(["-c", "--check", "--test", "--watch"]);

const isUnsafeWorkerFlagWithValue = (arg: string): boolean =>
  arg.startsWith("--eval=") ||
  arg.startsWith("--print=") ||
  arg.startsWith("--input-type=") ||
  arg.startsWith("--test-");

/** Strip eval/print/input-type/test flags that Node rejects or misapplies on a file-based Worker. */
function sanitizeExecArgvForWorker(execArgv: readonly string[]): string[] {
  const sanitized: string[] = [];
  for (let index = 0; index < execArgv.length; index += 1) {
    const arg = execArgv[index]!;
    if (VALUE_FLAGS_UNSAFE_FOR_WORKER.has(arg)) {
      index += 1;
      continue;
    }
    if (STANDALONE_FLAGS_UNSAFE_FOR_WORKER.has(arg) || isUnsafeWorkerFlagWithValue(arg)) {
      continue;
    }
    sanitized.push(arg);
  }
  return sanitized;
}

/** Preserve parent preloads while adding `--import tsx` only when missing. */
function withTsx(execArgv: readonly string[]): string[] {
  const cleaned = sanitizeExecArgvForWorker(execArgv);
  const present = cleaned.some(
    (arg, index) =>
      (arg === "--import" && isTsxImport(cleaned[index + 1])) ||
      (arg.startsWith("--import=") && isTsxImport(arg.slice("--import=".length))),
  );
  return present ? cleaned : [...cleaned, "--import", "tsx"];
}

export function resolveMemoryFtsIndexerWorkerUrl(explicitUrl?: URL): {
  url: URL;
  fromSource: boolean;
} {
  if (explicitUrl !== undefined) {
    return { url: explicitUrl, fromSource: explicitUrl.pathname.endsWith(".ts") };
  }
  if (import.meta.url.endsWith(".ts")) {
    return {
      url: new URL("./memory-fts-indexer-worker.ts", import.meta.url),
      fromSource: true,
    };
  }
  const sibling = new URL("./memory-fts-indexer-worker.js", import.meta.url);
  const candidates = [
    sibling,
    // Bundled CLI split chunks live in `dist/app/chunks/`, one level below `dist/app/`.
    new URL("../memory-fts-indexer-worker.js", import.meta.url),
    // CLI test-only entry (`dist/parity-test-api.js`) lives one level above `dist/app/`.
    new URL("./app/memory-fts-indexer-worker.js", import.meta.url),
  ];
  try {
    for (const candidate of candidates) {
      if (existsSync(fileURLToPath(candidate))) {
        return { url: candidate, fromSource: false };
      }
    }
  } catch {
    // Fall back to sibling URL if `fileURLToPath` is unavailable.
  }
  return { url: sibling, fromSource: false };
}

export class MemoryFtsIndexerClient {
  private worker?: Worker;
  private closed = false;
  private nextRequestId = 1;
  private readonly drainWaiters = new Map<number, (drained: boolean) => void>();
  private stopWaiter?: { requestId: number; resolve: () => void };

  constructor(
    private readonly dbPath: string,
    private readonly options: MemoryFtsIndexerOptions = {},
  ) {}

  private ensureWorker(): Worker | undefined {
    if (this.closed) return undefined;
    if (this.worker) return this.worker;
    const { url, fromSource } = resolveMemoryFtsIndexerWorkerUrl(this.options.workerUrl);
    const execArgv = this.options.execArgv ?? (fromSource ? withTsx(process.execArgv) : []);
    let worker: Worker;
    try {
      worker = new Worker(url, {
        workerData: {
          dbPath: this.dbPath,
          busyTimeoutMs: this.options.busyTimeoutMs ?? MEMORY_FTS_INDEXER_BUSY_TIMEOUT_MS,
          batchLimit: this.options.batchLimit ?? MEMORY_FTS_INDEXER_BATCH_LIMIT,
          batchTimeBudgetMs:
            this.options.batchTimeBudgetMs ?? MEMORY_FTS_INDEXER_BATCH_TIME_BUDGET_MS,
        },
        resourceLimits: { maxOldGenerationSizeMb: 64 },
        execArgv,
      });
    } catch {
      return undefined;
    }
    worker.unref();
    this.worker = worker;

    const handleDisconnect = () => {
      if (this.worker === worker) {
        this.worker = undefined;
      }
      for (const resolve of this.drainWaiters.values()) {
        resolve(false);
      }
      this.drainWaiters.clear();
      if (this.stopWaiter) {
        const waiter = this.stopWaiter;
        this.stopWaiter = undefined;
        waiter.resolve();
      }
    };

    worker.on("message", (raw: unknown) => {
      if (raw === null || typeof raw !== "object") return;
      const message = raw as WorkerReply;
      if (message.type === "drained" && typeof message.requestId === "number") {
        const waiter = this.drainWaiters.get(message.requestId);
        if (waiter) {
          this.drainWaiters.delete(message.requestId);
          waiter(message.remaining === 0);
        }
        return;
      }
      if (
        message.type === "stopped" &&
        typeof message.requestId === "number" &&
        this.stopWaiter?.requestId === message.requestId
      ) {
        const waiter = this.stopWaiter;
        this.stopWaiter = undefined;
        waiter.resolve();
      }
    });

    worker.on("error", () => {
      handleDisconnect();
    });

    worker.on("exit", () => {
      handleDisconnect();
    });

    return worker;
  }

  /** Wake the background worker to drain pending queue rows. */
  nudge(): void {
    const worker = this.ensureWorker();
    if (!worker) return;
    try {
      worker.postMessage({ type: "nudge" });
    } catch {
      // Worker may be exiting; the next nudge/drain will respawn if not closed.
    }
  }

  /**
   * Wait up to `timeoutMs` for the worker to drain all queued FTS5 updates.
   * Resolves `true` if the queue is empty, or `false` on timeout/disconnect.
   */
  drain(timeoutMs: number): Promise<boolean> {
    if (this.closed) return Promise.resolve(false);
    const boundedTimeout = Math.max(0, Math.trunc(timeoutMs));
    const worker = this.ensureWorker();
    if (!worker) return Promise.resolve(false);
    const requestId = this.nextRequestId++;
    return new Promise<boolean>((resolve) => {
      let settled = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const finish = (drained: boolean) => {
        if (settled) return;
        settled = true;
        if (timer !== undefined) clearTimeout(timer);
        this.drainWaiters.delete(requestId);
        resolve(drained);
      };
      this.drainWaiters.set(requestId, finish);
      if (boundedTimeout > 0) {
        timer = setTimeout(() => finish(false), boundedTimeout);
        timer.unref?.();
      } else {
        finish(false);
        return;
      }
      try {
        worker.postMessage({ type: "drain", requestId });
      } catch {
        finish(false);
      }
    });
  }

  /**
   * Gracefully drain pending index work (bounded by `drainTimeoutMs`), close
   * the worker's SQLite connection, and terminate the thread with a bounded
   * grace period so shutdown can never hang.
   */
  async close(options: { drainTimeoutMs?: number } = {}): Promise<void> {
    this.closed = true;
    const worker = this.worker;
    if (!worker) {
      for (const resolve of this.drainWaiters.values()) {
        resolve(false);
      }
      this.drainWaiters.clear();
      return;
    }

    const drainTimeoutMs = Math.max(
      0,
      Math.trunc(options.drainTimeoutMs ?? MEMORY_FTS_INDEXER_CLOSE_DRAIN_TIMEOUT_MS),
    );
    const requestId = this.nextRequestId++;

    const stopped = new Promise<void>((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (this.stopWaiter?.requestId === requestId) {
          this.stopWaiter = undefined;
        }
        resolve();
      };
      this.stopWaiter = { requestId, resolve: finish };
      const timer = setTimeout(finish, drainTimeoutMs + MEMORY_FTS_INDEXER_TERMINATE_GRACE_MS);
      timer.unref?.();
      try {
        worker.postMessage({ type: "stop", requestId, drainTimeoutMs });
      } catch {
        finish();
      }
    });

    await stopped;

    this.worker = undefined;
    for (const resolve of this.drainWaiters.values()) {
      resolve(false);
    }
    this.drainWaiters.clear();

    if (worker.threadId === -1) return;

    worker.removeAllListeners("message");
    worker.removeAllListeners("error");
    worker.removeAllListeners("exit");
    worker.on("error", () => undefined);

    const terminated = worker.terminate().then(
      () => undefined,
      () => undefined,
    );
    let graceTimer: ReturnType<typeof setTimeout> | undefined;
    const grace = new Promise<void>((resolveGrace) => {
      graceTimer = setTimeout(resolveGrace, MEMORY_FTS_INDEXER_TERMINATE_GRACE_MS);
      graceTimer.unref?.();
    });
    await Promise.race([terminated, grace]);
    if (graceTimer !== undefined) clearTimeout(graceTimer);
    if (worker.threadId !== -1) {
      try {
        worker.unref();
      } catch {
        // Worker may have exited between the check and unref().
      }
    }
  }
}
