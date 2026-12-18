import type { DatabaseSync } from "node:sqlite";
import { initializeSqliteReclamation } from "./sqlite-reclamation.js";

/** Default lock wait timeout for durable SQLite stores (5 seconds). */
export const DEFAULT_SQLITE_BUSY_TIMEOUT_MS = 5_000;

/** Maximum WAL/journal size retained after checkpointing (128 MiB). */
export const DEFAULT_SQLITE_JOURNAL_SIZE_LIMIT_BYTES = 134_217_728;

export interface SqliteWalConnectionOptions {
  /** Lock wait timeout in milliseconds. Defaults to 5000 ms. */
  busyTimeoutMs?: number;
  /** Maximum WAL/journal size retained after checkpointing, in bytes. Defaults to 128 MiB. */
  journalSizeLimitBytes?: number;
  /**
   * Optional validation hook executed after `busy_timeout`, `auto_vacuum`, and
   * `foreign_keys`, but before enabling `journal_mode = WAL` so unsupported
   * schemas fail closed without mutating the database file's journal mode.
   */
  beforeWal?: (database: DatabaseSync) => void;
}

function normalizeNonNegativeInt(value: number | undefined, fallback: number): number {
  return value !== undefined && Number.isSafeInteger(value) && value >= 0 ? value : fallback;
}

/**
 * Configure a durable SQLite connection with the standardized WAL pragma profile.
 *
 * `busy_timeout` runs first so concurrent openers wait cleanly before touching
 * `sqlite_schema`, and `initializeSqliteReclamation` runs before `journal_mode = WAL`
 * so `auto_vacuum = INCREMENTAL` takes effect on newly created empty databases.
 */
export function configureSqliteWalConnection(
  database: DatabaseSync,
  options: SqliteWalConnectionOptions = {},
): void {
  const busyTimeoutMs = normalizeNonNegativeInt(
    options.busyTimeoutMs,
    DEFAULT_SQLITE_BUSY_TIMEOUT_MS,
  );
  const journalSizeLimitBytes = normalizeNonNegativeInt(
    options.journalSizeLimitBytes,
    DEFAULT_SQLITE_JOURNAL_SIZE_LIMIT_BYTES,
  );

  database.exec(`PRAGMA busy_timeout = ${busyTimeoutMs};`);
  initializeSqliteReclamation(database);
  database.exec("PRAGMA foreign_keys = ON;");
  options.beforeWal?.(database);
  database.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA checkpoint_fullfsync = ON;
    PRAGMA temp_store = MEMORY;
    PRAGMA journal_size_limit = ${journalSizeLimitBytes};
  `);
}
