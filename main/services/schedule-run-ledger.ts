import { randomUUID } from "node:crypto";
import {
  chmodSync,
  closeSync,
  constants,
  existsSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  renameSync,
} from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { initializeSqliteReclamation, reclaimSqlitePages } from "./sqlite-reclamation.js";
import {
  UnsupportedScheduleRunsSchemaError,
  UnversionedScheduleRunsDatabaseError,
  applyScheduleRunsMigrations,
} from "./sqlite-migrations/schedule-runs/index.js";
import type { ScheduledRun } from "./types.js";

export const SCHEDULE_RUNS_DB_FILE = "schedule-runs-v1.sqlite";
export const LEGACY_SCHEDULE_RUNS_JSON_FILE = "schedule-runs.json";
export const DEFAULT_RUNS_PER_TASK = 50;
export const DEFAULT_MAX_LEDGER_ROWS = 5_000;
export const DEFAULT_MAX_LEDGER_BYTES = 16 * 1024 * 1024;
const LEGACY_JSON_MAX_BYTES = 64 * 1024 * 1024;

export interface ListRunsFinishedSinceOptions {
  /** Inclusive lower bound on `finished_at` (epoch ms). Omit to scan from the oldest run. */
  since?: number;
  /** Run `result` values to exclude in SQL (e.g. `["silent", "skipped"]`). */
  excludeResults?: readonly string[];
  /** Optional allowlist of `task_id` values; checked before JSON parsing. */
  taskIds?: ReadonlySet<string>;
  /** Maximum number of valid normalized runs to return. */
  limit: number;
}

export interface ScheduleRunLedger {
  recordRun(
    run: ScheduledRun,
    pendingIds: ReadonlySet<string>,
    globalProtectedIds?: ReadonlySet<string>,
  ): Promise<void> | void;
  listRuns(taskId: string, limit: number): Promise<ScheduledRun[]> | ScheduledRun[];
  listRunsFinishedSince?(
    options: ListRunsFinishedSinceOptions,
  ): Promise<ScheduledRun[]> | ScheduledRun[];
  getRun?(
    taskId: string,
    runId: string,
  ): Promise<ScheduledRun | undefined> | ScheduledRun | undefined;
  removeRuns(taskId: string): Promise<void> | void;
  pruneOrphanRuns?(knownTaskIds: ReadonlySet<string>): Promise<number> | number;
  listChatIds?(): Promise<string[]> | string[];
  close?(): void;
}

export interface SqliteScheduleRunLedgerOptions {
  /** Resolves the directory containing `schedule-runs-v1.sqlite` (and optional legacy `schedule-runs.json`). */
  root: () => string | Promise<string>;
  /** Normalizer for legacy `schedule-runs.json` rows and stored JSON payloads. */
  normalizeRun: (value: unknown) => ScheduledRun | null;
  /** Per-task retained settled run count (unsettled `pendingIds` are always preserved in addition). */
  runsPerTask?: number;
  /** Maximum total rows retained across all tasks (unsettled pending fires are never evicted). */
  maxRows?: number;
  /** Maximum total payload bytes retained across all tasks (unsettled pending fires are never evicted). */
  maxBytes?: number;
  now?: () => number;
  /** Diagnostic hook called when a corrupt database or legacy JSON file is quarantined. */
  onWarning?: (message: string, error?: unknown) => void;
}

interface FileIdentity {
  dev: number;
  ino: number;
}

function assertPrivatePath(file: string, directory = false): FileIdentity {
  const stat = lstatSync(file);
  if (
    (directory ? !stat.isDirectory() : !stat.isFile() || stat.nlink !== 1) ||
    stat.isSymbolicLink() ||
    (process.getuid && stat.uid !== process.getuid())
  ) {
    throw new Error(`Unsafe schedule-runs storage path: ${file}`);
  }
  chmodSync(file, directory ? 0o700 : 0o600);
  return { dev: stat.dev, ino: stat.ino };
}

