import { existsSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { convertSqliteToIncrementalAutoVacuum, reclaimSqlitePages } from "../sqlite-reclamation.js";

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
  /** Inspect candidates without mutating the database. */
  dryRun?: boolean;
  /** Abort signal checked before starting a batch. */
  signal?: AbortSignal;
  now?: () => number;
}

export interface SessionCompactionBatchResult {
  deletedRevisions: number;
  deletedTasks: number;
  rowsAffected: number;
  candidateRevisions: number;
  candidateTasks: number;
  dryRun: boolean;
  durationMs: number;
  hasMore: boolean;
  skippedReason?: "missing_tables" | "active_tasks" | "active_submissions" | "aborted";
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
  /**
   * Whether to safely convert a legacy `auto_vacuum=0` database to
   * `auto_vacuum=INCREMENTAL` via `VACUUM INTO` after deleting rows.
   * Defaults to `true` (ignored during `dryRun`).
   */
  convertLegacyAutoVacuum?: boolean;
  /** Abort signal cancelled immediately if the bot wakes up or shuts down. */
  signal?: AbortSignal;
  /** Injectable sleep helper for deterministic testing. */
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
}

/** Explicit default policy passed by desktop and CLI Bot session hosts. */
export const DEFAULT_BOT_IDLE_COMPACTION: Readonly<Omit<SessionCompactionRunOptions, "signal">> =
  Object.freeze({
    batchSize: DEFAULT_COMPACTION_BATCH_SIZE,
    maxBatches: DEFAULT_COMPACTION_MAX_BATCHES,
    minRestMs: DEFAULT_COMPACTION_MIN_REST_MS,
    maxRestMs: DEFAULT_COMPACTION_MAX_REST_MS,
    restMultiplier: DEFAULT_COMPACTION_REST_MULTIPLIER,
    retainTerminalTasks: DEFAULT_RETAIN_TERMINAL_TASKS,
    convertLegacyAutoVacuum: true,
  });

