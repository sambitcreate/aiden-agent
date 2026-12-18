import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { syncDirectory } from "./durable-fs.js";

// Configure before creating any tables. Existing stores keep their file format;
// converting them would require a blocking full VACUUM and extra disk space.
export function initializeSqliteReclamation(database: DatabaseSync): void {
  if (!database.prepare("SELECT 1 FROM sqlite_schema LIMIT 1").get()) {
    database.exec("PRAGMA auto_vacuum=INCREMENTAL");
  }
}

export interface SqliteReclamationResult {
  autoVacuumMode: number;
  freelistBefore: number;
  freelistAfter: number;
  reclaimedPages: number;
  reclaimedBytes: number;
  reclaimed: boolean;
}

/** At most 128 free pages per lifecycle pass, outside application transactions. */
export function reclaimSqlitePages(database: DatabaseSync): SqliteReclamationResult {
  try {
    const modeRow = database.prepare("PRAGMA auto_vacuum").get() as
      | { auto_vacuum: number }
      | undefined;
    const autoVacuumMode = Number(modeRow?.auto_vacuum ?? 0);
    const pageSizeRow = database.prepare("PRAGMA page_size").get() as
      | { page_size: number }
      | undefined;
    const pageSize = Number(pageSizeRow?.page_size ?? 4096);
    const beforeRow = database.prepare("PRAGMA freelist_count").get() as
      | { freelist_count: number }
      | undefined;
    const freelistBefore = Number(beforeRow?.freelist_count ?? 0);

    if (autoVacuumMode !== 2 || freelistBefore <= 0) {
      return {
        autoVacuumMode,
        freelistBefore,
        freelistAfter: freelistBefore,
        reclaimedPages: 0,
        reclaimedBytes: 0,
        reclaimed: false,
      };
    }

    database.exec("PRAGMA incremental_vacuum(128)");
    const afterRow = database.prepare("PRAGMA freelist_count").get() as
      | { freelist_count: number }
      | undefined;
    const freelistAfter = Number(afterRow?.freelist_count ?? freelistBefore);
    const reclaimedPages = Math.max(0, freelistBefore - freelistAfter);
    return {
      autoVacuumMode,
      freelistBefore,
      freelistAfter,
      reclaimedPages,
      reclaimedBytes: reclaimedPages * pageSize,
      reclaimed: reclaimedPages > 0,
    };
  } catch {
    // Housekeeping cannot fail a committed write or prevent closing a handle.
    // A busy connection can try again on its next open/close.
    return {
      autoVacuumMode: 0,
      freelistBefore: 0,
      freelistAfter: 0,
      reclaimedPages: 0,
      reclaimedBytes: 0,
      reclaimed: false,
    };
  }
}

export interface OfflineAutoVacuumConversionResult {
  converted: boolean;
  reason: "missing" | "already_incremental" | "skipped_precheck" | "busy" | "converted";
  bytesBefore?: number;
  bytesAfter?: number;
  reclaimedBytes?: number;
}

function sqlStringLiteral(value: string): string {
  return `'${value.replace(/'/gu, "''")}'`;
}

function isWalCheckpointComplete(database: DatabaseSync): boolean {
  const row = database.prepare("PRAGMA wal_checkpoint(TRUNCATE)").get() as
    | { busy?: number; log?: number; checkpointed?: number }
    | undefined;
  if (!row) return false;
  const busy = Number(row.busy ?? 1);
  const log = Number(row.log ?? -1);
  const checkpointed = Number(row.checkpointed ?? -1);
  if (busy !== 0) return false;
  // log === -1 means database is not in WAL mode; log === 0 means WAL is empty.
  if (log > 0 && checkpointed < log) return false;
  return true;
}

function readDataVersion(database: DatabaseSync): number {
  const row = database.prepare("PRAGMA data_version").get() as
    | { data_version?: number }
    | undefined;
  return Number(row?.data_version ?? 0);
}

/**
 * Safely convert a legacy SQLite database created without `auto_vacuum=INCREMENTAL`
 * while the database is offline (no active writer/harness holding it open).
 *
 * Verifies a complete `wal_checkpoint(TRUNCATE)` (`busy === 0`), snapshots the
 * database with `VACUUM INTO` so no WAL commits can be missed, enables
 * `auto_vacuum=INCREMENTAL` + `VACUUM` + `PRAGMA integrity_check` on the staging
 * copy, verifies no concurrent writes or non-empty `-wal` appeared, and atomically
 * swaps it into place while keeping a rollback backup until the swap completes.
 */
