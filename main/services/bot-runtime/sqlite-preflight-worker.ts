/**
 * Off-thread SQLite startup integrity check worker.
 *
 * Runs as a standalone Node `worker_threads` module (bundled into
 * `build/main/sqlite-preflight-worker.js` for Electron/ASAR and
 * `dist/app/sqlite-preflight-worker.js` for CLI, or loaded directly from `.ts`
 * under `tsx`). Opens a Bot's `session.sqlite` read-only and executes
 * `PRAGMA quick_check(20)` so startup scans never block the main thread.
 *
 * Imports only Node built-ins so it has no external runtime dependencies.
 */
import { DatabaseSync } from "node:sqlite";
import { parentPort, workerData } from "node:worker_threads";

const DEFAULT_MAX_ERRORS = 20;
const DEFAULT_BUSY_TIMEOUT_MS = 2_000;

interface PreflightWorkerInput {
  dbPath: string;
  maxErrors?: number;
  busyTimeoutMs?: number;
}

type PreflightWorkerMessage =
  | { ok: true }
  | { ok: false; kind: "corrupt"; reason: string; errcode?: number }
  | { ok: false; kind: "error"; message: string; code?: string; errcode?: number };

function isCorruptionError(error: unknown): { corrupt: boolean; errcode?: number; code?: string } {
  if (error === null || typeof error !== "object") return { corrupt: false };
  const candidate = error as { code?: unknown; errcode?: unknown; message?: unknown };
  const errcode = typeof candidate.errcode === "number" ? candidate.errcode : undefined;
  const code = typeof candidate.code === "string" ? candidate.code : undefined;
  if (errcode === 11 || errcode === 26) {
    return { corrupt: true, errcode, ...(code === undefined ? {} : { code }) };
  }
  const corruptMessage =
    typeof candidate.message === "string" &&
    /file is not a database|database disk image is malformed/iu.test(candidate.message);
  return {
    corrupt: corruptMessage,
    ...(errcode === undefined ? {} : { errcode }),
    ...(code === undefined ? {} : { code }),
  };
}

function runCheck(input: PreflightWorkerInput): PreflightWorkerMessage {
  const maxErrors =
    typeof input.maxErrors === "number" && Number.isInteger(input.maxErrors) && input.maxErrors > 0
      ? input.maxErrors
      : DEFAULT_MAX_ERRORS;
  const busyTimeoutMs =
    typeof input.busyTimeoutMs === "number" &&
    Number.isFinite(input.busyTimeoutMs) &&
    input.busyTimeoutMs >= 0
      ? Math.trunc(input.busyTimeoutMs)
      : DEFAULT_BUSY_TIMEOUT_MS;

  let database: DatabaseSync | undefined;
  try {
    database = new DatabaseSync(input.dbPath, { readOnly: true, timeout: busyTimeoutMs });
    const rows = database.prepare(`PRAGMA quick_check(${maxErrors})`).all() as Array<{
      quick_check?: unknown;
    }>;
    if (rows.length === 1 && rows[0]?.quick_check === "ok") {
      return { ok: true };
    }
    const details = rows
      .map((row) =>
        typeof row?.quick_check === "string" ? row.quick_check : String(row?.quick_check ?? ""),
      )
      .filter((text) => text.length > 0)
      .join("; ");
    return {
      ok: false,
      kind: "corrupt",
      reason: details || "PRAGMA quick_check failed",
    };
  } catch (error) {
    const info = isCorruptionError(error);
    const message = error instanceof Error ? error.message : String(error);
    if (info.corrupt) {
      return {
        ok: false,
        kind: "corrupt",
        reason: message,
        ...(info.errcode === undefined ? {} : { errcode: info.errcode }),
      };
    }
    return {
      ok: false,
      kind: "error",
      message,
      ...(info.code === undefined ? {} : { code: info.code }),
      ...(info.errcode === undefined ? {} : { errcode: info.errcode }),
    };
  } finally {
    try {
      database?.close();
    } catch {
      // Closing a failed or corrupt handle must not mask the check result.
    }
  }
}

const input = workerData as PreflightWorkerInput | undefined;
if (!input || typeof input.dbPath !== "string" || input.dbPath.length === 0) {
  parentPort?.postMessage({
    ok: false,
    kind: "error",
    message: "Missing dbPath for SQLite preflight check.",
  } satisfies PreflightWorkerMessage);
} else {
  parentPort?.postMessage(runCheck(input));
}