export interface SessionCompactionRunResult {
  batchesRun: number;
  deletedRevisions: number;
  deletedTasks: number;
  totalRowsAffected: number;
  candidateRevisions: number;
  candidateTasks: number;
  dryRun: boolean;
  restPausesMs: number[];
  reclaimed: boolean;
  reclaimedPages: number;
  reclaimedBytes: number;
  convertedAutoVacuum: boolean;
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

function selectSupersededRevisionCandidates(
  db: DatabaseSync,
  limit: number,
): Array<{ document_id: number; seq: number }> {
  // Strictly prune ONLY documents whose persisted record explicitly declares
  // `history: "latest"` and ONLY revisions strictly below the document's newest
  // `base` revision. Never assume non-conversation scope or `retired_at` implies
  // discardable history (`history: "full"` / `"rewindable"` documents retain history).
  return db
    .prepare(
      `SELECT dr.document_id, dr.seq
       FROM document_revisions AS dr
       INNER JOIN documents AS d ON d.id = dr.document_id
       WHERE json_extract(d.record, '$.history') = 'latest'
         AND dr.seq < COALESCE(
           (SELECT MAX(b.seq) FROM document_revisions AS b
            WHERE b.document_id = dr.document_id AND b.kind = 'base'),
           0
         )
       ORDER BY dr.document_id ASC, dr.seq ASC
       LIMIT ?`,
    )
    .all(limit) as Array<{ document_id: number; seq: number }>;
}

function selectPrunableTerminalTaskCandidates(
  db: DatabaseSync,
  retainTerminalTasks: number,
  limit: number,
): Array<{ id: number }> {
  if (limit <= 0) return [];
  return db
    .prepare(
      `WITH child_owners AS MATERIALIZED (
         SELECT DISTINCT json_extract(child.record, '$.owner.taskId') AS owner_task_id
         FROM tasks AS child
         WHERE json_extract(child.record, '$.owner.taskId') IS NOT NULL
       )
       SELECT ranked.id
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
         AND ranked.id NOT IN (SELECT owner_task_id FROM child_owners)
       ORDER BY ranked.id ASC
       LIMIT ?`,
    )
    .all(retainTerminalTasks, limit) as Array<{ id: number }>;
}

/**
 * Executes a single bounded compaction batch against `session.sqlite`.
 *
 * Only deletes rows that are provably superseded and never needed by active Pi Durable
 * tasks, historical reads, or uncommitted checkpoints:
 * 1. Superseded `document_revisions` rows (`seq < latest base seq`) strictly for documents
 *    whose record explicitly declares `history = 'latest'`. Documents with `history: 'full'`,
 *    `history: 'rewindable'`, or unspecified history are never stripped regardless of scope
 *    or retirement status.
 * 2. Old `terminal` task rows beyond `retainTerminalTasks` per conversation that are not
 *    referenced by `conversations.owner_task_id`, any task-scoped document, or another task's
 *    `owner.taskId`.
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
  const dryRun = options.dryRun === true;
  const now = options.now ?? Date.now;
  const startedAt = now();

  if (options.signal?.aborted) {
    return {
      deletedRevisions: 0,
      deletedTasks: 0,
      rowsAffected: 0,
      candidateRevisions: 0,
      candidateTasks: 0,
      dryRun,
      durationMs: Math.max(0, now() - startedAt),
      hasMore: false,
      skippedReason: "aborted",
    };
  }

  const idleCheck = isSessionIdleForMaintenance(db);
  if (!idleCheck.idle) {
    return {
      deletedRevisions: 0,
      deletedTasks: 0,
      rowsAffected: 0,
      candidateRevisions: 0,
      candidateTasks: 0,
      dryRun,
      durationMs: Math.max(0, now() - startedAt),
      hasMore: false,
      skippedReason: idleCheck.reason,
    };
  }

  if (dryRun) {
    const revCandidates = selectSupersededRevisionCandidates(db, batchSize);
    const remainingBudget = batchSize - revCandidates.length;
    const taskCandidates = selectPrunableTerminalTaskCandidates(
      db,
      retainTerminalTasks,
      remainingBudget,
    );
    const totalCandidates = revCandidates.length + taskCandidates.length;
    return {
      deletedRevisions: 0,
      deletedTasks: 0,
      rowsAffected: 0,
      candidateRevisions: revCandidates.length,
      candidateTasks: taskCandidates.length,
      dryRun: true,
      durationMs: Math.max(0, now() - startedAt),
      hasMore: totalCandidates >= batchSize,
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
        candidateRevisions: 0,
        candidateTasks: 0,
        dryRun: false,
        durationMs: Math.max(0, now() - startedAt),
        hasMore: false,
        skippedReason: recheck.reason,
      };
    }

    // 1. Delete up to `batchSize` superseded document_revisions rows.
    const revCandidates = selectSupersededRevisionCandidates(db, batchSize);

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
      const taskCandidates = selectPrunableTerminalTaskCandidates(
        db,
        retainTerminalTasks,
        remainingBudget,
      );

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
    candidateRevisions: deletedRevisions,
    candidateTasks: deletedTasks,
    dryRun: false,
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
 * and finishing with verified page reclamation (and safe offline conversion from
 * legacy `auto_vacuum=0` when enabled and rows were pruned).
 */
export async function runSessionCompaction(
  sessionPath: string,
  options: SessionCompactionRunOptions = {},
): Promise<SessionCompactionRunResult> {
  const dryRun = options.dryRun === true;
  const maxBatches = dryRun ? 1 : Math.max(1, options.maxBatches ?? DEFAULT_COMPACTION_MAX_BATCHES);
  const sleep = options.sleep ?? defaultSleep;
  const signal = options.signal;

  const summary: SessionCompactionRunResult = {
    batchesRun: 0,
    deletedRevisions: 0,
    deletedTasks: 0,
    totalRowsAffected: 0,
    candidateRevisions: 0,
    candidateTasks: 0,
    dryRun,
    restPausesMs: [],
    reclaimed: false,
    reclaimedPages: 0,
    reclaimedBytes: 0,
    convertedAutoVacuum: false,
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
    const db = dryRun
      ? new DatabaseSync(sessionPath, { readOnly: true })
      : new DatabaseSync(sessionPath);
    try {
      if (!dryRun) db.exec("PRAGMA busy_timeout=500");
      batchResult = compactSessionBatch(db, options);
    } finally {
      db.close();
    }

    summary.batchesRun += 1;
    summary.deletedRevisions += batchResult.deletedRevisions;
    summary.deletedTasks += batchResult.deletedTasks;
    summary.totalRowsAffected += batchResult.rowsAffected;
    summary.candidateRevisions += batchResult.candidateRevisions;
    summary.candidateTasks += batchResult.candidateTasks;

    if (batchResult.skippedReason === "aborted") {
      summary.aborted = true;
      break;
    }
    if (batchResult.skippedReason) {
      summary.skippedReason = batchResult.skippedReason;
      break;
    }
    if (dryRun || batchResult.rowsAffected === 0 || !batchResult.hasMore) {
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

  if (!dryRun && !summary.aborted && !summary.skippedReason && existsSync(sessionPath)) {
    let autoVacuumMode = 0;
    const probe = new DatabaseSync(sessionPath);
    try {
      probe.exec("PRAGMA busy_timeout=500");
      const modeRow = probe.prepare("PRAGMA auto_vacuum").get() as
        | { auto_vacuum: number }
        | undefined;
      autoVacuumMode = Number(modeRow?.auto_vacuum ?? 0);
      if (autoVacuumMode === 2) {
        const reclaimed = reclaimSqlitePages(probe);
        summary.reclaimed = reclaimed.reclaimed;
        summary.reclaimedPages = reclaimed.reclaimedPages;
        summary.reclaimedBytes = reclaimed.reclaimedBytes;
      }
    } finally {
      probe.close();
    }

    if (
      autoVacuumMode === 0 &&
      options.convertLegacyAutoVacuum !== false &&
      summary.totalRowsAffected > 0 &&
      !signal?.aborted
    ) {
      const conversion = await convertSqliteToIncrementalAutoVacuum(sessionPath, {
        canConvert: (db) => !signal?.aborted && isSessionIdleForMaintenance(db).idle,
      });
      if (conversion.converted) {
        summary.convertedAutoVacuum = true;
        const reclaimedBytes = conversion.reclaimedBytes ?? 0;
        summary.reclaimedBytes = reclaimedBytes;
        summary.reclaimed = reclaimedBytes > 0;
      }
    }
  }

  return summary;
}
