/**
 * Off-thread SQLite FTS5 indexer worker for `memory_documents_fts`.
 *
 * Runs as a standalone Node `worker_threads` module (bundled into
 * `build/main/memory-fts-indexer-worker.js` for Electron/ASAR and
 * `dist/app/memory-fts-indexer-worker.js` for CLI, or loaded directly from
 * `.ts` under `tsx`). Opens its own `DatabaseSync` connection with
 * `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, and
 * `PRAGMA busy_timeout = 5000`, draining `memory_documents_fts_queue` in
 * bounded batches (up to 64 rows or a 4 ms slice per transaction) with
 * busy-retry backoff so indexing never stalls the Electron main thread or
 * starves concurrent CLI writes.
 *
 * Imports only Node built-ins so it has no external runtime dependencies.
 */
import { performance } from "node:perf_hooks";
import { DatabaseSync, type StatementSync } from "node:sqlite";
import { parentPort, workerData } from "node:worker_threads";

const DEFAULT_BUSY_TIMEOUT_MS = 5_000;
const DEFAULT_BATCH_LIMIT = 64;
const DEFAULT_BATCH_TIME_BUDGET_MS = 4;
const BACKGROUND_BATCH_YIELD_MS = 2;
const BUSY_BACKOFF_STEPS_MS = [50, 100, 250, 500, 1_000] as const;

interface IndexerWorkerData {
  dbPath: string;
  busyTimeoutMs?: number;
  batchLimit?: number;
  batchTimeBudgetMs?: number;
}

type ParentMessage =
  | { type: "nudge" }
  | { type: "drain"; requestId: number }
  | { type: "stop"; requestId: number; drainTimeoutMs?: number };

type WorkerReply =
  | { type: "drained"; requestId: number; remaining: number }
  | { type: "stopped"; requestId: number }
  | { type: "error"; message: string };

interface QueueRow {
  seq: number;
  op: "insert" | "delete";
  doc_rowid: number;
  normalized_text: string;
}

function isBusyError(error: unknown): boolean {
  if (error === null || typeof error !== "object") return false;
  const candidate = error as { errcode?: unknown; code?: unknown; message?: unknown };
  const errcode = typeof candidate.errcode === "number" ? candidate.errcode : undefined;
  // SQLITE_BUSY (5), SQLITE_LOCKED (6), and their extended codes (low byte 5 or 6).
  if (errcode !== undefined && ((errcode & 0xff) === 5 || (errcode & 0xff) === 6)) {
    return true;
  }
  const message = typeof candidate.message === "string" ? candidate.message : "";
  return /database is locked|database table is locked|sqlite_busy|sqlite_locked/iu.test(message);
}

function isMissingQueueTableError(error: unknown): boolean {
  if (error === null || typeof error !== "object") return false;
  const message =
    typeof (error as { message?: unknown }).message === "string"
      ? (error as { message: string }).message
      : "";
  return /no such table:\s*memory_documents_fts_queue/iu.test(message);
}

function positiveIntOrDefault(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isInteger(value) && value > 0 ? value : fallback;
}

function nonNegativeIntOrDefault(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.trunc(value)
    : fallback;
}

const config = workerData as IndexerWorkerData | undefined;
const port = parentPort;

