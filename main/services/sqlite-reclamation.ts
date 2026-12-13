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

/** At most 128 free pages per lifecycle pass, outside application transactions. */
export function reclaimSqlitePages(database: DatabaseSync): void {
  try {
    database.exec("PRAGMA incremental_vacuum(128)");
  } catch {
    // Housekeeping cannot fail a committed write or prevent closing a handle.
    // A busy connection can try again on its next open/close.
  }
}

export interface OfflineAutoVacuumConversionResult {
  converted: boolean;
  reason: "missing" | "already_incremental" | "skipped_precheck" | "converted";
}

/**
 * Safely convert a legacy SQLite database created without `auto_vacuum=INCREMENTAL`
 * while the database is offline (no active writer/harness holding it open).
 *
 * Performs `PRAGMA auto_vacuum=INCREMENTAL; VACUUM;` on a verified staging copy,
 * runs `PRAGMA integrity_check`, and atomically swaps it into place while keeping
 * a rollback backup until the swap completes.
 */
export async function convertSqliteToIncrementalAutoVacuum(
  filePath: string,
  options: { canConvert?: (database: DatabaseSync) => boolean } = {},
): Promise<OfflineAutoVacuumConversionResult> {
  if (!existsSync(filePath)) {
    return { converted: false, reason: "missing" };
  }

  const source = new DatabaseSync(filePath);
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
    // Flush WAL into the main database file so the staging copy is complete.
    source.exec("PRAGMA wal_checkpoint(TRUNCATE)");
  } finally {
    source.close();
  }

  const token = randomUUID().slice(0, 8);
  const stagingPath = `${filePath}.incremental-${token}.tmp`;
  const backupPath = `${filePath}.pre-incremental-${token}.bak`;
  const dir = path.dirname(filePath);

  try {
    await fs.copyFile(filePath, stagingPath, fs.constants.COPYFILE_EXCL);
    await fs.chmod(stagingPath, 0o600).catch(() => undefined);

    const staged = new DatabaseSync(stagingPath);
    try {
      staged.exec("PRAGMA auto_vacuum=INCREMENTAL");
      staged.exec("VACUUM");
      const modeRow = staged.prepare("PRAGMA auto_vacuum").get() as
        | { auto_vacuum: number }
        | undefined;
      if (Number(modeRow?.auto_vacuum) !== 2) {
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

    await fs.rename(filePath, backupPath);
    try {
      await fs.rename(stagingPath, filePath);
    } catch (swapError) {
      await fs.rename(backupPath, filePath).catch(() => undefined);
      throw swapError;
    }

    // Remove stale WAL/SHM sidecars from the pre-conversion file.
    for (const suffix of ["-wal", "-shm"]) {
      await fs.rm(`${filePath}${suffix}`, { force: true }).catch(() => undefined);
    }
    await syncDirectory(dir).catch(() => undefined);
    await fs.rm(backupPath, { force: true }).catch(() => undefined);
    return { converted: true, reason: "converted" };
  } finally {
    await fs.rm(stagingPath, { force: true }).catch(() => undefined);
  }
}