function parseLegacyRunsJson(raw: unknown): unknown[] {
  if (Array.isArray(raw)) return raw;
  if (
    raw !== null &&
    typeof raw === "object" &&
    !Array.isArray(raw) &&
    (raw as { version?: unknown }).version === 1 &&
    Array.isArray((raw as { runs?: unknown }).runs)
  ) {
    return (raw as { runs: unknown[] }).runs;
  }
  throw new Error("Legacy schedule-runs.json has an unrecognized format.");
}

function isCorruptSqliteError(error: unknown): boolean {
  if (error instanceof UnsupportedScheduleRunsSchemaError) return false;
  if (error instanceof UnversionedScheduleRunsDatabaseError) return true;
  const candidate = error as { code?: unknown; errcode?: unknown; message?: unknown } | null;
  if (candidate === null || typeof candidate !== "object") return false;
  if (
    candidate.code === "ERR_SQLITE_ERROR" &&
    (candidate.errcode === 26 || candidate.errcode === 11)
  ) {
    return true;
  }
  return (
    typeof candidate.message === "string" &&
    /file is not a database|database disk image is malformed|corrupt schedule-runs database/iu.test(
      candidate.message,
    )
  );
}

function quarantineDatabaseAside(file: string, now: number): string {
  const suffix = `${now}-${randomUUID().slice(0, 8)}`;
  const moved = `${file}.corrupt-${suffix}`;
  for (const sidecar of ["", "-wal", "-shm"]) {
    const src = `${file}${sidecar}`;
    if (!existsSync(src)) continue;
    try {
      renameSync(src, `${moved}${sidecar}`);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  return moved;
}

function quarantineLegacyFileAside(legacyFile: string, now: number): string | null {
  try {
    const info = lstatSync(legacyFile);
    if (info.isDirectory()) return null;
    const moved = `${legacyFile}.corrupt-${now}-${randomUUID().slice(0, 8)}`;
    renameSync(legacyFile, moved);
    return moved;
  } catch {
    return null;
  }
}

export class SqliteScheduleRunLedger implements ScheduleRunLedger {
  private db: DatabaseSync | null = null;
  private rootDir: string | null = null;
  private dbFile: string | null = null;
  private rootIdentity: FileIdentity | null = null;
  private fileIdentity: FileIdentity | null = null;
  private opening: Promise<DatabaseSync> | null = null;
  private closed = false;

  private readonly runsPerTask: number;
  private readonly maxRows: number;
  private readonly maxBytes: number;
  private readonly now: () => number;

  constructor(private readonly options: SqliteScheduleRunLedgerOptions) {
    this.runsPerTask = options.runsPerTask ?? DEFAULT_RUNS_PER_TASK;
    this.maxRows = options.maxRows ?? DEFAULT_MAX_LEDGER_ROWS;
    this.maxBytes = options.maxBytes ?? DEFAULT_MAX_LEDGER_BYTES;
    this.now = options.now ?? Date.now;
  }

  private checkFiles(): void {
    if (!this.rootDir || !this.dbFile || !this.rootIdentity || !this.fileIdentity) return;
    const root = assertPrivatePath(this.rootDir, true);
    const file = assertPrivatePath(this.dbFile, false);
    if (
      root.dev !== this.rootIdentity.dev ||
      root.ino !== this.rootIdentity.ino ||
      file.dev !== this.fileIdentity.dev ||
      file.ino !== this.fileIdentity.ino
    ) {
      throw new Error("Schedule-runs storage identity changed.");
    }
    for (const suffix of ["-wal", "-shm"]) {
      const sidecar = this.dbFile + suffix;
      if (existsSync(sidecar)) assertPrivatePath(sidecar, false);
    }
  }

  private async ensureOpen(): Promise<DatabaseSync> {
    if (this.closed) throw new Error("Schedule-runs ledger is closed.");
    if (this.db) {
      this.checkFiles();
      return this.db;
    }
    if (!this.opening) {
      this.opening = this.openDatabase().finally(() => {
        this.opening = null;
      });
    }
    return this.opening;
  }

  private openAndInitializeDatabase(
    root: string,
    rootIdentity: FileIdentity,
    file: string,
  ): DatabaseSync {
    const flags =
      constants.O_CREAT |
      constants.O_RDWR |
      (typeof constants.O_NOFOLLOW === "number" ? constants.O_NOFOLLOW : 0);
    const fd = openSync(file, flags, 0o600);
    let fileIdentity: FileIdentity;
    try {
      const stat = fstatSync(fd);
      if (!stat.isFile() || stat.nlink !== 1 || (process.getuid && stat.uid !== process.getuid())) {
        throw new Error(`Unsafe schedule-runs database file: ${file}`);
      }
      fileIdentity = { dev: stat.dev, ino: stat.ino };
    } finally {
      closeSync(fd);
    }

    const db = new DatabaseSync(file);
    try {
      db.exec("PRAGMA busy_timeout=5000;");
      initializeSqliteReclamation(db);
      db.exec("PRAGMA foreign_keys=ON;");
      db.exec("PRAGMA journal_mode=WAL;");
      db.exec("PRAGMA synchronous=NORMAL;");
      applyScheduleRunsMigrations(db);
      const quickCheck = db.prepare("PRAGMA quick_check(1)").get() as
        | { quick_check?: string }
        | undefined;
      if (quickCheck?.quick_check !== "ok") {
        throw new Error(
          `Corrupt schedule-runs database (quick_check: ${quickCheck?.quick_check ?? "unknown"}).`,
        );
      }
      this.rootDir = root;
      this.dbFile = file;
      this.rootIdentity = rootIdentity;
      this.fileIdentity = fileIdentity;
      this.checkFiles();
      this.migrateLegacyJsonIfNeeded(db, root);
      reclaimSqlitePages(db);
      this.db = db;
      return db;
    } catch (error) {
      db.close();
      this.rootDir = null;
      this.dbFile = null;
      this.rootIdentity = null;
      this.fileIdentity = null;
      throw error;
    }
  }

  private async openDatabase(): Promise<DatabaseSync> {
    const root = await this.options.root();
    if (!path.isAbsolute(root)) {
      throw new Error("Schedule-runs storage root must be an absolute path.");
    }
    mkdirSync(root, { recursive: true, mode: 0o700 });
    const rootIdentity = assertPrivatePath(root, true);
    const file = path.join(root, SCHEDULE_RUNS_DB_FILE);

    try {
      return this.openAndInitializeDatabase(root, rootIdentity, file);
    } catch (error) {
      // Preserve future schema versions untouched (fail-closed) rather than quarantining them.
      if (!isCorruptSqliteError(error)) {
        throw error;
      }
      const quarantined = quarantineDatabaseAside(file, this.now());
      this.options.onWarning?.(
        `Quarantined corrupt schedule-runs SQLite database to ${quarantined} and recreated a clean ledger.`,
        error,
      );
      return this.openAndInitializeDatabase(root, rootIdentity, file);
    }
  }

  private migrateLegacyJsonIfNeeded(db: DatabaseSync, root: string): void {
    const meta = db
      .prepare("SELECT legacy_migrated_at FROM ledger_metadata WHERE singleton = 1")
      .get() as { legacy_migrated_at: number | null } | undefined;
    if (meta && meta.legacy_migrated_at !== null) return;

    const legacyFile = path.join(root, LEGACY_SCHEDULE_RUNS_JSON_FILE);
    if (!existsSync(legacyFile)) {
      db.prepare("UPDATE ledger_metadata SET legacy_migrated_at = ? WHERE singleton = 1").run(
        this.now(),
      );
      return;
    }

    let validRuns: ScheduledRun[];
    try {
      const stat = lstatSync(legacyFile);
      if (stat.isSymbolicLink() || !stat.isFile()) {
        throw new Error(`Unsafe legacy schedule-runs file: ${legacyFile}`);
      }
      if (stat.size > LEGACY_JSON_MAX_BYTES) {
        throw new Error(`Legacy schedule-runs file exceeds ${LEGACY_JSON_MAX_BYTES} bytes.`);
      }

      const rawText = readFileSync(legacyFile, "utf8");
      const parsed = parseLegacyRunsJson(JSON.parse(rawText) as unknown);
      validRuns = [];
      const seen = new Set<string>();
      for (const item of parsed) {
        const normalized = this.options.normalizeRun(item);
        if (!normalized) continue;
        const key = `${normalized.taskId}\0${normalized.id}`;
        if (seen.has(key)) continue;
        seen.add(key);
        validRuns.push(normalized);
      }
    } catch (error) {
      // Park an unreadable/corrupt legacy schedule-runs.json aside and continue cleanly
      // rather than permanently wedging SQLite ledger startup.
      const quarantined = quarantineLegacyFileAside(legacyFile, this.now());
      this.options.onWarning?.(
        quarantined
          ? `Quarantined unreadable legacy schedule-runs.json to ${quarantined}; starting with an empty run ledger.`
          : `Could not import legacy schedule-runs.json; starting with an empty run ledger.`,
        error,
      );
      db.prepare("UPDATE ledger_metadata SET legacy_migrated_at = ? WHERE singleton = 1").run(
        this.now(),
      );
      return;
    }

    const insert = db.prepare(
      `INSERT OR REPLACE INTO schedule_runs
        (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    );

    db.exec("BEGIN IMMEDIATE;");
    try {
      for (const run of validRuns) {
        const payload = JSON.stringify(run);
        const payloadBytes = Buffer.byteLength(payload, "utf8");
        insert.run(
          run.taskId,
          run.id,
          run.startedAt,
          run.finishedAt,
          run.result,
          run.chatId ?? null,
          payloadBytes,
          payload,
        );
      }
      const insertedRow = db.prepare("SELECT COUNT(*) AS cnt FROM schedule_runs").get() as {
        cnt: number;
      };
      if (insertedRow.cnt < validRuns.length) {
        throw new Error(
          `Legacy schedule-runs migration verification failed: expected at least ${validRuns.length} rows, found ${insertedRow.cnt}.`,
        );
      }
      db.prepare("UPDATE ledger_metadata SET legacy_migrated_at = ? WHERE singleton = 1").run(
        this.now(),
      );
      db.exec("COMMIT;");
    } catch (error) {
      try {
        db.exec("ROLLBACK;");
      } catch {
        // Ignore rollback error.
      }
      throw error;
    }

    const preserved = `${legacyFile}.migrated-v1-${this.now()}`;
    try {
      renameSync(legacyFile, preserved);
    } catch {
      // Keep the legacy file intact if renaming aside fails; metadata prevents re-migration.
    }
  }

  async recordRun(
    run: ScheduledRun,
    pendingIds: ReadonlySet<string>,
    globalProtectedIds?: ReadonlySet<string>,
  ): Promise<void> {
    const db = await this.ensureOpen();
    const payload = JSON.stringify(run);
    const payloadBytes = Buffer.byteLength(payload, "utf8");
    const protectedSet = new Set<string>(pendingIds);
    if (globalProtectedIds) {
      for (const id of globalProtectedIds) protectedSet.add(id);
    }

    let deletedAny = false;
    db.exec("BEGIN IMMEDIATE;");
    try {
      db.prepare(
        `INSERT OR REPLACE INTO schedule_runs
          (task_id, run_id, started_at, finished_at, result, chat_id, payload_bytes, payload)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
      ).run(
        run.taskId,
        run.id,
        run.startedAt,
        run.finishedAt,
        run.result,
        run.chatId ?? null,
        payloadBytes,
        payload,
      );

      // Per-task retention: keep newest `runsPerTask` rows PLUS any unsettled `pendingIds`.
      const excessRows = db
        .prepare(
          `SELECT run_id FROM schedule_runs
           WHERE task_id = ?
           ORDER BY started_at DESC, run_id DESC
           LIMIT -1 OFFSET ?`,
        )
        .all(run.taskId, this.runsPerTask) as Array<{ run_id: string }>;

      const deleteOne = db.prepare("DELETE FROM schedule_runs WHERE task_id = ? AND run_id = ?");
      for (const row of excessRows) {
        if (pendingIds.has(row.run_id) || protectedSet.has(row.run_id)) continue;
        deleteOne.run(run.taskId, row.run_id);
        deletedAny = true;
      }

      // Global row & byte ceiling eviction: evict oldest settled rows across all tasks,
      // never deleting unsettled `pendingRoutineFires` run records.
      const totals = db
        .prepare(
          "SELECT COUNT(*) AS cnt, COALESCE(SUM(payload_bytes), 0) AS total_bytes FROM schedule_runs",
        )
        .get() as { cnt: number; total_bytes: number };

      let currentRows = totals.cnt;
      let currentBytes = totals.total_bytes;

      if (currentRows > this.maxRows || currentBytes > this.maxBytes) {
        const candidates = db
          .prepare(
            `SELECT task_id, run_id, payload_bytes FROM schedule_runs
             ORDER BY started_at ASC, task_id ASC, run_id ASC`,
          )
          .all() as Array<{ task_id: string; run_id: string; payload_bytes: number }>;

        for (const candidate of candidates) {
          if (currentRows <= this.maxRows && currentBytes <= this.maxBytes) break;
          if (protectedSet.has(candidate.run_id)) continue;
          deleteOne.run(candidate.task_id, candidate.run_id);
          currentRows -= 1;
          currentBytes -= candidate.payload_bytes;
          deletedAny = true;
        }
      }

      db.exec("COMMIT;");
    } catch (error) {
      try {
        db.exec("ROLLBACK;");
      } catch {
        // Ignore rollback error.
      }
      throw error;
    }

    if (deletedAny) {
      reclaimSqlitePages(db);
    }
  }

  async listRuns(taskId: string, limit: number): Promise<ScheduledRun[]> {
    const db = await this.ensureOpen();
    const rows = db
      .prepare(
        `SELECT payload FROM schedule_runs
         WHERE task_id = ?
         ORDER BY started_at DESC, run_id DESC
         LIMIT ?`,
      )
      .all(taskId, limit) as Array<{ payload: string }>;

    const result: ScheduledRun[] = [];
    for (const row of rows) {
      try {
        const normalized = this.options.normalizeRun(JSON.parse(row.payload) as unknown);
        if (normalized) result.push(normalized);
      } catch {
        // Skip malformed stored row payload defensively.
      }
    }
    return result;
  }

  async listRunsFinishedSince(options: ListRunsFinishedSinceOptions): Promise<ScheduledRun[]> {
    const limit = Math.floor(options.limit);
    if (!Number.isFinite(limit) || limit <= 0) return [];
    if (options.taskIds !== undefined && options.taskIds.size === 0) return [];

    const db = await this.ensureOpen();
    const excluded = options.excludeResults ? [...new Set(options.excludeResults)] : [];
    const excludeClause =
      excluded.length > 0 ? `result NOT IN (${excluded.map(() => "?").join(", ")})` : "";

    const collected: ScheduledRun[] = [];
    let cursor: { finishedAt: number; result: string; taskId: string; runId: string } | undefined;

    while (collected.length < limit) {
      const remaining = limit - collected.length;
      const batchSize = cursor === undefined ? remaining : Math.min(500, Math.max(remaining, 64));

      const conditions: string[] = [];
      const params: Array<number | string> = [];
      if (cursor !== undefined) {
        conditions.push("(finished_at, result, task_id, run_id) > (?, ?, ?, ?)");
        params.push(cursor.finishedAt, cursor.result, cursor.taskId, cursor.runId);
      } else if (options.since !== undefined) {
        conditions.push("finished_at >= ?");
        params.push(options.since);
      }
      if (excludeClause) {
        conditions.push(excludeClause);
        params.push(...excluded);
      }

      const whereSql = conditions.length > 0 ? `WHERE ${conditions.join(" AND ")}` : "";
      const rows = db
        .prepare(
          `SELECT task_id, run_id, finished_at, result, payload
           FROM schedule_runs
           ${whereSql}
           ORDER BY finished_at ASC, result ASC, task_id ASC, run_id ASC
           LIMIT ?`,
        )
        .all(...params, batchSize) as Array<{
        task_id: string;
        run_id: string;
        finished_at: number;
        result: string;
        payload: string;
      }>;

      if (rows.length === 0) break;

      for (const row of rows) {
        if (options.taskIds !== undefined && !options.taskIds.has(row.task_id)) {
          continue;
        }
        try {
          const normalized = this.options.normalizeRun(JSON.parse(row.payload) as unknown);
          if (
            normalized &&
            (options.taskIds === undefined || options.taskIds.has(normalized.taskId))
          ) {
            collected.push(normalized);
            if (collected.length >= limit) break;
          }
        } catch {
          // Skip malformed stored row payload defensively.
        }
      }

      if (rows.length < batchSize) break;
      const last = rows[rows.length - 1]!;
      cursor = {
        finishedAt: last.finished_at,
        result: last.result,
        taskId: last.task_id,
        runId: last.run_id,
      };
    }

    return collected;
  }

  async getRun(taskId: string, runId: string): Promise<ScheduledRun | undefined> {
    const db = await this.ensureOpen();
    const row = db
      .prepare("SELECT payload FROM schedule_runs WHERE task_id = ? AND run_id = ?")
      .get(taskId, runId) as { payload: string } | undefined;
    if (!row) return undefined;
    try {
      return this.options.normalizeRun(JSON.parse(row.payload) as unknown) ?? undefined;
    } catch {
      return undefined;
    }
  }

  async removeRuns(taskId: string): Promise<void> {
    const db = await this.ensureOpen();
    const info = db.prepare("DELETE FROM schedule_runs WHERE task_id = ?").run(taskId);
    if (Number(info.changes) > 0) {
      reclaimSqlitePages(db);
    }
  }

  async pruneOrphanRuns(knownTaskIds: ReadonlySet<string>): Promise<number> {
    const db = await this.ensureOpen();
    let deleted = 0;
    db.exec("BEGIN IMMEDIATE;");
    try {
      const taskRows = db.prepare("SELECT DISTINCT task_id FROM schedule_runs").all() as Array<{
        task_id: string;
      }>;
      const deleteTaskRuns = db.prepare("DELETE FROM schedule_runs WHERE task_id = ?");
      for (const row of taskRows) {
        if (knownTaskIds.has(row.task_id)) continue;
        const info = deleteTaskRuns.run(row.task_id);
        deleted += Number(info.changes);
      }
      db.exec("COMMIT;");
    } catch (error) {
      try {
        db.exec("ROLLBACK;");
      } catch {
        // Ignore rollback error.
      }
      throw error;
    }
    if (deleted > 0) {
      reclaimSqlitePages(db);
    }
    return deleted;
  }

  async listChatIds(): Promise<string[]> {
    const db = await this.ensureOpen();
    const rows = db
      .prepare("SELECT DISTINCT chat_id FROM schedule_runs WHERE chat_id IS NOT NULL")
      .all() as Array<{ chat_id: string }>;
    return rows.map((row) => row.chat_id);
  }

  close(): void {
    this.closed = true;
    if (this.db) {
      reclaimSqlitePages(this.db);
      this.db.close();
      this.db = null;
    }
  }
}

/**
 * Read distinct non-null `chat_id`s from `schedule-runs-v1.sqlite` if the database exists.
 * When `knownTaskIds` is supplied, only `chat_id`s belonging to rows whose `task_id` is in
 * `knownTaskIds` are returned so orphaned rows from deleted tasks never keep chats reserved forever.
 * Returns `[]` on confirmed `ENOENT`; throws on unreadable or corrupt databases (fail-closed).
 */
export function readScheduledRunChatIdsFromSqlite(
  rootDir: string,
  knownTaskIds?: ReadonlySet<string>,
): string[] {
  const dbPath = path.join(rootDir, SCHEDULE_RUNS_DB_FILE);
  if (!existsSync(dbPath)) return [];
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const table = db
      .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schedule_runs'")
      .get();
    if (!table) return [];
    if (knownTaskIds === undefined) {
      const rows = db
        .prepare("SELECT DISTINCT chat_id FROM schedule_runs WHERE chat_id IS NOT NULL")
        .all() as Array<{ chat_id: string }>;
      return rows.map((row) => row.chat_id);
    }
    const rows = db
      .prepare("SELECT DISTINCT task_id, chat_id FROM schedule_runs WHERE chat_id IS NOT NULL")
      .all() as Array<{ task_id: string; chat_id: string }>;
    const chatIds = new Set<string>();
    for (const row of rows) {
      if (knownTaskIds.has(row.task_id)) {
        chatIds.add(row.chat_id);
      }
    }
    return [...chatIds];
  } finally {
    db.close();
  }
}
