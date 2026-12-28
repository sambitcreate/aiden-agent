import type { DatabaseSync } from "node:sqlite";
import { MIGRATION_0001_INITIAL, type SqliteMigration } from "./0001_initial.js";
import { MIGRATION_0002_FINISHED_AT_INDEX } from "./0002_finished_at_index.js";

export type { SqliteMigration };

export const SCHEDULE_RUNS_MIGRATIONS: readonly SqliteMigration[] = [
  MIGRATION_0001_INITIAL,
  MIGRATION_0002_FINISHED_AT_INDEX,
];

export const LATEST_SCHEDULE_RUNS_SCHEMA_VERSION =
  SCHEDULE_RUNS_MIGRATIONS[SCHEDULE_RUNS_MIGRATIONS.length - 1]!.version;

export class UnsupportedScheduleRunsSchemaError extends Error {
  constructor(
    readonly foundVersion: number,
    readonly maxSupportedVersion: number,
  ) {
    super(
      `Unsupported schedule-runs schema version ${foundVersion} (max supported: ${maxSupportedVersion}).`,
    );
    this.name = "UnsupportedScheduleRunsSchemaError";
  }
}

export class UnversionedScheduleRunsDatabaseError extends Error {
  constructor() {
    super("Unversioned schedule-runs database.");
    this.name = "UnversionedScheduleRunsDatabaseError";
  }
}

export function readSqliteUserVersion(db: DatabaseSync): number {
  const row = db.prepare("PRAGMA user_version").get() as { user_version: number } | undefined;
  return Number(row?.user_version ?? 0);
}

/**
 * Apply all pending `schedule-runs` migrations atomically up to `targetVersion`
 * (defaults to `LATEST_SCHEDULE_RUNS_SCHEMA_VERSION`).
 * Fails closed on unversioned pre-existing tables or future schema versions.
 */
export function applyScheduleRunsMigrations(
  db: DatabaseSync,
  targetVersion: number = LATEST_SCHEDULE_RUNS_SCHEMA_VERSION,
): number {
  const currentVersion = readSqliteUserVersion(db);
  if (currentVersion > LATEST_SCHEDULE_RUNS_SCHEMA_VERSION) {
    throw new UnsupportedScheduleRunsSchemaError(
      currentVersion,
      LATEST_SCHEDULE_RUNS_SCHEMA_VERSION,
    );
  }
  if (
    currentVersion === 0 &&
    db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' LIMIT 1").get()
  ) {
    throw new UnversionedScheduleRunsDatabaseError();
  }

  const pending = SCHEDULE_RUNS_MIGRATIONS.filter(
    (migration) => migration.version > currentVersion && migration.version <= targetVersion,
  );
  if (pending.length === 0) return currentVersion;

  db.exec("BEGIN IMMEDIATE;");
  try {
    for (const migration of pending) {
      for (const sql of migration.statements) {
        db.exec(sql);
      }
      db.exec(`PRAGMA user_version = ${migration.version};`);
    }
    db.exec("COMMIT;");
  } catch (error) {
    try {
      db.exec("ROLLBACK;");
    } catch {
      // Ignore rollback error if transaction already aborted.
    }
    throw error;
  }
  return pending[pending.length - 1]!.version;
}
