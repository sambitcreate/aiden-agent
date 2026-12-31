/**
 * Runs read-only SQLite `PRAGMA quick_check(20)` off the main thread in a
 * bounded pool of Node `worker_threads` with per-bot timeouts.
 *
 * Resolves the bundled `sqlite-preflight-worker.js` in Electron dev, packaged
 * ASAR, and CLI builds, or `sqlite-preflight-worker.ts` directly under `tsx`.
 */
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";
import { getActiveCompileCacheDir, withCompileCacheEnv } from "../../compile-cache.js";

export const BOT_SQLITE_PREFLIGHT_TIMEOUT_MS = 5_000;
export const BOT_SQLITE_PREFLIGHT_CONCURRENCY = 4;
export const BOT_SQLITE_QUICK_CHECK_MAX_ERRORS = 20;
/**
 * How long a finished check waits for `worker.terminate()` before it releases
 * its concurrency slot and resolves anyway. `terminate()` cannot preempt a
 * synchronous native call (such as SQLite reading a wedged file), so waiting
 * for it would let a hung scan hold the shared pool for the process lifetime.
 */
export const BOT_SQLITE_PREFLIGHT_TERMINATE_GRACE_MS = 250;

export type SqlitePreflightResult =
  | { ok: true }
  | { ok: false; kind: "corrupt"; reason: string; errcode?: number }
  | { ok: false; kind: "error"; error: Error; code?: string; errcode?: number };

export interface SqlitePreflightOptions {
  /** Per-bot worker deadline in milliseconds. */
  timeoutMs?: number;
  /** SQLite busy timeout passed to the read-only worker connection. */
  busyTimeoutMs?: number;
  /** Maximum errors reported by `PRAGMA quick_check(N)`. Defaults to 20. */
  maxErrors?: number;
  /** Maximum concurrent preflight workers. Defaults to 4. */
  maxConcurrency?: number;
  signal?: AbortSignal;
  /** Explicit worker URL override (primarily for tests). */
  workerUrl?: URL;
  /** Explicit execArgv override (primarily for tests). */
  execArgv?: string[];
}

