import { randomUUID } from "node:crypto";
import type { Stats } from "node:fs";
import {
  chmodSync,
  closeSync,
  constants,
  existsSync,
  fstatSync,
  linkSync,
  lstatSync,
  openSync,
  readdirSync,
  realpathSync,
  unlinkSync,
} from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { syncDirectory } from "./durable-fs.js";
import {
  PiVerificationStore,
  VERIFICATION_RETENTION_MS,
  verificationIdentity,
  verificationSnapshot,
} from "./pi-verification-store.js";
import { ensurePrivateDirectory } from "./private-storage.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { configureSqliteWalConnection } from "./sqlite-connection.js";
import { initializeSqliteReclamation, reclaimSqlitePages } from "./sqlite-reclamation.js";
import { WorkflowEvidenceStore } from "./workflow-evidence-store.js";
import { toolOutputScope } from "./tool-output-store.js";
import {
  MAX_PI_RUNTIME_EFFECTS,
  MAX_PI_RUNTIME_OPERATIONS,
  digestPiRuntimeEffectArguments,
  isPiRuntimeEffectTerminal,
  isSafePiRuntimeIdentity,
  parseDurablePiRuntimeEffectDatabase,
  parseDurablePiRuntimeEffectOwner,
  parseStartPiRuntimeOperationInput,
  piRuntimeTerminalDigest,
  snapshotPiRuntimeEffectArguments,
  type DurablePiRuntimeEffect,
  type DurablePiRuntimeEffectDatabase,
  type DurablePiRuntimeEffectOwner,
  type DurablePiRuntimeEffectState,
  type DurablePiRuntimeOperation,
  type DurablePiRuntimeOperationState,
  type FinishPiRuntimeEffectInput,
  type PiRuntimeJson,
  type PreparePiRuntimeEffectInput,
  type StartPiRuntimeOperationInput,
} from "./pi-runtime-effect-core.js";
import { piRuntimeReplayPolicy, type PiRuntimeReplayPolicy } from "./pi-runtime-tool.js";

const DEFAULT_SQLITE_FILENAME = "pi-runtime-effects-v1.sqlite";
const DEFAULT_LEGACY_FILENAME = "pi-runtime-effects.json";
const MAX_STORE_BYTES = 8 * 1024 * 1024;
const STORE_WRITE_HEADROOM_BYTES = 256 * 1024;
const STARTUP_CANCELLED = piRuntimeTerminalDigest("startup_cancelled_before_dispatch");
const STARTUP_UNKNOWN = piRuntimeTerminalDigest("startup_never_replay_outcome_unknown");
const STARTUP_INTERRUPTED = piRuntimeTerminalDigest("startup_safe_replay_not_resumed");
const EXPLICIT_CANCELLED = piRuntimeTerminalDigest("cancelled_before_dispatch");
const TERMINAL_WRITE_UNKNOWN = piRuntimeTerminalDigest("terminal_persistence_failed_unknown");

/** SQLITE_CORRUPT (11) and SQLITE_NOTADB (26) indicate a damaged database file. */
const DAMAGED_SQLITE_CODES = new Set([11, 26]);
/** Primary SQLite result codes that mean storage is unavailable rather than damaged. */
const UNAVAILABLE_SQLITE_CODES: Readonly<Record<number, string>> = {
  5: "SQLITE_BUSY",
  8: "SQLITE_READONLY",
  10: "SQLITE_IOERR",
  13: "SQLITE_FULL",
  14: "SQLITE_CANTOPEN",
};
const MIGRATION_TEMP_STALE_MS = 5 * 60 * 1000;

const SCHEMA_SQL = `
  CREATE TABLE metadata (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL CHECK (revision >= 0)
  );
  CREATE TABLE operations (
    operation_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    lane TEXT NOT NULL CHECK (lane IN ('foreground', 'child')),
    contribution_revision INTEGER NOT NULL CHECK (contribution_revision >= 0),
    state TEXT NOT NULL CHECK (state IN ('running', 'completed', 'app_cancelled', 'provider_failed', 'host_failed', 'interrupted')),
    started_at REAL NOT NULL CHECK (started_at >= 0),
    updated_at REAL NOT NULL CHECK (updated_at >= started_at)
  );
  CREATE INDEX operations_by_chat ON operations(chat_id);
  CREATE INDEX operations_by_updated_at ON operations(updated_at, operation_id);
  CREATE INDEX operations_running ON operations(state) WHERE state = 'running';
  CREATE TABLE effects (
    effect_id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL REFERENCES operations(operation_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    chat_id TEXT NOT NULL,
    lane TEXT NOT NULL CHECK (lane IN ('foreground', 'child')),
    turn_id TEXT NOT NULL,
    tool_call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    replay TEXT NOT NULL CHECK (replay IN ('safe', 'never')),
    state TEXT NOT NULL CHECK (state IN ('prepared', 'dispatch_started', 'completed', 'remote_error', 'cancelled_before_dispatch', 'unknown', 'interrupted')),
    argument_digest TEXT NOT NULL,
    arguments_json TEXT,
    prepared_at REAL NOT NULL CHECK (prepared_at >= 0),
    updated_at REAL NOT NULL CHECK (updated_at >= prepared_at),
    terminal_digest TEXT,
    recovery_recorded_at REAL CHECK (recovery_recorded_at IS NULL OR recovery_recorded_at >= updated_at),
    UNIQUE (operation_id, turn_id, tool_call_id),
    CHECK ((replay = 'never' AND arguments_json IS NULL) OR (replay = 'safe' AND arguments_json IS NOT NULL)),
    CHECK (
      (state IN ('prepared', 'dispatch_started') AND terminal_digest IS NULL) OR
      (state NOT IN ('prepared', 'dispatch_started') AND terminal_digest IS NOT NULL)
    )
  );
  CREATE INDEX effects_by_chat ON effects(chat_id);
  CREATE INDEX effects_by_operation ON effects(operation_id);
  CREATE INDEX effects_unrecorded_by_operation
    ON effects(operation_id)
    WHERE state <> 'cancelled_before_dispatch' AND recovery_recorded_at IS NULL;
  CREATE INDEX effects_active_state
    ON effects(state)
    WHERE state IN ('prepared', 'dispatch_started');
  PRAGMA user_version = 1;
`;

export interface PiRuntimeEffectStoreOptions {
  root?: () => string;
  filename?: string;
  legacyFilename?: string;
  now?: () => number;
  /** Test seam invoked during initialize() before opening storage. */
  beforeInitialize?: () => Promise<void> | void;
  /** Test seam invoked immediately before committing a SQLite write transaction. */
  beforeCommit?: () => void;
}

class QuarantineError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "QuarantineError";
  }
}

interface OperationRow {
  operation_id: string;
  run_id: string;
  session_id: string;
  chat_id: string;
  lane: "foreground" | "child";
  contribution_revision: number;
  state: DurablePiRuntimeOperationState;
  started_at: number;
  updated_at: number;
}

interface EffectRow {
  effect_id: string;
  operation_id: string;
  run_id: string;
  session_id: string;
  chat_id: string;
  lane: "foreground" | "child";
  turn_id: string;
  tool_call_id: string;
  tool_name: string;
  replay: PiRuntimeReplayPolicy;
  state: DurablePiRuntimeEffectState;
  argument_digest: string;
  arguments_json: string | null;
  prepared_at: number;
  updated_at: number;
  terminal_digest: string | null;
  recovery_recorded_at: number | null;
}

