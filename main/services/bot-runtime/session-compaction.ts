import { existsSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { reclaimSqlitePages } from "../sqlite-reclamation.js";

export const DEFAULT_COMPACTION_BATCH_SIZE = 100;
export const DEFAULT_COMPACTION_MAX_BATCHES = 20;
export const DEFAULT_COMPACTION_MIN_REST_MS = 25;
export const DEFAULT_COMPACTION_MAX_REST_MS = 2_000;
export const DEFAULT_COMPACTION_REST_MULTIPLIER = 3;
export const DEFAULT_RETAIN_TERMINAL_TASKS = 50;

export interface SessionCompactionBatchOptions {
  /** Maximum rows deleted in a single transaction batch. */
  batchSize?: number;
  /** Number of most recent terminal tasks to retain per conversation. */
  retainTerminalTasks?: number;
  now?: () => number;
}

export interface SessionCompactionBatchResult {
  deletedRevisions: number;
  deletedTasks: number;
  rowsAffected: number;
  durationMs: number;
  hasMore: boolean;
  skippedReason?: "missing_tables" | "active_tasks" | "active_submissions";
}

export interface SessionCompactionRunOptions extends SessionCompactionBatchOptions {
  /** Maximum number of batches per idle pass. */
  maxBatches?: number;
  /** Minimum adaptive rest pause between batches in milliseconds. */
  minRestMs?: number;
  /** Maximum adaptive rest pause between batches in milliseconds. */
  maxRestMs?: number;
  /** Multiplier applied to batch duration to compute adaptive rest pause. */
  restMultiplier?: number;
  /** Abort signal cancelled immediately if the bot wakes up or shuts down. */
  signal?: AbortSignal;
  /** Injectable sleep helper for deterministic testing. */
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
}

export interface SessionCompactionRunResult {
  batchesRun: number;
  deletedRevisions: number;
  deletedTasks: number;
  totalRowsAffected: number;
  restPausesMs: number[];
  reclaimed: boolean;
  aborted: boolean;
  skippedReason?: "missing_file" | "missing_tables" | "active_tasks" | "active_submissions";
}

function defaultSleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0 || signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    timer.unref?.();
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

function hasRequiredPiDurableTables(db: DatabaseSync): boolean {
  const rows = db
    .prepare(
      `SELECT name FROM sqlite_master
       WHERE type = 'table'
         AND name IN ('documents', 'document_revisions', 'tasks', 'submissions', 'conversations')`,
    )
    .all() as Array<{ name: string }>;
  return rows.length === 5;
}

/**
 * Returns `true` only when `session.sqlite` has no active Pi Durable tasks
 * (`status != 'terminal'`) and no unfinished submissions (`status IN ('queued', 'placed')`).
 */
export function isSessionIdleForMaintenance(db: DatabaseSync): {
  idle: boolean;
  reason?: "missing_tables" | "active_tasks" | "active_submissions";
} {
  if (!hasRequiredPiDurableTables(db)) {
    return { idle: false, reason: "missing_tables" };
  }
  const activeTask = db.prepare("SELECT 1 FROM tasks WHERE status != 'terminal' LIMIT 1").get();
  if (activeTask) {
    return { idle: false, reason: "active_tasks" };
  }
  const activeSubmission = db
    .prepare("SELECT 1 FROM submissions WHERE status IN ('queued', 'placed') LIMIT 1")
    .get();
  if (activeSubmission) {
    return { idle: false, reason: "active_submissions" };
  }
  return { idle: true };
}

/**
 * Executes a single bounded compaction batch against `session.sqlite`.
 *
 * Only deletes rows that are provably superseded and never needed by active Pi Durable
 * tasks or uncommitted checkpoints:
 * 1. Superseded `document_revisions` rows (`seq < latest base seq`) for current-only
 *    (`scope_kind != 'conversation'` or `json_extract(record, '$.history') = 'latest'`)
 *    or retired (`retired_at IS NOT NULL`) documents.
 * 2. Old `terminal` task rows beyond `retainTerminalTasks` per conversation that are not
 *    referenced by `conversations.owner_task_id` or any task-scoped document.
 */
export function compactSessionBatch(
  db: DatabaseSync,
  options: SessionCompactionBatchOptions = {},
): SessionCompactionBatchResult {
  const batchSize = Math.max(1, options.batchSize ?? DEFAULT_COMPACTION_BATCH_SIZE);
  const retainTerminalTasks = Math.max(
    0,
    options.retainTerminalTasks ?? DEFAULT_RETAIN_TERMINAL_TASKS,
  );
  const now = options.now ?? Date.now;
  const startedAt = now();

  const idleCheck = isSessionIdleForMaintenance(db);
  if (!idleCheck.idle) {
    return {
      deletedRevisions: 0,
      deletedTasks: 0,
      rowsAffected: 0,
      durationMs: Math.max(0, now() - startedAt),
      hasMore: false,
      skippedReason: idleCheck.reason,
    };
  }

  let deletedRevisions = 0;
  let deletedTasks = 0;

  db.exec("BEGIN IMMEDIATE;");
  try {
    // Re-check inside the write transaction so a concurrent writer cannot race us.
    const recheck = isSessionIdleForMaintenance(db);
    if (!recheck.idle) {
      db.exec("ROLLBACK;");
      return {
        deletedRevisions: 0,
        deletedTasks: 0,
        rowsAffected: 0,
        durationMs: Math.max(0, now() - startedAt),
        hasMore: false,
        skippedReason: recheck.reason,
      };
    }

    // 1. Delete up to `batchSize` superseded document_revisions rows.
    const revCandidates = db
      .prepare(
        `SELECT dr.document_id, dr.seq
         FROM document_revisions AS dr
         INNER JOIN documents AS d ON d.id = dr.document_id
         WHERE (
           d.retired_at IS NOT NULL
           OR d.scope_kind != 'conversation'
           OR json_extract(d.record, '$.history') = 'latest'
         )
         AND dr.seq < COALESCE(
           (SELECT MAX(b.seq) FROM document_revisions AS b
            WHERE b.document_id = dr.document_id AND b.kind = 'base'),
           0
         )
         ORDER BY dr.document_id ASC, dr.seq ASC
         LIMIT ?`,
      )
      .all(batchSize) as Array<{ document_id: number; seq: number }>;

    if (revCandidates.length > 0) {
      const deleteRev = db.prepare(
        "DELETE FROM document_revisions WHERE document_id = ? AND seq = ?",
      );
      for (const row of revCandidates) {
        deleteRev.run(row.document_id, row.seq);
        deletedRevisions += 1;
      }
    }

    // 2. If budget remains in this batch, prune old unreferenced terminal tasks beyond retain window.
    const remainingBudget = batchSize - deletedRevisions;
    if (remainingBudget > 0) {
      const taskCandidates = db
        .prepare(
          `SELECT ranked.id
           FROM (
             SELECT
               t.id,
               ROW_NUMBER() OVER (PARTITION BY t.conversation_id ORDER BY t.id DESC) AS rn
             FROM tasks AS t
             WHERE t.status = 'terminal'
           ) AS ranked
           WHERE ranked.rn > ?
             AND NOT EXISTS (
               SELECT 1 FROM conversations AS c WHERE c.owner_task_id = ranked.id
             )
             AND NOT EXISTS (
               SELECT 1 FROM documents AS d
               WHERE d.scope_kind = 'task' AND d.owner_id = ranked.id
             )
           ORDER BY ranked.id ASC
           LIMIT ?`,
        )
        .all(retainTerminalTasks, remainingBudget) as Array<{ id: number }>;

      if (taskCandidates.length > 0) {
        const deleteTask = db.prepare("DELETE FROM tasks WHERE id = ?");
        for (const row of taskCandidates) {
          deleteTask.run(row.id);
          deletedTasks += 1;
        }
      }
    }

    db.exec("COMMIT;");
  } catch (error) {
    try {
      db.exec("ROLLBACK;");
    } catch {
      // Ignore rollback errors if transaction already aborted.
    }
    throw error;
  }

  const rowsAffected = deletedRevisions + deletedTasks;
  return {
    deletedRevisions,
    deletedTasks,
    rowsAffected,
    durationMs: Math.max(0, now() - startedAt),
    hasMore: rowsAffected >= batchSize,
  };
}

export function computeAdaptiveRestMs(
  durationMs: number,
  options: { minRestMs?: number; maxRestMs?: number; restMultiplier?: number } = {},
): number {
  const minRestMs = Math.max(0, options.minRestMs ?? DEFAULT_COMPACTION_MIN_REST_MS);
  const maxRestMs = Math.max(minRestMs, options.maxRestMs ?? DEFAULT_COMPACTION_MAX_REST_MS);
  const multiplier = Math.max(0, options.restMultiplier ?? DEFAULT_COMPACTION_REST_MULTIPLIER);
  return Math.min(maxRestMs, Math.max(minRestMs, Math.round(durationMs * multiplier)));
}

/**
 * Throttled background compaction runner for a bot's `session.sqlite`.
 *
 * Runs up to `maxBatches` bounded batches, releasing the SQLite connection between
 * batches during adaptive rest pauses, yielding immediately if `signal` aborts,
 * and finishing with `reclaimSqlitePages`.
 */
export async function runSessionCompaction(
  sessionPath: string,
  options: SessionCompactionRunOptions = {},
): Promise<SessionCompactionRunResult> {
  const maxBatches = Math.max(1, options.maxBatches ?? DEFAULT_COMPACTION_MAX_BATCHES);
  const sleep = options.sleep ?? defaultSleep;
  const signal = options.signal;

  const summary: SessionCompactionRunResult = {
    batchesRun: 0,
    deletedRevisions: 0,
    deletedTasks: 0,
    totalRowsAffected: 0,
    restPausesMs: [],
    reclaimed: false,
    aborted: false,
  };

  if (signal?.aborted) {
    summary.aborted = true;
    return summary;
  }
  if (!existsSync(sessionPath)) {
    summary.skippedReason = "missing_file";
    return summary;
  }

  for (let batchIndex = 0; batchIndex < maxBatches; batchIndex += 1) {
    if (signal?.aborted) {
      summary.aborted = true;
      break;
    }

    let batchResult: SessionCompactionBatchResult;
    const db = new DatabaseSync(sessionPath);
    try {
      db.exec("PRAGMA busy_timeout=500");
      batchResult = compactSessionBatch(db, options);
    } finally {
      db.close();
    }

    summary.batchesRun += 1;
    summary.deletedRevisions += batchResult.deletedRevisions;
    summary.deletedTasks += batchResult.deletedTasks;
    summary.totalRowsAffected += batchResult.rowsAffected;

    if (batchResult.skippedReason) {
      summary.skippedReason = batchResult.skippedReason;
      break;
    }
    if (batchResult.rowsAffected === 0 || !batchResult.hasMore) {
      break;
    }
    if (batchIndex + 1 < maxBatches) {
      const restMs = computeAdaptiveRestMs(batchResult.durationMs, options);
      summary.restPausesMs.push(restMs);
      await sleep(restMs, signal);
      if (signal?.aborted) {
        summary.aborted = true;
        break;
      }
    }
  }

  if (!summary.aborted && !summary.skippedReason && existsSync(sessionPath)) {
    const db = new DatabaseSync(sessionPath);
    try {
      db.exec("PRAGMA busy_timeout=500");
      reclaimSqlitePages(db);
      summary.reclaimed = true;
    } finally {
      db.close();
    }
  }

  return summary;
}