type WorkerWireMessage =
  | { ok: true }
  | { ok: false; kind: "corrupt"; reason?: unknown; errcode?: unknown }
  | { ok: false; kind: "error"; message?: unknown; code?: unknown; errcode?: unknown };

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
  for (let index = 0; index < execArgv.length; index++) {
    const arg = execArgv[index]!;
    if (VALUE_FLAGS_UNSAFE_FOR_WORKER.has(arg)) {
      index++;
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

export function resolveSqlitePreflightWorkerUrl(explicitUrl?: URL): {
  url: URL;
  fromSource: boolean;
} {
  if (explicitUrl !== undefined) {
    return { url: explicitUrl, fromSource: explicitUrl.pathname.endsWith(".ts") };
  }
  if (import.meta.url.endsWith(".ts")) {
    return {
      url: new URL("./sqlite-preflight-worker.ts", import.meta.url),
      fromSource: true,
    };
  }
  const sibling = new URL("./sqlite-preflight-worker.js", import.meta.url);
  const candidates = [
    sibling,
    // Bundled CLI split chunks live in `dist/app/chunks/`, one level below `dist/app/`.
    new URL("../sqlite-preflight-worker.js", import.meta.url),
    // CLI test-only entry (`dist/parity-test-api.js`) lives one level above `dist/app/`.
    new URL("./app/sqlite-preflight-worker.js", import.meta.url),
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

class BoundedSemaphore {
  private active = 0;
  private readonly waiting: Array<() => void> = [];

  acquire(limit: number, signal?: AbortSignal): Promise<() => void> {
    const cap = Math.max(1, Math.trunc(limit));
    return new Promise((resolve, reject) => {
      const release = () => {
        this.active--;
        this.waiting.shift()?.();
      };
      const start = () => {
        signal?.removeEventListener("abort", abort);
        this.active++;
        resolve(release);
      };
      const abort = () => {
        const index = this.waiting.indexOf(start);
        if (index >= 0) this.waiting.splice(index, 1);
        reject(new DOMException("SQLite preflight check was cancelled.", "AbortError"));
      };
      if (signal?.aborted) {
        abort();
        return;
      }
      if (this.active < cap) {
        start();
        return;
      }
      this.waiting.push(start);
      signal?.addEventListener("abort", abort, { once: true });
    });
  }
}

const workerPool = new BoundedSemaphore();

function createSqliteError(message: string, code?: string, errcode?: number): Error {
  const error = new Error(message) as Error & { code?: string; errcode?: number };
  if (code !== undefined) error.code = code;
  if (errcode !== undefined) error.errcode = errcode;
  return error;
}

function executePreflightWorker(
  dbPath: string,
  options: SqlitePreflightOptions,
): Promise<SqlitePreflightResult> {
  const timeoutMs = options.timeoutMs ?? BOT_SQLITE_PREFLIGHT_TIMEOUT_MS;
  const maxErrors = options.maxErrors ?? BOT_SQLITE_QUICK_CHECK_MAX_ERRORS;
  const busyTimeoutMs = options.busyTimeoutMs ?? Math.min(2_000, Math.max(0, timeoutMs));

  return new Promise((resolve) => {
    const { url, fromSource } = resolveSqlitePreflightWorkerUrl(options.workerUrl);
    const execArgv = options.execArgv ?? (fromSource ? withTsx(process.execArgv) : []);

    let worker: Worker;
    try {
      const compileCacheDir = getActiveCompileCacheDir();
      worker = new Worker(url, {
        workerData: { dbPath, maxErrors, busyTimeoutMs },
        resourceLimits: { maxOldGenerationSizeMb: 64 },
        execArgv,
        ...(compileCacheDir ? { env: withCompileCacheEnv(process.env, compileCacheDir) } : {}),
      });
    } catch (error) {
      resolve({
        ok: false,
        kind: "error",
        error: error instanceof Error ? error : new Error(String(error)),
      });
      return;
    }

    let settled = false;
    const finish = (result: SqlitePreflightResult) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      options.signal?.removeEventListener("abort", onAbort);
      // Detach every listener and bound the wait for termination so a worker
      // wedged in an uninterruptible native call can never keep callbacks or
      // the concurrency slot alive.
      worker.removeAllListeners("message");
      worker.removeAllListeners("error");
      worker.removeAllListeners("exit");
      worker.on("error", () => undefined);
      const terminatingWorker = worker;
      const terminated = terminatingWorker.terminate().then(
        () => undefined,
        () => undefined,
      );
      let graceTimer: ReturnType<typeof setTimeout> | undefined;
      const grace = new Promise<void>((resolveGrace) => {
        graceTimer = setTimeout(resolveGrace, BOT_SQLITE_PREFLIGHT_TERMINATE_GRACE_MS);
        graceTimer.unref?.();
      });
      void Promise.race([terminated, grace]).then(() => {
        if (graceTimer !== undefined) clearTimeout(graceTimer);
        if (terminatingWorker.threadId !== -1) {
          // Termination is still pending; unref the wedged thread so it cannot
          // hold the process open either.
          try {
            terminatingWorker.unref();
          } catch {
            // The worker may have exited between the check and `unref()`.
          }
        }
        resolve(result);
      });
    };

    const onAbort = () => {
      finish({
        ok: false,
        kind: "error",
        error: new DOMException("SQLite preflight check was cancelled.", "AbortError"),
      });
    };

    const timer = setTimeout(() => {
      finish({
        ok: false,
        kind: "error",
        error: new Error(`SQLite preflight check timed out after ${timeoutMs} ms`),
      });
    }, timeoutMs);
    timer.unref?.();

    options.signal?.addEventListener("abort", onAbort, { once: true });
    if (options.signal?.aborted) {
      onAbort();
      return;
    }

    worker.once("message", (raw: unknown) => {
      const message = raw as WorkerWireMessage | null;
      if (message && message.ok === true) {
        finish({ ok: true });
        return;
      }
      if (message && message.ok === false && message.kind === "corrupt") {
        const reason =
          typeof message.reason === "string" && message.reason.length > 0
            ? message.reason
            : "PRAGMA quick_check failed";
        const errcode = typeof message.errcode === "number" ? message.errcode : undefined;
        finish({
          ok: false,
          kind: "corrupt",
          reason,
          ...(errcode === undefined ? {} : { errcode }),
        });
        return;
      }
      const text =
        message && message.ok === false && typeof message.message === "string" && message.message
          ? message.message
          : "SQLite preflight worker returned an invalid response.";
      const code =
        message && message.ok === false && typeof message.code === "string"
          ? message.code
          : undefined;
      const errcode =
        message && message.ok === false && typeof message.errcode === "number"
          ? message.errcode
          : undefined;
      finish({
        ok: false,
        kind: "error",
        error: createSqliteError(text, code, errcode),
        ...(code === undefined ? {} : { code }),
        ...(errcode === undefined ? {} : { errcode }),
      });
    });

    worker.once("error", (error: unknown) => {
      finish({
        ok: false,
        kind: "error",
        error: error instanceof Error ? error : new Error(String(error)),
      });
    });

    worker.once("exit", (exitCode: number) => {
      if (!settled) {
        finish({
          ok: false,
          kind: "error",
          error: new Error(`SQLite preflight worker exited unexpectedly (code ${exitCode})`),
        });
      }
    });
  });
}

export async function runSqlitePreflightCheck(
  dbPath: string,
  options: SqlitePreflightOptions = {},
): Promise<SqlitePreflightResult> {
  const maxConcurrency = options.maxConcurrency ?? BOT_SQLITE_PREFLIGHT_CONCURRENCY;
  let release: (() => void) | undefined;
  try {
    release = await workerPool.acquire(maxConcurrency, options.signal);
  } catch (error) {
    return {
      ok: false,
      kind: "error",
      error: error instanceof Error ? error : new Error(String(error)),
    };
  }
  try {
    if (options.signal?.aborted) {
      return {
        ok: false,
        kind: "error",
        error: new DOMException("SQLite preflight check was cancelled.", "AbortError"),
      };
    }
    return await executePreflightWorker(dbPath, options);
  } catch (error) {
    return {
      ok: false,
      kind: "error",
      error: error instanceof Error ? error : new Error(String(error)),
    };
  } finally {
    release();
  }
}

export async function runWithBoundedConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  if (items.length === 0) return [];
  const cap = Math.max(1, Math.min(Math.trunc(concurrency), items.length));
  const results = new Array<R>(items.length);
  let nextIndex = 0;
  const runLane = async () => {
    while (nextIndex < items.length) {
      const current = nextIndex++;
      results[current] = await worker(items[current]!);
    }
  };
  await Promise.all(Array.from({ length: cap }, () => runLane()));
  return results;
}