function rowToOperation(row: OperationRow): DurablePiRuntimeOperation {
  return {
    version: 1,
    operationId: row.operation_id,
    runId: row.run_id,
    sessionId: row.session_id,
    chatId: row.chat_id,
    lane: row.lane,
    contributionRevision: Number(row.contribution_revision),
    state: row.state,
    startedAt: Number(row.started_at),
    updatedAt: Number(row.updated_at),
  };
}

function rowToEffect(row: EffectRow): DurablePiRuntimeEffect {
  if ((row.replay === "safe") !== (row.arguments_json !== null)) {
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
  let argumentsValue: PiRuntimeJson | undefined;
  if (row.arguments_json !== null) {
    try {
      const snapshot = snapshotPiRuntimeEffectArguments(JSON.parse(row.arguments_json));
      if (snapshot.digest !== row.argument_digest) {
        throw new Error("Pi runtime effect argument digest mismatch.");
      }
      argumentsValue = snapshot.value;
    } catch {
      throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
    }
  }
  return {
    version: 1,
    effectId: row.effect_id,
    operationId: row.operation_id,
    runId: row.run_id,
    sessionId: row.session_id,
    chatId: row.chat_id,
    lane: row.lane,
    turnId: row.turn_id,
    toolCallId: row.tool_call_id,
    toolName: row.tool_name,
    replay: row.replay,
    state: row.state,
    argumentDigest: row.argument_digest,
    ...(argumentsValue !== undefined ? { arguments: argumentsValue } : {}),
    preparedAt: Number(row.prepared_at),
    updatedAt: Number(row.updated_at),
    ...(row.terminal_digest !== null ? { terminalDigest: row.terminal_digest } : {}),
    ...(row.recovery_recorded_at !== null
      ? { recoveryRecordedAt: Number(row.recovery_recorded_at) }
      : {}),
  };
}

function ownerMatches(effect: DurablePiRuntimeEffect, owner: DurablePiRuntimeEffectOwner): boolean {
  return (
    effect.effectId === owner.effectId &&
    effect.operationId === owner.operationId &&
    effect.runId === owner.runId &&
    effect.chatId === owner.chatId
  );
}

function operationMatches(
  operation: DurablePiRuntimeOperation,
  input: StartPiRuntimeOperationInput,
): boolean {
  return (
    operation.operationId === input.operationId &&
    operation.runId === input.runId &&
    operation.sessionId === input.sessionId &&
    operation.chatId === input.chatId &&
    operation.lane === input.lane &&
    operation.contributionRevision === input.contributionRevision
  );
}

function sqlitePrimaryCode(error: unknown): number | undefined {
  const sqlite = error as { code?: unknown; errcode?: unknown };
  if (sqlite?.code !== "ERR_SQLITE_ERROR" || typeof sqlite.errcode !== "number") {
    return undefined;
  }
  return sqlite.errcode & 0xff;
}

function isDamagedSqliteError(error: unknown): boolean {
  const code = sqlitePrimaryCode(error);
  return code !== undefined && DAMAGED_SQLITE_CODES.has(code);
}

class StorageUnavailableError extends Error {
  constructor(
    readonly sqliteCode: number | undefined,
    readonly sqliteName: string,
    detail: string,
  ) {
    super(
      sqliteCode === undefined
        ? `Pi runtime effect storage is unavailable (${sqliteName}): ${detail}`
        : `Pi runtime effect storage is unavailable (${sqliteName}, SQLite code ${sqliteCode}): ${detail}`,
    );
    this.name = "StorageUnavailableError";
  }
}

function isOwned(info: Stats): boolean {
  return !process.getuid || info.uid === process.getuid();
}

function lstatIfPresent(target: string): Stats | null {
  try {
    return lstatSync(target);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
}

function privateFileInfo(target: string): Stats {
  const info = lstatIfPresent(target);
  if (!info || info.isSymbolicLink() || !info.isFile() || info.nlink !== 1 || !isOwned(info)) {
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
  return info;
}

function assertPrivateFile(target: string): Stats {
  const info = privateFileInfo(target);
  chmodSync(target, 0o600);
  return info;
}

function sweepStaleMigrationFiles(root: string, dbPath: string): void {
  const prefix = `.${path.basename(dbPath)}.migrating-`;
  let entries: string[];
  try {
    entries = readdirSync(root);
  } catch {
    return;
  }
  const cutoff = Date.now() - MIGRATION_TEMP_STALE_MS;
  for (const entry of entries) {
    if (!entry.startsWith(prefix)) continue;
    const target = path.join(root, entry);
    try {
      const info = lstatSync(target);
      if (!info.isDirectory() && info.mtimeMs <= cutoff) unlinkIfPresent(target);
    } catch {
      // A concurrently removed staging file needs no sweep.
    }
  }
}

function removeStaleSqliteSidecars(dbPath: string): void {
  for (const suffix of ["-wal", "-shm", "-journal"]) unlinkIfPresent(dbPath + suffix);
}

function checkpointAndReclaim(db: DatabaseSync, mode: "PASSIVE" | "TRUNCATE" = "PASSIVE"): void {
  try {
    db.exec(`PRAGMA wal_checkpoint(${mode})`);
  } catch {
    // Housekeeping cannot fail a committed write or prevent closing a handle.
  }
  reclaimSqlitePages(db);
}

function createStatements(db: DatabaseSync) {
  return {
    bumpRevision: db.prepare("UPDATE metadata SET revision = revision + 1 WHERE id = 1"),
    countOperations: db.prepare("SELECT COUNT(*) AS count FROM operations"),
    countEffects: db.prepare("SELECT COUNT(*) AS count FROM effects"),
    liveDatabaseBytes: db.prepare(
      "SELECT ((SELECT page_count FROM pragma_page_count) - (SELECT freelist_count FROM pragma_freelist_count)) * (SELECT page_size FROM pragma_page_size) AS bytes",
    ),
    findPrunableOperation: db.prepare(
      `SELECT o.operation_id
       FROM operations o
       WHERE o.state <> 'running'
         AND NOT EXISTS (
           SELECT 1 FROM effects e
           WHERE e.operation_id = o.operation_id
             AND e.state <> 'cancelled_before_dispatch'
             AND e.recovery_recorded_at IS NULL
         )
       ORDER BY o.updated_at ASC, o.operation_id ASC
       LIMIT 1`,
    ),
    deleteOperationById: db.prepare("DELETE FROM operations WHERE operation_id = ?"),
    getOperationById: db.prepare("SELECT * FROM operations WHERE operation_id = ?"),
    insertOperation: db.prepare(
      `INSERT INTO operations (
         operation_id, run_id, session_id, chat_id, lane, contribution_revision, state, started_at, updated_at
       ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    ),
    updateOperationState: db.prepare(
      "UPDATE operations SET state = ?, updated_at = ? WHERE operation_id = ?",
    ),
    listOperationsByChat: db.prepare(
      "SELECT * FROM operations WHERE chat_id = ? ORDER BY rowid ASC",
    ),
    listPendingReceiptOperations: db.prepare(
      "SELECT * FROM operations WHERE state <> 'running' AND updated_at > ? ORDER BY rowid ASC",
    ),
    listRunningOperationsByChat: db.prepare(
      "SELECT operation_id FROM operations WHERE chat_id = ? AND state = 'running'",
    ),
    listDistinctOperationChats: db.prepare("SELECT DISTINCT chat_id FROM operations"),
    deleteOperationsByChat: db.prepare("DELETE FROM operations WHERE chat_id = ?"),
    getEffectById: db.prepare("SELECT * FROM effects WHERE effect_id = ?"),
    hasEffectByToolCall: db.prepare(
      "SELECT 1 FROM effects WHERE operation_id = ? AND turn_id = ? AND tool_call_id = ? LIMIT 1",
    ),
    insertEffect: db.prepare(
      `INSERT INTO effects (
         effect_id, operation_id, run_id, session_id, chat_id, lane, turn_id, tool_call_id,
         tool_name, replay, state, argument_digest, arguments_json, prepared_at, updated_at,
         terminal_digest, recovery_recorded_at
       ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    ),
    transitionEffectState: db.prepare(
      "UPDATE effects SET state = ?, updated_at = ?, terminal_digest = ? WHERE effect_id = ?",
    ),
    updateEffectTerminalForOperation: db.prepare(
      "UPDATE effects SET state = ?, updated_at = ?, terminal_digest = ? WHERE effect_id = ? AND operation_id = ?",
    ),
    markEffectRecoveryRecorded: db.prepare(
      "UPDATE effects SET state = ?, updated_at = ?, terminal_digest = ?, recovery_recorded_at = ? WHERE effect_id = ?",
    ),
    hasUnsettledEffectForOperation: db.prepare(
      "SELECT 1 FROM effects WHERE operation_id = ? AND state IN ('prepared', 'dispatch_started') LIMIT 1",
    ),
    listNonTerminalEffectsByOperation: db.prepare(
      "SELECT effect_id FROM effects WHERE operation_id = ? AND state IN ('prepared', 'dispatch_started')",
    ),
    listNonTerminalEffectsByChat: db.prepare(
      "SELECT effect_id FROM effects WHERE chat_id = ? AND state IN ('prepared', 'dispatch_started')",
    ),
    listEffectsByChat: db.prepare("SELECT * FROM effects WHERE chat_id = ? ORDER BY rowid ASC"),
    acknowledgeForegroundChatEffects: db.prepare(
      `UPDATE effects
       SET recovery_recorded_at = MAX(updated_at, ?)
       WHERE chat_id = ?
         AND lane = 'foreground'
         AND recovery_recorded_at IS NULL
         AND state IN ('completed', 'remote_error', 'unknown', 'interrupted')`,
    ),
    acknowledgeForegroundRunEffects: db.prepare(
      `UPDATE effects
       SET recovery_recorded_at = MAX(updated_at, ?)
       WHERE chat_id = ?
         AND run_id = ?
         AND lane = 'foreground'
         AND recovery_recorded_at IS NULL
         AND state IN ('completed', 'remote_error', 'unknown', 'interrupted')`,
    ),
    deleteEffectsByChat: db.prepare("DELETE FROM effects WHERE chat_id = ?"),
    recoverPreparedEffects: db.prepare(
      `UPDATE effects
       SET state = 'cancelled_before_dispatch',
           updated_at = MAX(updated_at, ?),
           terminal_digest = ?,
           recovery_recorded_at = CASE
             WHEN recovery_recorded_at IS NULL THEN NULL
             ELSE MAX(recovery_recorded_at, MAX(updated_at, ?))
           END
       WHERE state = 'prepared'`,
    ),
    recoverNeverDispatchedEffects: db.prepare(
      `UPDATE effects
       SET state = 'unknown',
           updated_at = MAX(updated_at, ?),
           terminal_digest = ?,
           recovery_recorded_at = CASE
             WHEN recovery_recorded_at IS NULL THEN NULL
             ELSE MAX(recovery_recorded_at, MAX(updated_at, ?))
           END
       WHERE state = 'dispatch_started' AND replay = 'never'`,
    ),
    recoverSafeDispatchedEffects: db.prepare(
      `UPDATE effects
       SET state = 'interrupted',
           updated_at = MAX(updated_at, ?),
           terminal_digest = ?,
           recovery_recorded_at = CASE
             WHEN recovery_recorded_at IS NULL THEN NULL
             ELSE MAX(recovery_recorded_at, MAX(updated_at, ?))
           END
       WHERE state = 'dispatch_started' AND replay = 'safe'`,
    ),
    recoverRunningOperations: db.prepare(
      `UPDATE operations
       SET state = 'interrupted',
           updated_at = MAX(updated_at, ?)
       WHERE state = 'running'`,
    ),
  };
}

type Statements = ReturnType<typeof createStatements>;

function unlinkIfPresent(filePath: string): void {
  try {
    unlinkSync(filePath);
  } catch {
    // Best-effort cleanup of staged migration temp files.
  }
}

async function readLegacyDatabase(legacyPath: string): Promise<DurablePiRuntimeEffectDatabase> {
  let info;
  try {
    info = lstatSync(legacyPath);
  } catch {
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
  const owned = !process.getuid || info.uid === process.getuid();
  if (info.isSymbolicLink() || !info.isFile() || info.nlink !== 1 || !owned) {
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
  let parsed: unknown;
  try {
    const bytes = await readRegularFile(legacyPath, MAX_STORE_BYTES, {
      exclusiveIdentity: { device: String(info.dev), inode: String(info.ino) },
    });
    parsed = JSON.parse(decodeUtf8(bytes));
  } catch {
    throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
  }
  const database = parseDurablePiRuntimeEffectDatabase(parsed);
  if (!database) {
    throw new QuarantineError(
      "Pi runtime effect storage has an unsupported shape and was preserved.",
    );
  }
  return database;
}

/** Returns true when this call published the database, false when another writer won. */
async function stageLegacyDatabase(
  root: string,
  dbPath: string,
  legacy: DurablePiRuntimeEffectDatabase,
): Promise<boolean> {
  const tempPath = path.join(root, `.${path.basename(dbPath)}.migrating-${randomUUID()}`);
  const fd = openSync(
    tempPath,
    constants.O_CREAT | constants.O_EXCL | constants.O_RDWR | constants.O_NOFOLLOW,
    0o600,
  );
  closeSync(fd);
  let tempDb: DatabaseSync | undefined;
  try {
    tempDb = new DatabaseSync(tempPath);
    tempDb.exec("PRAGMA busy_timeout=100;");
    initializeSqliteReclamation(tempDb);
    tempDb.exec(
      "PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;",
    );
    tempDb.exec("BEGIN IMMEDIATE;");
    try {
      tempDb.exec(SCHEMA_SQL);
      tempDb.prepare("INSERT INTO metadata (id, revision) VALUES (1, ?)").run(legacy.revision);
      const insertOperation = tempDb.prepare(
        `INSERT INTO operations (
           operation_id, run_id, session_id, chat_id, lane, contribution_revision, state, started_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      for (const op of legacy.operations) {
        insertOperation.run(
          op.operationId,
          op.runId,
          op.sessionId,
          op.chatId,
          op.lane,
          op.contributionRevision,
          op.state,
          op.startedAt,
          op.updatedAt,
        );
      }
      const insertEffect = tempDb.prepare(
        `INSERT INTO effects (
           effect_id, operation_id, run_id, session_id, chat_id, lane, turn_id, tool_call_id,
           tool_name, replay, state, argument_digest, arguments_json, prepared_at, updated_at,
           terminal_digest, recovery_recorded_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      );
      for (const eff of legacy.effects) {
        insertEffect.run(
          eff.effectId,
          eff.operationId,
          eff.runId,
          eff.sessionId,
          eff.chatId,
          eff.lane,
          eff.turnId,
          eff.toolCallId,
          eff.toolName,
          eff.replay,
          eff.state,
          eff.argumentDigest,
          eff.arguments !== undefined ? JSON.stringify(eff.arguments) : null,
          eff.preparedAt,
          eff.updatedAt,
          eff.terminalDigest ?? null,
          eff.recoveryRecordedAt ?? null,
        );
      }
      tempDb.exec("COMMIT;");
    } catch (error) {
      try {
        tempDb.exec("ROLLBACK;");
      } catch {
        // SQLite may have already rolled back.
      }
      throw error;
    }
    tempDb.close();
    tempDb = undefined;
    chmodSync(tempPath, 0o600);
    try {
      // Exclusive publication: a concurrent initializer's database is never
      // replaced out from under its open connection.
      linkSync(tempPath, dbPath);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") {
        unlinkIfPresent(tempPath);
        return false;
      }
      throw error;
    }
    unlinkIfPresent(tempPath);
    await syncDirectory(root);
    return true;
  } catch (error) {
    if (tempDb) {
      try {
        tempDb.close();
      } catch {
        // Best-effort close on failed migration.
      }
    }
    unlinkIfPresent(tempPath);
    unlinkIfPresent(`${tempPath}-journal`);
    unlinkIfPresent(`${tempPath}-wal`);
    unlinkIfPresent(`${tempPath}-shm`);
    throw error;
  }
}

/**
 * Process-owned durable effect evidence for both foreground and child Pi runs.
 * It stores replay arguments only for explicitly safe tools and never retries an
 * effect by itself; operation resumption remains a harness policy decision.
 */
export class PiRuntimeEffectStore {
  readonly verification: PiVerificationStore;
  readonly workflowEvidence: WorkflowEvidenceStore;
  private readonly rootResolver?: () => string;
  private readonly filename: string;
  private readonly legacyFilename: string;
  private readonly now: () => number;
  private readonly beforeInitialize?: () => Promise<void> | void;
  private readonly beforeCommit?: () => void;
  private readonly localUnknown = new Map<string, DurablePiRuntimeEffect>();
  private db?: DatabaseSync;
  private sql?: Statements;
  private initialized = false;
  private initialization?: Promise<void>;
  private quarantinedError?: Error;
  private receiptCatchUp: Promise<void> = Promise.resolve();
  private storageIdentity?: {
    rootPath: string;
    canonicalRootPath: string;
    root: { dev: number; ino: number };
    canonicalRoot: { dev: number; ino: number };
    dbPath: string;
    db: { dev: number; ino: number };
  };

  constructor(options: PiRuntimeEffectStoreOptions) {
    this.rootResolver = options.root;
    this.filename = options.filename ?? DEFAULT_SQLITE_FILENAME;
    this.legacyFilename = options.legacyFilename ?? DEFAULT_LEGACY_FILENAME;
    this.now = options.now ?? Date.now;
    this.beforeInitialize = options.beforeInitialize;
    this.beforeCommit = options.beforeCommit;
    this.verification = new PiVerificationStore(options.root, this.now);
    this.workflowEvidence = new WorkflowEvidenceStore(this.verification, options.root, this.now);
  }

  private async resolveRoot(): Promise<string> {
    return this.rootResolver
      ? this.rootResolver()
      : (await import("../platform.js")).app.getPath("userData");
  }

  private currentTime(): number {
    const value = this.now();
    if (!Number.isFinite(value) || value < 0) throw new Error("Invalid Pi effect-store clock.");
    return value;
  }

  private requireReady(): { db: DatabaseSync; sql: Statements } {
    if (!this.initialized || !this.db || !this.sql) {
      throw new Error("Pi runtime effect storage is not initialized.");
    }
    return { db: this.db, sql: this.sql };
  }

  private assertStorageIdentity(): void {
    const identity = this.storageIdentity;
    if (!identity) {
      throw new QuarantineError("Pi runtime effect storage changed while open and was preserved.");
    }
    try {
      const root = lstatSync(identity.rootPath);
      const canonicalRoot = lstatSync(identity.canonicalRootPath);
      const db = lstatSync(identity.dbPath);
      if (
        root.dev !== identity.root.dev ||
        root.ino !== identity.root.ino ||
        canonicalRoot.dev !== identity.canonicalRoot.dev ||
        canonicalRoot.ino !== identity.canonicalRoot.ino ||
        !canonicalRoot.isDirectory() ||
        db.dev !== identity.db.dev ||
        db.ino !== identity.db.ino ||
        db.isSymbolicLink() ||
        !db.isFile() ||
        db.nlink !== 1 ||
        !isOwned(db)
      ) {
        throw new QuarantineError(
          "Pi runtime effect storage changed while open and was preserved.",
        );
      }
      for (const suffix of ["-wal", "-shm"]) {
        let sidecar: Stats | null;
        try {
          sidecar = lstatSync(identity.dbPath + suffix);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
          throw error;
        }
        if (
          sidecar.isSymbolicLink() ||
          !sidecar.isFile() ||
          sidecar.nlink !== 1 ||
          !isOwned(sidecar)
        ) {
          throw new QuarantineError(
            "Pi runtime effect storage changed while open and was preserved.",
          );
        }
      }
    } catch (error) {
      if (error instanceof QuarantineError) throw error;
      throw new QuarantineError("Pi runtime effect storage changed while open and was preserved.");
    }
  }

  private transaction<T>(body: (sql: Statements, db: DatabaseSync) => T): T {
    const { db, sql } = this.requireReady();
    this.assertStorageIdentity();
    db.exec("BEGIN IMMEDIATE");
    try {
      const result = body(sql, db);
      this.assertStorageIdentity();
      this.beforeCommit?.();
      db.exec("COMMIT");
      return result;
    } catch (error) {
      try {
        db.exec("ROLLBACK");
      } catch {
        // SQLite may have already rolled back.
      }
      throw error;
    }
  }

  private pruneOneTerminalOperation(sql: Statements): boolean {
    const candidate = sql.findPrunableOperation.get() as { operation_id: string } | undefined;
    if (!candidate) return false;
    sql.deleteOperationById.run(candidate.operation_id);
    return true;
  }

  private pruneToWritableSize(sql: Statements): void {
    const ceiling = MAX_STORE_BYTES - STORE_WRITE_HEADROOM_BYTES;
    while (Number((sql.liveDatabaseBytes.get() as { bytes: number }).bytes) > ceiling) {
      if (!this.pruneOneTerminalOperation(sql)) {
        throw new Error("Pi runtime effect history is at byte capacity.");
      }
    }
  }

  async initialize(): Promise<void> {
    if (this.initialized) return;
    if (this.quarantinedError) throw this.quarantinedError;
    // Every caller must cross the same startup boundary. A second recovery
    // sweep must never interrupt work admitted by the first caller.
    this.initialization ??= this.initializeOnce().catch((error) => {
      if (error instanceof QuarantineError) {
        this.quarantinedError = error;
      }
      // Transient recovery-write failures may retry. Corrupt/unsafe snapshots
      // stay quarantined on this instance; repair requires a fresh store.
      this.initialization = undefined;
      throw error;
    });
    await this.initialization;
  }

  private async initializeOnce(): Promise<void> {
    await this.beforeInitialize?.();
    const root = await this.resolveRoot();
    try {
      // The profile root may be an owned symlink (for example from a dotfile
      // manager); this helper verifies ownership/ancestors and hardens the target.
      ensurePrivateDirectory(root);
    } catch {
      throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
    }
    const canonicalRoot = realpathSync(root);
    const rootInfo = lstatSync(root);
    const canonicalRootInfo = lstatSync(canonicalRoot);

    const dbPath = path.join(root, this.filename);
    const legacyPath = path.join(root, this.legacyFilename);

    sweepStaleMigrationFiles(root, dbPath);

    const dbExists = lstatIfPresent(dbPath) !== null;
    if (!dbExists) removeStaleSqliteSidecars(dbPath);

    const legacyInfo = lstatIfPresent(legacyPath);
    const legacyExists = legacyInfo !== null;
    if (!dbExists) {
      if (legacyExists) {
        const legacyDatabase = await readLegacyDatabase(legacyPath);
        await stageLegacyDatabase(root, dbPath, legacyDatabase);
      }
    } else if (legacyExists) {
      // The migration is one-way. A legacy file beside SQLite (for example one a
      // downgraded build wrote) has no authority; validate it before removing it.
      privateFileInfo(legacyPath);
    }

    let fd: number;
    try {
      fd = openSync(dbPath, constants.O_CREAT | constants.O_RDWR | constants.O_NOFOLLOW, 0o600);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ELOOP") {
        throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
      }
      if (code === "EACCES" || code === "EPERM" || code === "EROFS" || code === "ENOSPC") {
        throw new StorageUnavailableError(
          undefined,
          code,
          error instanceof Error ? error.message : String(error),
        );
      }
      throw error;
    }
    let openedInfo: Stats;
    try {
      openedInfo = fstatSync(fd);
      if (!openedInfo.isFile() || openedInfo.nlink !== 1 || !isOwned(openedInfo)) {
        throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
      }
    } finally {
      closeSync(fd);
    }
    const dbInfo = assertPrivateFile(dbPath);
    if (dbInfo.dev !== openedInfo.dev || dbInfo.ino !== openedInfo.ino) {
      throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
    }
    for (const suffix of ["-wal", "-shm"]) {
      if (existsSync(dbPath + suffix)) assertPrivateFile(dbPath + suffix);
    }

    const db = new DatabaseSync(dbPath);
    let sql: Statements;
    try {
      let version = 0;
      configureSqliteWalConnection(db, {
        beforeWal: () => {
          version = Number(
            (db.prepare("PRAGMA user_version").get() as { user_version: number }).user_version,
          );
          if (version !== 0 && version !== 1) {
            throw new QuarantineError(
              "Pi runtime effect storage has an unsupported shape and was preserved.",
            );
          }
          if (
            version === 0 &&
            db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").get()
          ) {
            throw new QuarantineError(
              "Pi runtime effect storage has an unsupported shape and was preserved.",
            );
          }
        },
      });

      db.exec("PRAGMA secure_delete=ON; PRAGMA wal_autocheckpoint=256;");
      if (version === 0) {
        db.exec("BEGIN IMMEDIATE;");
        try {
          db.exec(SCHEMA_SQL);
          db.prepare("INSERT INTO metadata (id, revision) VALUES (1, 0)").run();
          db.exec("COMMIT;");
        } catch (error) {
          try {
            db.exec("ROLLBACK;");
          } catch {
            // SQLite may have already rolled back.
          }
          throw error;
        }
      } else {
        const tables = db
          .prepare(
            "SELECT COUNT(*) AS count FROM sqlite_master WHERE type = 'table' AND name IN ('metadata', 'operations', 'effects')",
          )
          .get() as { count: number };
        if (Number(tables.count) !== 3) {
          throw new QuarantineError(
            "Pi runtime effect storage has an unsupported shape and was preserved.",
          );
        }
        const metadata = db.prepare("SELECT revision FROM metadata WHERE id = 1").get() as
          | { revision: number }
          | undefined;
        if (!metadata || !Number.isSafeInteger(metadata.revision) || metadata.revision < 0) {
          throw new QuarantineError(
            "Pi runtime effect storage has an unsupported shape and was preserved.",
          );
        }
      }

      for (const suffix of ["-wal", "-shm"]) {
        if (existsSync(dbPath + suffix)) assertPrivateFile(dbPath + suffix);
      }

      sql = createStatements(db);
      const restartAt = this.currentTime();
      db.exec("BEGIN IMMEDIATE;");
      try {
        const cancelled = Number(
          sql.recoverPreparedEffects.run(restartAt, STARTUP_CANCELLED, restartAt).changes,
        );
        const unknown = Number(
          sql.recoverNeverDispatchedEffects.run(restartAt, STARTUP_UNKNOWN, restartAt).changes,
        );
        const interruptedEffects = Number(
          sql.recoverSafeDispatchedEffects.run(restartAt, STARTUP_INTERRUPTED, restartAt).changes,
        );
        const interruptedOperations = Number(sql.recoverRunningOperations.run(restartAt).changes);
        if (cancelled + unknown + interruptedEffects + interruptedOperations > 0) {
          sql.bumpRevision.run();
          this.beforeCommit?.();
        }
        db.exec("COMMIT;");
      } catch (error) {
        try {
          db.exec("ROLLBACK;");
        } catch {
          // SQLite may have already rolled back.
        }
        throw error;
      }

      checkpointAndReclaim(db);
      for (const suffix of ["-wal", "-shm"]) {
        if (existsSync(dbPath + suffix)) assertPrivateFile(dbPath + suffix);
      }
      if (legacyExists) {
        // Remove the legacy journal only after the validated SQLite copy is
        // durable and startup recovery has committed. A corrupt/unsafe legacy
        // file never reaches this point, so it stays preserved for quarantine.
        let removed = false;
        try {
          unlinkSync(legacyPath);
          removed = true;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
        if (removed) await syncDirectory(root);
      }
    } catch (error) {
      try {
        db.close();
      } catch {
        // Best-effort close on failed startup.
      }
      if (isDamagedSqliteError(error)) {
        throw new QuarantineError("Pi runtime effect storage is unreadable and was preserved.");
      }
      const sqliteCode = sqlitePrimaryCode(error);
      if (sqliteCode !== undefined && UNAVAILABLE_SQLITE_CODES[sqliteCode]) {
        throw new StorageUnavailableError(
          sqliteCode,
          UNAVAILABLE_SQLITE_CODES[sqliteCode]!,
          error instanceof Error ? error.message : String(error),
        );
      }
      throw error;
    }

    this.db = db;
    this.sql = sql;
    this.initialized = true;
    this.storageIdentity = {
      rootPath: root,
      canonicalRootPath: canonicalRoot,
      root: { dev: rootInfo.dev, ino: rootInfo.ino },
      canonicalRoot: { dev: canonicalRootInfo.dev, ino: canonicalRootInfo.ino },
      dbPath,
      db: { dev: dbInfo.dev, ino: dbInfo.ino },
    };

    // Terminal operations are the durable publication outbox. Retry receipts
    // lost after the effect journal committed, off the startup path: receipts
    // are private evidence and must never delay or fail runtime recovery.
    // Operations past receipt retention would only be pruned again.
    const retainedSince = this.currentTime() - VERIFICATION_RETENTION_MS;
    const pending = (
      sql.listPendingReceiptOperations.all(retainedSince) as unknown as OperationRow[]
    ).map(rowToOperation);
    this.receiptCatchUp = (async () => {
      for (const operation of pending) await this.recordOperationVerification(operation);
    })();
  }

  close(): void {
    if (!this.db) return;
    checkpointAndReclaim(this.db, "TRUNCATE");
    this.db.close();
    this.db = undefined;
    this.sql = undefined;
    this.initialized = false;
    this.initialization = undefined;
    this.storageIdentity = undefined;
  }

  /** Resolves once startup receipt catch-up has finished; failures are already absorbed. */
  settleVerificationReceipts(): Promise<void> {
    return this.receiptCatchUp;
  }

  async startOperation(value: unknown): Promise<DurablePiRuntimeOperation> {
    this.requireReady();
    const input = parseStartPiRuntimeOperationInput(value);
    if (!input) throw new Error("Invalid Pi runtime operation preparation.");
    const startedAt = this.currentTime();
    return this.transaction((sql) => {
      const existingRow = sql.getOperationById.get(input.operationId) as OperationRow | undefined;
      if (existingRow) {
        const existing = rowToOperation(existingRow);
        if (!operationMatches(existing, input)) {
          throw new Error("Pi runtime operation identity was reused.");
        }
        return existing;
      }
      while (
        Number((sql.countOperations.get() as { count: number }).count) >= MAX_PI_RUNTIME_OPERATIONS
      ) {
        if (!this.pruneOneTerminalOperation(sql)) {
          throw new Error("Pi runtime operation history is at capacity.");
        }
      }
      const operation: DurablePiRuntimeOperation = {
        version: 1,
        ...input,
        state: "running",
        startedAt,
        updatedAt: startedAt,
      };
      sql.insertOperation.run(
        operation.operationId,
        operation.runId,
        operation.sessionId,
        operation.chatId,
        operation.lane,
        operation.contributionRevision,
        operation.state,
        operation.startedAt,
        operation.updatedAt,
      );
      sql.bumpRevision.run();
      this.pruneToWritableSize(sql);
      return operation;
    });
  }

  async finishOperation(
    operationId: string,
    state: Exclude<DurablePiRuntimeOperationState, "running">,
  ): Promise<DurablePiRuntimeOperation> {
    this.requireReady();
    if (
      !isSafePiRuntimeIdentity(operationId) ||
      !["completed", "app_cancelled", "provider_failed", "host_failed", "interrupted"].includes(
        state,
      )
    ) {
      throw new Error("Invalid Pi runtime operation completion.");
    }
    const updatedAt = this.currentTime();
    const localTerminalEffects = [...this.localUnknown.values()].filter(
      (effect) => effect.operationId === operationId,
    );
    const finished = this.transaction((sql) => {
      const row = sql.getOperationById.get(operationId) as OperationRow | undefined;
      if (!row) throw new Error("Pi runtime operation was not found.");
      const operation = rowToOperation(row);
      for (const local of localTerminalEffects) {
        sql.updateEffectTerminalForOperation.run(
          local.state,
          local.updatedAt,
          local.terminalDigest ?? TERMINAL_WRITE_UNKNOWN,
          local.effectId,
          operationId,
        );
      }
      if (operation.state !== "running") {
        if (operation.state === state) {
          if (localTerminalEffects.length > 0) sql.bumpRevision.run();
          return operation;
        }
        throw new Error("Pi runtime operation is already terminal.");
      }
      if (sql.hasUnsettledEffectForOperation.get(operationId)) {
        throw new Error("Pi runtime operation has an unsettled effect.");
      }
      const next: DurablePiRuntimeOperation = {
        ...operation,
        state,
        updatedAt: Math.max(operation.updatedAt, updatedAt),
      };
      sql.updateOperationState.run(next.state, next.updatedAt, operationId);
      sql.bumpRevision.run();
      return next;
    });
    for (const effect of localTerminalEffects) this.localUnknown.delete(effect.effectId);
    await this.recordOperationVerification(finished);
    return finished;
  }

  /** Best effort: the effect journal is authoritative, so a receipt failure never fails the run. */
  private async recordOperationVerification(finished: DurablePiRuntimeOperation): Promise<void> {
    try {
      await this.publishOperationVerification(finished);
    } catch {
      // A missing receipt reads as "no evidence"; startup catch-up retries it.
    }
  }

  private async publishOperationVerification(finished: DurablePiRuntimeOperation): Promise<void> {
    await this.verification.check(
      finished.chatId,
      toolOutputScope({ runId: finished.runId, sessionId: finished.sessionId }),
      {
        checkId: verificationIdentity("check", finished.operationId),
        runId: verificationIdentity("run", finished.runId),
        turnId: verificationIdentity("turn", finished.operationId),
        artifactId: verificationIdentity("artifact", finished.operationId),
        kind: "response_ended",
        snapshot: async () => verificationSnapshot(JSON.stringify(finished)),
        observe: async () => ({
          result:
            finished.state === "completed"
              ? "passed"
              : finished.state === "app_cancelled"
                ? "not_run"
                : "inconclusive",
        }),
      },
    );
  }

  async prepareEffect(input: PreparePiRuntimeEffectInput): Promise<DurablePiRuntimeEffect> {
    this.requireReady();
    const operationInput = parseStartPiRuntimeOperationInput({
      operationId: input.operationId,
      runId: input.runId,
      sessionId: input.sessionId,
      chatId: input.chatId,
      lane: input.lane,
      contributionRevision: input.contributionRevision,
    });
    const owner = parseDurablePiRuntimeEffectOwner({
      effectId: input.effectId,
      operationId: input.operationId,
      runId: input.runId,
      chatId: input.chatId,
    });
    if (!operationInput || !owner) {
      throw new Error("Invalid Pi runtime effect preparation.");
    }
    if (
      !isSafePiRuntimeIdentity(input.turnId) ||
      !isSafePiRuntimeIdentity(input.toolCallId) ||
      !isSafePiRuntimeIdentity(input.toolName) ||
      (input.replay !== undefined && input.replay !== "safe" && input.replay !== "never")
    ) {
      throw new Error("Invalid Pi runtime effect identity.");
    }
    const replay = piRuntimeReplayPolicy(input);
    const argumentsSnapshot =
      replay === "safe" ? snapshotPiRuntimeEffectArguments(input.arguments) : undefined;
    const argumentDigest =
      argumentsSnapshot?.digest ?? digestPiRuntimeEffectArguments(input.arguments);
    const preparedAt = this.currentTime();
    return this.transaction((sql) => {
      const operationRow = sql.getOperationById.get(input.operationId) as OperationRow | undefined;
      const operation = operationRow ? rowToOperation(operationRow) : undefined;
      if (
        !operation ||
        !operationMatches(operation, operationInput) ||
        operation.state !== "running"
      ) {
        throw new Error("Pi runtime effect does not belong to an active operation.");
      }
      const existingRow = sql.getEffectById.get(input.effectId) as EffectRow | undefined;
      if (existingRow) {
        const existing = rowToEffect(existingRow);
        if (
          ownerMatches(existing, owner) &&
          existing.sessionId === input.sessionId &&
          existing.lane === input.lane &&
          existing.turnId === input.turnId &&
          existing.toolCallId === input.toolCallId &&
          existing.toolName === input.toolName &&
          existing.replay === replay &&
          existing.argumentDigest === argumentDigest
        ) {
          return existing;
        }
        throw new Error("Pi runtime effect identity was reused.");
      }
      if (sql.hasEffectByToolCall.get(input.operationId, input.turnId, input.toolCallId)) {
        throw new Error("Pi runtime tool-call identity was reused.");
      }
      while (
        Number((sql.countEffects.get() as { count: number }).count) >= MAX_PI_RUNTIME_EFFECTS
      ) {
        if (!this.pruneOneTerminalOperation(sql)) {
          throw new Error("Pi runtime effect history is at capacity.");
        }
      }
      const effect: DurablePiRuntimeEffect = {
        version: 1,
        effectId: input.effectId,
        operationId: input.operationId,
        runId: input.runId,
        sessionId: input.sessionId,
        chatId: input.chatId,
        lane: input.lane,
        turnId: input.turnId,
        toolCallId: input.toolCallId,
        toolName: input.toolName,
        replay,
        state: "prepared",
        argumentDigest,
        ...(argumentsSnapshot ? { arguments: argumentsSnapshot.value } : {}),
        preparedAt,
        updatedAt: preparedAt,
      };
      sql.insertEffect.run(
        effect.effectId,
        effect.operationId,
        effect.runId,
        effect.sessionId,
        effect.chatId,
        effect.lane,
        effect.turnId,
        effect.toolCallId,
        effect.toolName,
        effect.replay,
        effect.state,
        effect.argumentDigest,
        argumentsSnapshot ? argumentsSnapshot.canonical : null,
        effect.preparedAt,
        effect.updatedAt,
        null,
        null,
      );
      sql.bumpRevision.run();
      this.pruneToWritableSize(sql);
      return structuredClone(effect);
    });
  }

  private async transitionEffect(
    value: unknown,
    from: "prepared" | "dispatch_started",
    to: "dispatch_started" | "cancelled_before_dispatch",
  ): Promise<DurablePiRuntimeEffect> {
    this.requireReady();
    const owner = parseDurablePiRuntimeEffectOwner(value);
    if (!owner) throw new Error("Invalid Pi runtime effect owner.");
    const updatedAt = this.currentTime();
    return this.transaction((sql) => {
      const row = sql.getEffectById.get(owner.effectId) as EffectRow | undefined;
      const effect = row ? rowToEffect(row) : undefined;
      if (!effect || !ownerMatches(effect, owner)) {
        throw new Error("Pi runtime effect ownership mismatch.");
      }
      if (effect.state !== from) {
        if (effect.state === to) return effect;
        throw new Error(`Pi runtime effect cannot move from ${effect.state} to ${to}.`);
      }
      const nextUpdatedAt = Math.max(effect.updatedAt, updatedAt);
      const terminalDigest = to === "cancelled_before_dispatch" ? EXPLICIT_CANCELLED : undefined;
      const transitioned: DurablePiRuntimeEffect = {
        ...effect,
        state: to,
        updatedAt: nextUpdatedAt,
        ...(terminalDigest !== undefined ? { terminalDigest } : {}),
      };
      sql.transitionEffectState.run(to, nextUpdatedAt, terminalDigest ?? null, owner.effectId);
      sql.bumpRevision.run();
      return transitioned;
    });
  }

  markEffectDispatchStarted(value: unknown): Promise<DurablePiRuntimeEffect> {
    return this.transitionEffect(value, "prepared", "dispatch_started");
  }

  cancelEffectBeforeDispatch(value: unknown): Promise<DurablePiRuntimeEffect> {
    return this.transitionEffect(value, "prepared", "cancelled_before_dispatch");
  }

  async finishEffect(input: FinishPiRuntimeEffectInput): Promise<DurablePiRuntimeEffect> {
    this.requireReady();
    const owner = parseDurablePiRuntimeEffectOwner({
      effectId: input.effectId,
      operationId: input.operationId,
      runId: input.runId,
      chatId: input.chatId,
    });
    if (
      !owner ||
      !["completed", "remote_error", "unknown", "interrupted"].includes(input.state) ||
      !/^[a-f0-9]{64}$/u.test(input.terminalDigest)
    ) {
      throw new Error("Invalid Pi runtime effect completion.");
    }
    const updatedAt = this.currentTime();
    let dispatchedPrior: DurablePiRuntimeEffect | undefined;
    try {
      const finished = this.transaction((sql) => {
        const row = sql.getEffectById.get(owner.effectId) as EffectRow | undefined;
        const effect = row ? rowToEffect(row) : undefined;
        if (!effect || !ownerMatches(effect, owner)) {
          throw new Error("Pi runtime effect was not found or ownership changed.");
        }
        if (effect.state !== "dispatch_started") {
          if (effect.state === input.state && effect.terminalDigest === input.terminalDigest) {
            return effect;
          }
          throw new Error("Pi runtime effect was not dispatch-started.");
        }
        dispatchedPrior = structuredClone(effect);
        const nextUpdatedAt = Math.max(effect.updatedAt, updatedAt);
        const next: DurablePiRuntimeEffect = {
          ...effect,
          state: input.state,
          updatedAt: nextUpdatedAt,
          terminalDigest: input.terminalDigest,
        };
        sql.transitionEffectState.run(
          input.state,
          nextUpdatedAt,
          input.terminalDigest,
          owner.effectId,
        );
        sql.bumpRevision.run();
        return next;
      });
      this.localUnknown.delete(owner.effectId);
      return finished;
    } catch (error) {
      // Only a failed publication after the terminal mutation becomes
      // uncertain. Validation and conflicting terminal calls did not dispatch
      // or change durable evidence, so they must not obscure a known record.
      if (dispatchedPrior) {
        this.localUnknown.set(owner.effectId, {
          ...dispatchedPrior,
          state: "unknown",
          updatedAt: Math.max(dispatchedPrior.updatedAt, updatedAt),
          terminalDigest: TERMINAL_WRITE_UNKNOWN,
        });
      }
      throw error;
    }
  }

  async getEffect(value: unknown): Promise<DurablePiRuntimeEffect | null> {
    const { sql } = this.requireReady();
    const owner = parseDurablePiRuntimeEffectOwner(value);
    if (!owner) return null;
    const local = this.localUnknown.get(owner.effectId);
    if (local) return ownerMatches(local, owner) ? structuredClone(local) : null;
    const row = sql.getEffectById.get(owner.effectId) as EffectRow | undefined;
    if (!row) return null;
    const effect = rowToEffect(row);
    return ownerMatches(effect, owner) ? effect : null;
  }

  async listOperationsByChat(chatId: string): Promise<DurablePiRuntimeOperation[]> {
    const { sql } = this.requireReady();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    const rows = sql.listOperationsByChat.all(chatId) as unknown as OperationRow[];
    return rows.map(rowToOperation);
  }

  async listEffectsByChat(chatId: string): Promise<DurablePiRuntimeEffect[]> {
    const { sql } = this.requireReady();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    const rows = sql.listEffectsByChat.all(chatId) as unknown as EffectRow[];
    return rows.map((row) => {
      const local = this.localUnknown.get(row.effect_id);
      return local ? structuredClone(local) : rowToEffect(row);
    });
  }

  /** Effects whose result may be absent from the recovered Pi branch. */
  async listEffectsNeedingRecoveryByChat(chatId: string): Promise<DurablePiRuntimeEffect[]> {
    const { sql } = this.requireReady();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    const rows = sql.listEffectsByChat.all(chatId) as unknown as EffectRow[];
    const results: DurablePiRuntimeEffect[] = [];
    for (const row of rows) {
      const local = this.localUnknown.get(row.effect_id);
      const effect = local ? structuredClone(local) : rowToEffect(row);
      if (
        effect.recoveryRecordedAt === undefined &&
        (effect.state === "completed" ||
          effect.state === "remote_error" ||
          effect.state === "unknown" ||
          effect.state === "interrupted")
      ) {
        results.push(effect);
      }
    }
    return results;
  }

  /** Publish only after the Pi recovery boundary and its idempotency marker commit. */
  async markRecoveryRecorded(value: unknown): Promise<DurablePiRuntimeEffect> {
    const [recovered] = await this.markRecoveryRecordedBatch([value]);
    return recovered!;
  }

  /**
   * Publish a batch of recovery-recorded markers inside a single SQLite WAL
   * transaction so multi-effect recovery avoids per-effect commits and stays
   * atomic on ownership or state mismatches.
   */
  async markRecoveryRecordedBatch(values: readonly unknown[]): Promise<DurablePiRuntimeEffect[]> {
    this.requireReady();
    if (values.length === 0) return [];
    const owners: DurablePiRuntimeEffectOwner[] = [];
    for (const value of values) {
      const owner = parseDurablePiRuntimeEffectOwner(value);
      if (!owner) throw new Error("Invalid Pi runtime effect recovery owner.");
      owners.push(owner);
    }
    const recordedAt = this.currentTime();
    const { recovered, clearedEffectIds } = this.transaction((sql) => {
      const results: DurablePiRuntimeEffect[] = [];
      const cleared: string[] = [];
      let changed = false;
      for (const owner of owners) {
        const local = this.localUnknown.get(owner.effectId);
        const row = sql.getEffectById.get(owner.effectId) as EffectRow | undefined;
        const durable = row ? rowToEffect(row) : undefined;
        if (!durable || !ownerMatches(durable, owner) || (local && !ownerMatches(local, owner))) {
          throw new Error("Pi runtime effect recovery ownership mismatch.");
        }
        const effect = local ?? durable;
        if (effect.recoveryRecordedAt !== undefined) {
          results.push(structuredClone(effect));
          cleared.push(owner.effectId);
          continue;
        }
        if (!isPiRuntimeEffectTerminal(effect.state)) {
          throw new Error("An active Pi runtime effect cannot be recovery-recorded.");
        }
        const next: DurablePiRuntimeEffect = {
          ...effect,
          recoveryRecordedAt: Math.max(effect.updatedAt, recordedAt),
        };
        sql.markEffectRecoveryRecorded.run(
          next.state,
          next.updatedAt,
          next.terminalDigest ?? TERMINAL_WRITE_UNKNOWN,
          next.recoveryRecordedAt!,
          owner.effectId,
        );
        changed = true;
        results.push(structuredClone(next));
        cleared.push(owner.effectId);
      }
      if (changed) sql.bumpRevision.run();
      return { recovered: results, clearedEffectIds: cleared };
    });
    for (const effectId of clearedEffectIds) {
      this.localUnknown.delete(effectId);
    }
    return recovered;
  }

  /**
   * A foreground visible-turn commit proves only foreground-lane effects have
   * a durable Pi result. Passing `runId` scopes acknowledgement strictly to
   * that turn so a late ack can never pre-acknowledge a subsequent turn's
   * effects. Child sessions are intentionally in-memory, so their effects
   * remain pending until an explicit no-repeat recovery boundary is committed
   * to the foreground journal.
   */
  async acknowledgeChatEffectsDurable(chatId: string, runId?: string): Promise<void> {
    this.requireReady();
    if (
      !isSafePiRuntimeIdentity(chatId) ||
      (runId !== undefined && !isSafePiRuntimeIdentity(runId))
    ) {
      throw new Error("Invalid Pi runtime effect chat acknowledgement.");
    }
    const recordedAt = this.currentTime();
    this.transaction((sql) => {
      const changes = Number(
        (runId !== undefined
          ? sql.acknowledgeForegroundRunEffects.run(recordedAt, chatId, runId)
          : sql.acknowledgeForegroundChatEffects.run(recordedAt, chatId)
        ).changes,
      );
      if (changes > 0) sql.bumpRevision.run();
    });
  }

  async deleteChat(chatId: string): Promise<void> {
    const { db } = this.requireReady();
    if (!isSafePiRuntimeIdentity(chatId)) return;
    this.transaction((sql) => {
      const runningOperations = sql.listRunningOperationsByChat.all(chatId) as unknown as {
        operation_id: string;
      }[];
      for (const { operation_id: operationId } of runningOperations) {
        const localTerminal = [...this.localUnknown.values()].some(
          (effect) => effect.operationId === operationId,
        );
        if (!localTerminal) {
          throw new Error("Pi runtime chat has active durable effects and cannot be deleted.");
        }
        const activeEffects = sql.listNonTerminalEffectsByOperation.all(operationId) as unknown as {
          effect_id: string;
        }[];
        if (
          activeEffects.some(({ effect_id: effectId }) => {
            const local = this.localUnknown.get(effectId);
            return !local || !isPiRuntimeEffectTerminal(local.state);
          })
        ) {
          throw new Error("Pi runtime chat has active durable effects and cannot be deleted.");
        }
      }
      const activeChatEffects = sql.listNonTerminalEffectsByChat.all(chatId) as unknown as {
        effect_id: string;
      }[];
      if (
        activeChatEffects.some(({ effect_id: effectId }) => {
          const local = this.localUnknown.get(effectId);
          return !local || !isPiRuntimeEffectTerminal(local.state);
        })
      ) {
        throw new Error("Pi runtime chat has active durable effects and cannot be deleted.");
      }
      const deletedOps = Number(sql.deleteOperationsByChat.run(chatId).changes);
      const deletedEffects = Number(sql.deleteEffectsByChat.run(chatId).changes);
      if (deletedOps > 0 || deletedEffects > 0) {
        sql.bumpRevision.run();
      }
    });
    checkpointAndReclaim(db);
    for (const [effectId, effect] of this.localUnknown) {
      if (effect.chatId === chatId) this.localUnknown.delete(effectId);
    }
    // Both stores fence the chat before loading, so an unreadable evidence
    // file stays preserved without blocking deletion or allowing new writes.
    await this.workflowEvidence.deleteByChat(chatId).catch(() => undefined);
    await this.verification.deleteByChat(chatId).catch(() => undefined);
  }

  /** Remove private effect evidence whose visible chat no longer exists. */
  async reconcileChats(validChatIds: ReadonlySet<string>): Promise<void> {
    const { db } = this.requireReady();
    const valid = new Set([...validChatIds].filter((chatId) => isSafePiRuntimeIdentity(chatId)));
    const orphanChats = new Set<string>();
    this.transaction((sql) => {
      const chats = sql.listDistinctOperationChats.all() as unknown as { chat_id: string }[];
      for (const { chat_id: chatId } of chats) {
        if (!valid.has(chatId)) orphanChats.add(chatId);
      }
      if (orphanChats.size === 0) return;
      let deleted = 0;
      for (const chatId of orphanChats) {
        deleted += Number(sql.deleteOperationsByChat.run(chatId).changes);
      }
      if (deleted > 0) sql.bumpRevision.run();
    });
    checkpointAndReclaim(db);
    for (const [effectId, effect] of this.localUnknown) {
      if (!valid.has(effect.chatId)) this.localUnknown.delete(effectId);
    }
    // Fence orphans first: startup receipt catch-up may still hold their
    // operations. Evidence cleanup is best effort, so an unreadable private
    // file stays preserved and never blocks startup.
    this.verification.revokeChats(orphanChats);
    this.workflowEvidence.revokeChats(orphanChats);
    await this.workflowEvidence.reconcileChats(validChatIds).catch(() => undefined);
    await this.verification.reconcileChats(validChatIds).catch(() => undefined);
  }
}

/** App-lifetime effect journal rooted in Electron's active user-data profile. */
export const piRuntimeEffectStore = new PiRuntimeEffectStore({});