if (!config || typeof config.dbPath !== "string" || config.dbPath.length === 0 || !port) {
  port?.postMessage({
    type: "error",
    message: "Missing dbPath for memory FTS5 indexer worker.",
  } satisfies WorkerReply);
  port?.close();
} else {
  const dbPath = config.dbPath;
  const busyTimeoutMs = nonNegativeIntOrDefault(config.busyTimeoutMs, DEFAULT_BUSY_TIMEOUT_MS);
  const batchLimit = positiveIntOrDefault(config.batchLimit, DEFAULT_BATCH_LIMIT);
  const batchTimeBudgetMs = positiveIntOrDefault(
    config.batchTimeBudgetMs,
    DEFAULT_BATCH_TIME_BUDGET_MS,
  );

  let database: DatabaseSync | undefined;
  let stmtHasPending: StatementSync | undefined;
  let stmtSelectBatch: StatementSync | undefined;
  let stmtInsertFts: StatementSync | undefined;
  let stmtDeleteFts: StatementSync | undefined;
  let stmtDeleteQueueUpTo: StatementSync | undefined;

  let stopping = false;
  let running = false;
  let busyAttempts = 0;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let yieldHandle: ReturnType<typeof setImmediate> | undefined;
  const pendingDrains: Array<{ requestId: number }> = [];

  const closeDatabase = () => {
    stmtHasPending = undefined;
    stmtSelectBatch = undefined;
    stmtInsertFts = undefined;
    stmtDeleteFts = undefined;
    stmtDeleteQueueUpTo = undefined;
    if (!database) return;
    const handle = database;
    database = undefined;
    try {
      handle.close();
    } catch {
      // Closing a handle during shutdown must not throw an uncaught error.
    }
  };

  const ensureDatabase = (): DatabaseSync => {
    if (database) return database;
    const handle = new DatabaseSync(dbPath);
    try {
      handle.exec(`PRAGMA busy_timeout = ${busyTimeoutMs};`);
      handle.exec("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;");
      stmtHasPending = handle.prepare(
        "SELECT 1 AS has_pending FROM memory_documents_fts_queue LIMIT 1",
      );
      stmtSelectBatch = handle.prepare(
        "SELECT seq, op, doc_rowid, normalized_text FROM memory_documents_fts_queue ORDER BY seq ASC LIMIT ?",
      );
      stmtInsertFts = handle.prepare(
        "INSERT INTO memory_documents_fts(rowid, normalized_text) VALUES (?, ?)",
      );
      stmtDeleteFts = handle.prepare(
        "INSERT INTO memory_documents_fts(memory_documents_fts, rowid, normalized_text) VALUES ('delete', ?, ?)",
      );
      stmtDeleteQueueUpTo = handle.prepare("DELETE FROM memory_documents_fts_queue WHERE seq <= ?");
      database = handle;
      return handle;
    } catch (error) {
      try {
        handle.close();
      } catch {
        // Ignore secondary close error.
      }
      throw error;
    }
  };

  const hasPendingRows = (): boolean => {
    ensureDatabase();
    return stmtHasPending!.get() !== undefined;
  };

  const drainOneBatch = (): { processed: number; hasMore: boolean } => {
    const db = ensureDatabase();
    if (stmtHasPending!.get() === undefined) {
      return { processed: 0, hasMore: false };
    }
    db.exec("BEGIN IMMEDIATE");
    let processed = 0;
    let hasMore = false;
    try {
      const rows = stmtSelectBatch!.all(batchLimit) as unknown as QueueRow[];
      if (rows.length === 0) {
        db.exec("COMMIT");
        return { processed: 0, hasMore: false };
      }
      const batchStart = performance.now();
      let lastSeq = rows[0]!.seq;
      for (let index = 0; index < rows.length; index += 1) {
        const row = rows[index]!;
        if (row.op === "delete") {
          stmtDeleteFts!.run(row.doc_rowid, row.normalized_text);
        } else {
          stmtInsertFts!.run(row.doc_rowid, row.normalized_text);
        }
        lastSeq = row.seq;
        processed += 1;
        if (index + 1 < rows.length && performance.now() - batchStart >= batchTimeBudgetMs) {
          hasMore = true;
          break;
        }
      }
      stmtDeleteQueueUpTo!.run(lastSeq);
      db.exec("COMMIT");
      if (!hasMore && rows.length === batchLimit) {
        hasMore = stmtHasPending!.get() !== undefined;
      }
      return { processed, hasMore };
    } catch (error) {
      try {
        db.exec("ROLLBACK");
      } catch {
        // SQLite may have already rolled back on error.
      }
      throw error;
    }
  };

  const flushDrainWaiters = (remaining: number) => {
    while (pendingDrains.length > 0) {
      const waiter = pendingDrains.shift()!;
      port.postMessage({
        type: "drained",
        requestId: waiter.requestId,
        remaining,
      } satisfies WorkerReply);
    }
  };

  const clearScheduledWork = () => {
    if (retryTimer !== undefined) {
      clearTimeout(retryTimer);
      retryTimer = undefined;
    }
    if (yieldHandle !== undefined) {
      clearImmediate(yieldHandle);
      yieldHandle = undefined;
    }
  };

  const scheduleStep = (delayMs = 0) => {
    if (stopping || running) return;
    if (delayMs === 0) {
      if (retryTimer !== undefined) {
        clearTimeout(retryTimer);
        retryTimer = undefined;
      }
      if (yieldHandle !== undefined) return;
      yieldHandle = setImmediate(() => {
        yieldHandle = undefined;
        runStep();
      });
      return;
    }
    if (yieldHandle !== undefined || retryTimer !== undefined) return;
    retryTimer = setTimeout(() => {
      retryTimer = undefined;
      runStep();
    }, delayMs);
  };

  const scheduleBusyRetry = () => {
    if (stopping || retryTimer !== undefined) return;
    const stepIndex = Math.min(busyAttempts, BUSY_BACKOFF_STEPS_MS.length - 1);
    const delayMs = BUSY_BACKOFF_STEPS_MS[stepIndex]!;
    busyAttempts += 1;
    retryTimer = setTimeout(() => {
      retryTimer = undefined;
      runStep();
    }, delayMs);
  };

  const runStep = () => {
    if (stopping || running) return;
    running = true;
    try {
      const { hasMore } = drainOneBatch();
      busyAttempts = 0;
      if (hasMore) {
        running = false;
        scheduleStep(pendingDrains.length > 0 ? 0 : BACKGROUND_BATCH_YIELD_MS);
        return;
      }
      flushDrainWaiters(0);
    } catch (error) {
      if (isBusyError(error)) {
        running = false;
        scheduleBusyRetry();
        return;
      }
      if (isMissingQueueTableError(error)) {
        flushDrainWaiters(0);
      } else {
        port.postMessage({
          type: "error",
          message: error instanceof Error ? error.message : String(error),
        } satisfies WorkerReply);
        flushDrainWaiters(1);
      }
    } finally {
      running = false;
    }
  };

  const stopWorker = (requestId: number, drainTimeoutMs: number) => {
    stopping = true;
    clearScheduledWork();
    if (drainTimeoutMs > 0) {
      const deadline = performance.now() + drainTimeoutMs;
      while (performance.now() < deadline) {
        try {
          const { hasMore } = drainOneBatch();
          if (!hasMore) break;
        } catch (error) {
          if (isBusyError(error) || isMissingQueueTableError(error)) break;
          break;
        }
      }
    }
    let remaining = 0;
    try {
      remaining = hasPendingRows() ? 1 : 0;
    } catch {
      remaining = 0;
    }
    flushDrainWaiters(remaining);
    closeDatabase();
    port.postMessage({ type: "stopped", requestId } satisfies WorkerReply);
    port.close();
  };

  port.on("message", (raw: unknown) => {
    if (stopping || raw === null || typeof raw !== "object") return;
    const message = raw as ParentMessage;
    if (message.type === "nudge") {
      scheduleStep();
      return;
    }
    if (message.type === "drain") {
      pendingDrains.push({ requestId: message.requestId });
      scheduleStep();
      return;
    }
    if (message.type === "stop") {
      const drainTimeoutMs = nonNegativeIntOrDefault(message.drainTimeoutMs, 0);
      stopWorker(message.requestId, drainTimeoutMs);
    }
  });

  // Resume any pending rows left in the queue after an unclean exit.
  scheduleStep();
}
