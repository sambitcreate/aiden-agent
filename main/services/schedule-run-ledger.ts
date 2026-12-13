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
import { applyScheduleRunsMigrations } from "./sqlite-migrations/schedule-runs/index.js";
import type { ScheduledRun } from "./types.js";

export const SCHEDULE_RUNS_DB_FILE = "schedule-runs-v1.sqlite";
export const LEGACY_SCHEDULE_RUNS_JSON_FILE = "schedule-runs.json";
export const DEFAULT_RUNS_PER_TASK = 50;
export const DEFAULT_MAX_LEDGER_ROWS = 5_000;
export const DEFAULT_MAX_LEDGER_BYTES = 16 * 1024 * 1024;
const LEGACY_JSON_MAX_BYTES = 64 * 1024 * 1024;

export interface ScheduleRunLedger {
  recordRun(
    run: ScheduledRun,
    pendingIds: ReadonlySet<string>,
    globalProtectedIds?: ReadonlySet<string>,
  ): Promise<void> | void;
  listRuns(taskId: string, limit: number): Promise<ScheduledRun[]> | ScheduledRun[];
  getRun?(
    taskId: string,
    runId: string,
  ): Promise<ScheduledRun | undefined> | ScheduledRun | undefined;
  removeRuns(taskId: string): Promise<void> | void;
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

  private async openDatabase(): Promise<DatabaseSync> {
    const root = await this.options.root();
    if (!path.isAbsolute(root)) {
      throw new Error("Schedule-runs storage root must be an absolute path.");
    }
    mkdirSync(root, { recursive: true, mode: 0o700 });
    const rootIdentity = assertPrivatePath(root, true);
    const file = path.join(root, SCHEDULE_RUNS_DB_FILE);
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
      db.exec("PRAGMA synchronous=FULL;");
      applyScheduleRunsMigrations(db);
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
      throw error;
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

    const stat = lstatSync(legacyFile);
    if (stat.isSymbolicLink() || !stat.isFile()) {
      throw new Error(`Unsafe legacy schedule-runs file: ${legacyFile}`);
    }
    if (stat.size > LEGACY_JSON_MAX_BYTES) {
      throw new Error(`Legacy schedule-runs file exceeds ${LEGACY_JSON_MAX_BYTES} bytes.`);
    }

    const rawText = readFileSync(legacyFile, "utf8");
    const parsed = parseLegacyRunsJson(JSON.parse(rawText) as unknown);
    const validRuns: ScheduledRun[] = [];
    const seen = new Set<string>();
    for (const item of parsed) {
      const normalized = this.options.normalizeRun(item);
      if (!normalized) continue;
      const key = `${normalized.taskId}\0${normalized.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      validRuns.push(normalized);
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
 * Returns `[]` on confirmed `ENOENT`; throws on unreadable or corrupt databases (fail-closed).
 */
export function readScheduledRunChatIdsFromSqlite(rootDir: string): string[] {
  const dbPath = path.join(rootDir, SCHEDULE_RUNS_DB_FILE);
  if (!existsSync(dbPath)) return [];
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const table = db
      .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schedule_runs'")
      .get();
    if (!table) return [];
    const rows = db
      .prepare("SELECT DISTINCT chat_id FROM schedule_runs WHERE chat_id IS NOT NULL")
      .all() as Array<{ chat_id: string }>;
    return rows.map((row) => row.chat_id);
  } finally {
    db.close();
  }
}