export async function convertSqliteToIncrementalAutoVacuum(
  filePath: string,
  options: { canConvert?: (database: DatabaseSync) => boolean } = {},
): Promise<OfflineAutoVacuumConversionResult> {
  if (!existsSync(filePath)) {
    return { converted: false, reason: "missing" };
  }

  const token = randomUUID().slice(0, 8);
  const stagingPath = `${filePath}.incremental-${token}.tmp`;
  const backupPath = `${filePath}.pre-incremental-${token}.bak`;
  const dir = path.dirname(filePath);

  const source = new DatabaseSync(filePath);
  let bytesBefore = 0;
  let sourceClosed = false;
  try {
    source.exec("PRAGMA busy_timeout=1000");
    const modeRow = source.prepare("PRAGMA auto_vacuum").get() as
      | { auto_vacuum: number }
      | undefined;
    if (Number(modeRow?.auto_vacuum) === 2) {
      return { converted: false, reason: "already_incremental" };
    }
    if (options.canConvert && !options.canConvert(source)) {
      return { converted: false, reason: "skipped_precheck" };
    }
    if (!isWalCheckpointComplete(source)) {
      return { converted: false, reason: "busy" };
    }

    const versionBefore = readDataVersion(source);
    const statBefore = await fs.stat(filePath);
    bytesBefore = statBefore.size;

    // Snapshot the full database (including any WAL state) via SQLite `VACUUM INTO`.
    source.exec(`VACUUM INTO ${sqlStringLiteral(stagingPath)}`);
    await fs.chmod(stagingPath, 0o600).catch(() => undefined);

    const staged = new DatabaseSync(stagingPath);
    try {
      staged.exec("PRAGMA auto_vacuum=INCREMENTAL");
      staged.exec("VACUUM");
      const stagedMode = staged.prepare("PRAGMA auto_vacuum").get() as
        | { auto_vacuum: number }
        | undefined;
      if (Number(stagedMode?.auto_vacuum) !== 2) {
        throw new Error("Failed to enable auto_vacuum=INCREMENTAL on staging copy.");
      }
      const integrityRow = staged.prepare("PRAGMA integrity_check").get() as
        | { integrity_check: string }
        | undefined;
      if (integrityRow?.integrity_check !== "ok") {
        throw new Error(
          `Integrity check failed after incremental auto_vacuum conversion: ${integrityRow?.integrity_check ?? "unknown"}`,
        );
      }
    } finally {
      staged.close();
    }

    // Re-verify no concurrent writer modified the source or left uncheckpointed WAL frames.
    if (!isWalCheckpointComplete(source) || readDataVersion(source) !== versionBefore) {
      return { converted: false, reason: "busy" };
    }

    source.close();
    sourceClosed = true;

    // Never swap or delete if a non-empty WAL exists (another writer could have committed).
    const walStat = await fs.stat(`${filePath}-wal`).catch(() => null);
    if (walStat !== null && walStat.size > 0) {
      return { converted: false, reason: "busy" };
    }

    const statAfter = await fs.stat(stagingPath);
    const bytesAfter = statAfter.size;

    await fs.rename(filePath, backupPath);
    try {
      await fs.rename(stagingPath, filePath);
    } catch (swapError) {
      await fs.rename(backupPath, filePath).catch(() => undefined);
      throw swapError;
    }

    // Only remove empty/stale WAL/SHM sidecars after verified zero-byte WAL.
    const postWalStat = await fs.stat(`${filePath}-wal`).catch(() => null);
    if (postWalStat !== null && postWalStat.size === 0) {
      await fs.rm(`${filePath}-wal`, { force: true }).catch(() => undefined);
    }
    await fs.rm(`${filePath}-shm`, { force: true }).catch(() => undefined);
    await syncDirectory(dir).catch(() => undefined);
    await fs.rm(backupPath, { force: true }).catch(() => undefined);
    return {
      converted: true,
      reason: "converted",
      bytesBefore,
      bytesAfter,
      reclaimedBytes: Math.max(0, bytesBefore - bytesAfter),
    };
  } finally {
    if (!sourceClosed) {
      try {
        source.close();
      } catch {
        // Ignore close errors during cleanup.
      }
    }
    await fs.rm(stagingPath, { force: true }).catch(() => undefined);
  }
}
