import { constants as fsConstants } from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
  PiVerificationStore,
  VERIFICATION_RETENTION_MS,
  verificationIdentity,
  verificationSnapshot,
} from "./pi-verification-store.js";
import { WorkflowEvidenceStore } from "./workflow-evidence-store.js";
import { toolOutputScope } from "./tool-output-store.js";
import { DataStore } from "./data-store.js";
import { syncDirectory } from "./durable-fs.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { createSerialQueue } from "../shared/serial-queue.js";
import {
  MAX_PI_RUNTIME_EFFECTS,
  MAX_PI_RUNTIME_OPERATIONS,
  digestPiRuntimeEffectArguments,
  emptyPiRuntimeEffectDatabase,
  isPiRuntimeEffectTerminal,
  isPiRuntimeOperationTerminal,
  parseDurablePiRuntimeEffect,
  parseDurablePiRuntimeEffectDatabase,
  parseDurablePiRuntimeEffectOwner,
  parseDurablePiRuntimeOperation,
  parseStartPiRuntimeOperationInput,
  isSafePiRuntimeIdentity,
  piRuntimeTerminalDigest,
  snapshotPiRuntimeEffectArguments,
  type DurablePiRuntimeEffect,
  type DurablePiRuntimeEffectDatabase,
  type DurablePiRuntimeEffectOwner,
  type DurablePiRuntimeOperation,
  type DurablePiRuntimeOperationState,
  type FinishPiRuntimeEffectInput,
  type PreparePiRuntimeEffectInput,
  type StartPiRuntimeOperationInput,
} from "./pi-runtime-effect-core.js";
import { piRuntimeReplayPolicy } from "./pi-runtime-tool.js";

const MAX_STORE_BYTES = 8 * 1024 * 1024;
const STORE_WRITE_HEADROOM_BYTES = 512 * 1024;
const WAL_COMPACT_MAX_ENTRIES = 128;
const WAL_COMPACT_MAX_BYTES = 256 * 1024;
const STARTUP_CANCELLED = piRuntimeTerminalDigest("startup_cancelled_before_dispatch");
const STARTUP_UNKNOWN = piRuntimeTerminalDigest("startup_never_replay_outcome_unknown");
const STARTUP_INTERRUPTED = piRuntimeTerminalDigest("startup_safe_replay_not_resumed");
const EXPLICIT_CANCELLED = piRuntimeTerminalDigest("cancelled_before_dispatch");
const TERMINAL_WRITE_UNKNOWN = piRuntimeTerminalDigest("terminal_persistence_failed_unknown");

export interface PiRuntimeEffectStoreOptions {
  root?: () => string;
  filename?: string;
  now?: () => number;
  dataStore?: DataStore<DurablePiRuntimeEffectDatabase>;
  /** Test seam replacing the directory fsync after WAL creation or deletion. */
  syncDirectory?: (directory: string) => Promise<void>;
  /** Test seam replacing WAL file removal during compaction. */
  removeWalFile?: (target: string) => Promise<void>;
  /** Test seam invoked before appending a WAL record. */
  beforeWalAppend?: () => Promise<void> | void;
}

type PiEffectWalRecord =
  | {
      v: 1;
      op: "upsert_operation";
      revision: number;
      operation: DurablePiRuntimeOperation;
      prunedOperationIds?: string[];
    }
  | {
      v: 1;
      op: "upsert_effect";
      revision: number;
      effect: DurablePiRuntimeEffect;
      prunedOperationIds?: string[];
    }
  | {
      v: 1;
      op: "upsert_effects";
      revision: number;
      effects: DurablePiRuntimeEffect[];
      prunedOperationIds?: string[];
    }
  | {
      v: 1;
      op: "finish_operation";
      revision: number;
      operation: DurablePiRuntimeOperation;
      effects?: DurablePiRuntimeEffect[];
      prunedOperationIds?: string[];
    };

function parsePrunedIds(value: unknown): string[] | undefined {
  if (value === undefined) return undefined;
  if (
    !Array.isArray(value) ||
    value.length > MAX_PI_RUNTIME_OPERATIONS ||
    !value.every((id): id is string => typeof id === "string" && isSafePiRuntimeIdentity(id))
  ) {
    return undefined;
  }
  return value;
}

function hasAllowedKeys(row: Record<string, unknown>, allowed: readonly string[]): boolean {
  const keys = Object.keys(row);
  return keys.every((key) => allowed.includes(key));
}

function parseWalRecord(line: string): PiEffectWalRecord | undefined {
  let raw: unknown;
  try {
    raw = JSON.parse(line);
  } catch {
    return undefined;
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const row = raw as Record<string, unknown>;
  if (row.v !== 1 || !Number.isSafeInteger(row.revision) || (row.revision as number) < 1) {
    return undefined;
  }
  const revision = row.revision as number;
  if (row.op === "upsert_operation") {
    if (!hasAllowedKeys(row, ["v", "op", "revision", "operation", "prunedOperationIds"])) {
      return undefined;
    }
    const operation = parseDurablePiRuntimeOperation(row.operation);
    if (!operation) return undefined;
    const prunedOperationIds = parsePrunedIds(row.prunedOperationIds);
    if (row.prunedOperationIds !== undefined && !prunedOperationIds) return undefined;
    return {
      v: 1,
      op: "upsert_operation",
      revision,
      operation,
      ...(prunedOperationIds ? { prunedOperationIds } : {}),
    };
  }
  if (row.op === "upsert_effect") {
    if (!hasAllowedKeys(row, ["v", "op", "revision", "effect", "prunedOperationIds"])) {
      return undefined;
    }
    const effect = parseDurablePiRuntimeEffect(row.effect);
    if (!effect) return undefined;
    const prunedOperationIds = parsePrunedIds(row.prunedOperationIds);
    if (row.prunedOperationIds !== undefined && !prunedOperationIds) return undefined;
    return {
      v: 1,
      op: "upsert_effect",
      revision,
      effect,
      ...(prunedOperationIds ? { prunedOperationIds } : {}),
    };
  }
  if (row.op === "upsert_effects") {
    if (!hasAllowedKeys(row, ["v", "op", "revision", "effects", "prunedOperationIds"])) {
      return undefined;
    }
    if (!Array.isArray(row.effects) || row.effects.length > MAX_PI_RUNTIME_EFFECTS) {
      return undefined;
    }
    const effects: DurablePiRuntimeEffect[] = [];
    for (const candidate of row.effects) {
      const parsed = parseDurablePiRuntimeEffect(candidate);
      if (!parsed) return undefined;
      effects.push(parsed);
    }
    const prunedOperationIds = parsePrunedIds(row.prunedOperationIds);
    if (row.prunedOperationIds !== undefined && !prunedOperationIds) return undefined;
    return {
      v: 1,
      op: "upsert_effects",
      revision,
      effects,
      ...(prunedOperationIds ? { prunedOperationIds } : {}),
    };
  }
  if (row.op === "finish_operation") {
    if (
      !hasAllowedKeys(row, ["v", "op", "revision", "operation", "effects", "prunedOperationIds"])
    ) {
      return undefined;
    }
    const operation = parseDurablePiRuntimeOperation(row.operation);
    if (!operation) return undefined;
    let effects: DurablePiRuntimeEffect[] | undefined;
    if (row.effects !== undefined) {
      if (!Array.isArray(row.effects) || row.effects.length > MAX_PI_RUNTIME_EFFECTS) {
        return undefined;
      }
      effects = [];
      for (const candidate of row.effects) {
        const parsed = parseDurablePiRuntimeEffect(candidate);
        if (!parsed) return undefined;
        effects.push(parsed);
      }
    }
    const prunedOperationIds = parsePrunedIds(row.prunedOperationIds);
    if (row.prunedOperationIds !== undefined && !prunedOperationIds) return undefined;
    return {
      v: 1,
      op: "finish_operation",
      revision,
      operation,
      ...(effects ? { effects } : {}),
      ...(prunedOperationIds ? { prunedOperationIds } : {}),
    };
  }
  return undefined;
}

function applyPrunedOperationIds(
  database: DurablePiRuntimeEffectDatabase,
  prunedOperationIds: readonly string[] | undefined,
): void {
  if (!prunedOperationIds?.length) return;
  const drop = new Set(prunedOperationIds);
  database.operations = database.operations.filter(({ operationId }) => !drop.has(operationId));
  database.effects = database.effects.filter(({ operationId }) => !drop.has(operationId));
}

function upsertOperationInDatabase(
  database: DurablePiRuntimeEffectDatabase,
  operation: DurablePiRuntimeOperation,
): void {
  const index = database.operations.findIndex(
    (candidate) => candidate.operationId === operation.operationId,
  );
  if (index >= 0) database.operations[index] = operation;
  else database.operations.push(operation);
}

function upsertEffectInDatabase(
  database: DurablePiRuntimeEffectDatabase,
  effect: DurablePiRuntimeEffect,
): void {
  const index = database.effects.findIndex((candidate) => candidate.effectId === effect.effectId);
  if (index >= 0) database.effects[index] = effect;
  else database.effects.push(effect);
}

function applyWalRecord(
  database: DurablePiRuntimeEffectDatabase,
  record: PiEffectWalRecord,
): boolean {
  if (record.revision <= database.revision) return false;
  if (record.op === "upsert_operation") {
    applyPrunedOperationIds(database, record.prunedOperationIds);
    upsertOperationInDatabase(database, record.operation);
  } else if (record.op === "upsert_effect") {
    applyPrunedOperationIds(database, record.prunedOperationIds);
    upsertEffectInDatabase(database, record.effect);
  } else if (record.op === "upsert_effects") {
    applyPrunedOperationIds(database, record.prunedOperationIds);
    for (const effect of record.effects) upsertEffectInDatabase(database, effect);
  } else if (record.op === "finish_operation") {
    applyPrunedOperationIds(database, record.prunedOperationIds);
    if (record.effects) {
      for (const effect of record.effects) upsertEffectInDatabase(database, effect);
    }
    upsertOperationInDatabase(database, record.operation);
  }
  database.revision = record.revision;
  return true;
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

function pruneOneTerminalOperation(
  database: DurablePiRuntimeEffectDatabase,
  excludeOperationIds?: ReadonlySet<string>,
): string | undefined {
  const candidate = database.operations
    .filter(
      (operation) =>
        (!excludeOperationIds || !excludeOperationIds.has(operation.operationId)) &&
        isPiRuntimeOperationTerminal(operation.state) &&
        !database.effects.some(
          (effect) =>
            effect.operationId === operation.operationId &&
            effect.state !== "cancelled_before_dispatch" &&
            effect.recoveryRecordedAt === undefined,
        ),
    )
    .sort(
      (left, right) =>
        left.updatedAt - right.updatedAt || left.operationId.localeCompare(right.operationId),
    )[0];
  if (!candidate) return undefined;
  database.operations = database.operations.filter(
    ({ operationId }) => operationId !== candidate.operationId,
  );
  database.effects = database.effects.filter(
    ({ operationId }) => operationId !== candidate.operationId,
  );
  return candidate.operationId;
}

function serializedDatabaseBytes(database: DurablePiRuntimeEffectDatabase): number {
  return Buffer.byteLength(`${JSON.stringify(database)}\n`, "utf8");
}

function pruneToWritableSize(database: DurablePiRuntimeEffectDatabase): string[] {
  const pruned: string[] = [];
  while (serializedDatabaseBytes(database) > MAX_STORE_BYTES - STORE_WRITE_HEADROOM_BYTES) {
    const removed = pruneOneTerminalOperation(database);
    if (!removed) {
      throw new Error("Pi runtime effect history is at byte capacity.");
    }
    pruned.push(removed);
  }
  return pruned;
}

/**
 * Best-effort prune on terminal/recovery transitions so growing fields
 * (`terminalDigest`, `recoveryRecordedAt`, longer state names) can never push
 * the compacted snapshot past `MAX_STORE_BYTES` and wedge compaction/startup.
 */
function pruneForTransition(
  database: DurablePiRuntimeEffectDatabase,
  excludeOperationIds?: ReadonlySet<string>,
): string[] {
  const pruned: string[] = [];
  while (serializedDatabaseBytes(database) > MAX_STORE_BYTES - STORE_WRITE_HEADROOM_BYTES) {
    const removed = pruneOneTerminalOperation(database, excludeOperationIds);
    if (!removed) break;
    pruned.push(removed);
  }
  while (serializedDatabaseBytes(database) > MAX_STORE_BYTES) {
    const removed = pruneOneTerminalOperation(database);
    if (!removed) {
      throw new Error("Pi runtime effect history is at byte capacity.");
    }
    pruned.push(removed);
  }
  return pruned;
}

function makeDataStore(
  options: PiRuntimeEffectStoreOptions,
): DataStore<DurablePiRuntimeEffectDatabase> {
  return new DataStore(
    options.filename ?? "pi-runtime-effects.json",
    emptyPiRuntimeEffectDatabase(),
    options.root,
    {
      maxBytes: MAX_STORE_BYTES,
      compact: true,
      normalize: (value) =>
        parseDurablePiRuntimeEffectDatabase(value) ?? emptyPiRuntimeEffectDatabase(),
      isSafe: (value) => parseDurablePiRuntimeEffectDatabase(value) !== undefined,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      reloadBeforeWrite: false,
      fileMode: 0o600,
    },
  );
}

/**
 * Process-owned durable effect evidence for both foreground and child Pi runs.
 * It stores replay arguments only for explicitly safe tools and never retries an
 * effect by itself; operation resumption remains a harness policy decision.
 *
 * Incremental tool/operation updates append compact JSONL records to a sibling
 * WAL (`*.wal.jsonl`) and periodically compact into the base snapshot instead
 * of rewriting up to 8 MiB on every tool transition.
 */
export class PiRuntimeEffectStore {
  readonly verification: PiVerificationStore;
  readonly workflowEvidence: WorkflowEvidenceStore;
  private readonly now: () => number;
  private readonly data: DataStore<DurablePiRuntimeEffectDatabase>;
  private readonly usesExternalDataStore: boolean;
  private readonly syncDir: (directory: string) => Promise<void>;
  private readonly removeWalFile: (target: string) => Promise<void>;
  private readonly beforeWalAppend?: () => Promise<void> | void;
  private readonly serialQueue = createSerialQueue();
  private readonly localUnknown = new Map<string, DurablePiRuntimeEffect>();
  private state: DurablePiRuntimeEffectDatabase | null = null;
  private baseSnapshotExists = false;
  private walEntries = 0;
  private walBytes = 0;
  private lastAttemptedRevision = 0;
  private walRequiresCompaction = false;
  private initialized = false;
  private initialization?: Promise<void>;
  private receiptCatchUp: Promise<void> = Promise.resolve();

  constructor(options: PiRuntimeEffectStoreOptions) {
    this.now = options.now ?? Date.now;
    this.verification = new PiVerificationStore(options.root, this.now);
    this.workflowEvidence = new WorkflowEvidenceStore(this.verification, options.root, this.now);
    this.usesExternalDataStore = options.dataStore !== undefined;
    this.data = options.dataStore ?? makeDataStore(options);
    this.syncDir = options.syncDirectory ?? syncDirectory;
    this.removeWalFile = options.removeWalFile ?? ((target) => fs.rm(target, { force: true }));
    this.beforeWalAppend = options.beforeWalAppend;
  }

  private currentTime(): number {
    const value = this.now();
    if (!Number.isFinite(value) || value < 0) throw new Error("Invalid Pi effect-store clock.");
    return value;
  }

  private requireInitialized(): void {
    if (!this.initialized) throw new Error("Pi runtime effect storage is not initialized.");
  }

  private async walPath(): Promise<string> {
    const base = await this.data.path();
    return `${base.replace(/\.json$/u, "")}.wal.jsonl`;
  }

  private async readWalRecords(): Promise<{ records: PiEffectWalRecord[]; hadFile: boolean }> {
    const target = await this.walPath();
    let raw: Buffer;
    try {
      raw = await readRegularFile(target, MAX_STORE_BYTES);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return { records: [], hadFile: false };
      }
      throw new Error("Pi runtime effect storage is unreadable and was preserved.");
    }
    // Slice to the final newline byte BEFORE UTF-8 decoding so a crash that cut
    // mid-character inside a multi-byte UTF-8 sequence on the trailing partial
    // line is safely ignored, while complete lines still fail closed.
    const lastNewline = raw.lastIndexOf(0x0a);
    if (lastNewline === -1) {
      return { records: [], hadFile: true };
    }
    let text: string;
    try {
      text = decodeUtf8(raw.subarray(0, lastNewline + 1));
    } catch {
      throw new Error("Pi runtime effect storage is unreadable and was preserved.");
    }
    const completeLines = text.split("\n").slice(0, -1);
    const records: PiEffectWalRecord[] = [];
    let prevRevision = 0;
    for (const line of completeLines) {
      if (!line) continue;
      const parsed = parseWalRecord(line);
      if (!parsed || parsed.revision <= prevRevision) {
        throw new Error("Pi runtime effect storage is unreadable and was preserved.");
      }
      prevRevision = parsed.revision;
      records.push(parsed);
    }
    return { records, hadFile: true };
  }

  private async currentDatabase(): Promise<DurablePiRuntimeEffectDatabase> {
    if (!this.usesExternalDataStore && this.state) return this.state;
    return this.data.load();
  }

  private async compactAndRemoveWal(
    draft: DurablePiRuntimeEffectDatabase,
    strictDelete: boolean,
  ): Promise<void> {
    const target = await this.walPath();
    await this.data.save(draft);
    this.state = draft;
    this.baseSnapshotExists = true;
    this.lastAttemptedRevision = Math.max(this.lastAttemptedRevision, draft.revision);
    try {
      await this.removeWalFile(target);
      if (strictDelete) await this.syncDir(path.dirname(target));
      this.walEntries = 0;
      this.walBytes = 0;
      this.walRequiresCompaction = false;
    } catch (error) {
      // Snapshot is durable, but the old WAL could not be removed; force
      // snapshot compaction on subsequent mutations until removal succeeds.
      this.walRequiresCompaction = true;
      if (strictDelete) throw error;
    }
  }

  /**
   * Persist one mutation: appends a compact O(1) WAL line for ordinary stores,
   * or falls back to `DataStore.update` when a custom `dataStore` seam was
   * injected (e.g. DataStore-level fault-injection tests).
   */
  private async runMutation<R>(
    mutate: (database: DurablePiRuntimeEffectDatabase) => {
      result: R;
      wal?: PiEffectWalRecord;
      compact?: boolean;
    },
  ): Promise<R> {
    if (this.usesExternalDataStore) {
      return this.data.update((database) => mutate(database).result);
    }
    return this.serialQueue.run(async () => {
      const base = this.state ?? structuredClone(await this.data.load());
      const draft = structuredClone(base);
      const outcome = mutate(draft);
      if (!outcome.wal && !outcome.compact) {
        return outcome.result;
      }
      const nextRevision = Math.max(draft.revision, this.lastAttemptedRevision + 1);
      draft.revision = nextRevision;
      if (outcome.wal) outcome.wal.revision = nextRevision;
      if (serializedDatabaseBytes(draft) > MAX_STORE_BYTES) {
        throw new Error("Pi runtime effect history is at byte capacity.");
      }

      const lineBytes = outcome.wal
        ? Buffer.from(`${JSON.stringify(outcome.wal)}\n`, "utf8")
        : undefined;
      const shouldCompactDirectly =
        outcome.compact === true ||
        this.walRequiresCompaction ||
        (lineBytes !== undefined &&
          (this.walEntries + 1 >= WAL_COMPACT_MAX_ENTRIES ||
            this.walBytes + lineBytes.length >= WAL_COMPACT_MAX_BYTES));

      if (shouldCompactDirectly) {
        await this.compactAndRemoveWal(draft, outcome.compact === true);
        return outcome.result;
      }
      if (!this.baseSnapshotExists) {
        await this.data.save(base);
        this.baseSnapshotExists = true;
      }
      const target = await this.walPath();
      const firstAppend = this.walEntries === 0;
      this.lastAttemptedRevision = Math.max(this.lastAttemptedRevision, nextRevision);
      await this.beforeWalAppend?.();
      const handle = await fs.open(
        target,
        fsConstants.O_WRONLY |
          fsConstants.O_CREAT |
          fsConstants.O_APPEND |
          fsConstants.O_NOFOLLOW |
          (fsConstants.O_NONBLOCK ?? 0),
        0o600,
      );
      let priorSize = 0;
      let wrote = false;
      try {
        const meta = await handle.stat();
        if (
          !meta.isFile() ||
          (process.platform !== "win32" &&
            (meta.nlink !== 1 ||
              (typeof process.getuid === "function" && meta.uid !== process.getuid())))
        ) {
          throw new Error("Invalid Pi runtime effect WAL file.");
        }
        if (process.platform !== "win32" && (meta.mode & 0o7777) !== 0o600) {
          await handle.chmod(0o600);
        }
        priorSize = meta.size;
        wrote = true;
        await handle.writeFile(lineBytes!);
        await handle.sync();
      } catch (error) {
        if (wrote) await handle.truncate(priorSize).catch(() => undefined);
        this.walRequiresCompaction = true;
        throw error;
      } finally {
        await handle.close();
      }
      // The WAL line is already committed and fsynced on disk; advance in-memory
      // state before directory fsync so a failing syncDirectory cannot cause
      // in-memory/disk divergence or revision collisions on later mutations.
      this.state = draft;
      this.walEntries += 1;
      this.walBytes += lineBytes!.length;
      if (firstAppend) {
        try {
          await this.syncDir(path.dirname(target));
        } catch (error) {
          this.walRequiresCompaction = true;
          throw error;
        }
      }
      return outcome.result;
    });
  }

  /**
   * Compact any uncompacted WAL entries into the base snapshot and remove the
   * WAL file on clean shutdown so downgrading to an older build never leaves
   * uncompacted WAL state behind.
   */
  async close(): Promise<void> {
    if (!this.initialized || this.usesExternalDataStore) return;
    await this.serialQueue.run(async () => {
      if (!this.state || (this.walEntries === 0 && !this.walRequiresCompaction)) return;
      await this.compactAndRemoveWal(structuredClone(this.state), true);
    });
  }

  async initialize(): Promise<void> {
    if (this.initialized) return;
    // Every caller must cross the same startup boundary. A second recovery
    // sweep must never interrupt work admitted by the first caller.
    this.initialization ??= this.initializeOnce().catch((error) => {
      // Transient recovery-write failures may retry. Corrupt/unsafe snapshots
      // stay quarantined in DataStore's cache; repair requires a fresh store.
      this.initialization = undefined;
      throw error;
    });
    await this.initialization;
  }

  private async initializeOnce(): Promise<void> {
    await this.data.load();
    if (await this.data.loadedFromCorruptFile()) {
      throw new Error("Pi runtime effect storage is unreadable and was preserved.");
    }
    if (await this.data.loadedFromUnsafeFile()) {
      throw new Error("Pi runtime effect storage has an unsupported shape and was preserved.");
    }
    this.baseSnapshotExists = (await this.data.loadedDiskContents()) !== null;
    const { records: walRecords, hadFile: hadWalFile } = await this.readWalRecords();
    const restartAt = this.currentTime();
    let committedCompaction = false;
    await this.data.update((database) => {
      let changed = false;
      for (const record of walRecords) {
        if (applyWalRecord(database, record)) changed = true;
      }
      if (changed && !parseDurablePiRuntimeEffectDatabase(database)) {
        throw new Error("Pi runtime effect storage has an unsupported shape and was preserved.");
      }
      let recoveredAny = false;
      database.effects = database.effects.map((effect) => {
        if (effect.state !== "prepared" && effect.state !== "dispatch_started") return effect;
        recoveredAny = true;
        const updatedAt = Math.max(effect.updatedAt, restartAt);
        if (effect.state === "prepared") {
          return {
            ...effect,
            state: "cancelled_before_dispatch" as const,
            updatedAt,
            terminalDigest: STARTUP_CANCELLED,
          };
        }
        return effect.replay === "never"
          ? {
              ...effect,
              state: "unknown" as const,
              updatedAt,
              terminalDigest: STARTUP_UNKNOWN,
            }
          : {
              ...effect,
              state: "interrupted" as const,
              updatedAt,
              terminalDigest: STARTUP_INTERRUPTED,
            };
      });
      database.operations = database.operations.map((operation) => {
        if (operation.state !== "running") return operation;
        recoveredAny = true;
        const recovered: DurablePiRuntimeOperation = {
          ...operation,
          state: "interrupted",
          updatedAt: Math.max(operation.updatedAt, restartAt),
        };
        return recovered;
      });
      if (recoveredAny) {
        database.revision += 1;
        changed = true;
      }
      if (changed) {
        pruneForTransition(database);
      }
      committedCompaction = changed;
    });
    if (hadWalFile) {
      try {
        const walTarget = await this.walPath();
        await this.removeWalFile(walTarget);
        await this.syncDir(path.dirname(walTarget));
        this.walEntries = 0;
        this.walBytes = 0;
        this.walRequiresCompaction = false;
      } catch {
        this.walRequiresCompaction = true;
      }
    } else {
      this.walEntries = 0;
      this.walBytes = 0;
      this.walRequiresCompaction = false;
    }
    this.baseSnapshotExists =
      committedCompaction || (await this.data.loadedDiskContents()) !== null;
    this.state = structuredClone(await this.data.load());
    this.lastAttemptedRevision = this.state.revision;
    this.initialized = true;
    // Terminal operations are the durable publication outbox. Retry receipts
    // lost after the effect journal committed, off the startup path: receipts
    // are private evidence and must never delay or fail runtime recovery.
    // Operations past receipt retention would only be pruned again.
    const retainedSince = this.currentTime() - VERIFICATION_RETENTION_MS;
    const pending = this.state.operations.filter(
      (operation) => operation.state !== "running" && operation.updatedAt > retainedSince,
    );
    this.receiptCatchUp = (async () => {
      for (const operation of pending) await this.recordOperationVerification(operation);
    })();
  }

  /** Resolves once startup receipt catch-up has finished; failures are already absorbed. */
  settleVerificationReceipts(): Promise<void> {
    return this.receiptCatchUp;
  }

  async startOperation(value: unknown): Promise<DurablePiRuntimeOperation> {
    this.requireInitialized();
    const input = parseStartPiRuntimeOperationInput(value);
    if (!input) throw new Error("Invalid Pi runtime operation preparation.");
    const startedAt = this.currentTime();
    return this.runMutation((database) => {
      const existing = database.operations.find(
        ({ operationId }) => operationId === input.operationId,
      );
      if (existing) {
        if (!operationMatches(existing, input)) {
          throw new Error("Pi runtime operation identity was reused.");
        }
        return { result: structuredClone(existing) };
      }
      const prunedOperationIds: string[] = [];
      while (database.operations.length >= MAX_PI_RUNTIME_OPERATIONS) {
        const removed = pruneOneTerminalOperation(database);
        if (!removed) {
          throw new Error("Pi runtime operation history is at capacity.");
        }
        prunedOperationIds.push(removed);
      }
      const operation: DurablePiRuntimeOperation = {
        version: 1,
        ...input,
        state: "running",
        startedAt,
        updatedAt: startedAt,
      };
      database.operations.push(operation);
      database.revision += 1;
      prunedOperationIds.push(...pruneToWritableSize(database));
      return {
        result: structuredClone(operation),
        wal: {
          v: 1,
          op: "upsert_operation",
          revision: database.revision,
          operation,
          ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
        },
      };
    });
  }

  async finishOperation(
    operationId: string,
    state: Exclude<DurablePiRuntimeOperationState, "running">,
  ): Promise<DurablePiRuntimeOperation> {
    this.requireInitialized();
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
    const finished = await this.runMutation((database) => {
      const index = database.operations.findIndex(
        (operation) => operation.operationId === operationId,
      );
      const operation = database.operations[index];
      if (!operation) throw new Error("Pi runtime operation was not found.");
      const mergedEffects: DurablePiRuntimeEffect[] = [];
      database.effects = database.effects.map((effect) => {
        const local = this.localUnknown.get(effect.effectId);
        if (local && local.operationId === operationId) {
          mergedEffects.push(local);
          return local;
        }
        return effect;
      });
      if (operation.state !== "running") {
        if (operation.state === state) {
          if (mergedEffects.length > 0) {
            database.revision += 1;
            const prunedOperationIds = pruneForTransition(database, new Set([operationId]));
            return {
              result: structuredClone(operation),
              wal: {
                v: 1,
                op: "finish_operation",
                revision: database.revision,
                operation,
                effects: mergedEffects,
                ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
              },
            };
          }
          return { result: structuredClone(operation) };
        }
        throw new Error("Pi runtime operation is already terminal.");
      }
      if (
        database.effects.some(
          (effect) =>
            effect.operationId === operationId && !isPiRuntimeEffectTerminal(effect.state),
        )
      ) {
        throw new Error("Pi runtime operation has an unsettled effect.");
      }
      const finished: DurablePiRuntimeOperation = {
        ...operation,
        state,
        updatedAt: Math.max(operation.updatedAt, updatedAt),
      };
      database.operations[index] = finished;
      database.revision += 1;
      const prunedOperationIds = pruneForTransition(database, new Set([operationId]));
      return {
        result: structuredClone(finished),
        wal: {
          v: 1,
          op: "finish_operation",
          revision: database.revision,
          operation: finished,
          ...(mergedEffects.length ? { effects: mergedEffects } : {}),
          ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
        },
      };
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
    this.requireInitialized();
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
    return this.runMutation((database) => {
      const operation = database.operations.find(
        ({ operationId }) => operationId === input.operationId,
      );
      if (
        !operation ||
        !operationMatches(operation, operationInput) ||
        operation.state !== "running"
      ) {
        throw new Error("Pi runtime effect does not belong to an active operation.");
      }
      const existing = database.effects.find((effect) => effect.effectId === input.effectId);
      if (existing) {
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
          return { result: structuredClone(existing) };
        }
        throw new Error("Pi runtime effect identity was reused.");
      }
      if (
        database.effects.some(
          (effect) =>
            effect.operationId === input.operationId &&
            effect.turnId === input.turnId &&
            effect.toolCallId === input.toolCallId,
        )
      ) {
        throw new Error("Pi runtime tool-call identity was reused.");
      }
      const prunedOperationIds: string[] = [];
      while (database.effects.length >= MAX_PI_RUNTIME_EFFECTS) {
        const removed = pruneOneTerminalOperation(database);
        if (!removed) {
          throw new Error("Pi runtime effect history is at capacity.");
        }
        prunedOperationIds.push(removed);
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
      database.effects.push(effect);
      database.revision += 1;
      prunedOperationIds.push(...pruneToWritableSize(database));
      return {
        result: structuredClone(effect),
        wal: {
          v: 1,
          op: "upsert_effect",
          revision: database.revision,
          effect,
          ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
        },
      };
    });
  }

  private async transitionEffect(
    value: unknown,
    from: "prepared" | "dispatch_started",
    to: "dispatch_started" | "cancelled_before_dispatch",
  ): Promise<DurablePiRuntimeEffect> {
    this.requireInitialized();
    const owner = parseDurablePiRuntimeEffectOwner(value);
    if (!owner) throw new Error("Invalid Pi runtime effect owner.");
    const updatedAt = this.currentTime();
    return this.runMutation((database) => {
      const index = database.effects.findIndex(({ effectId }) => effectId === owner.effectId);
      const effect = database.effects[index];
      if (!effect || !ownerMatches(effect, owner)) {
        throw new Error("Pi runtime effect ownership mismatch.");
      }
      if (effect.state !== from) {
        if (effect.state === to) return { result: structuredClone(effect) };
        throw new Error(`Pi runtime effect cannot move from ${effect.state} to ${to}.`);
      }
      const transitioned: DurablePiRuntimeEffect = {
        ...effect,
        state: to,
        updatedAt: Math.max(effect.updatedAt, updatedAt),
        ...(to === "cancelled_before_dispatch" ? { terminalDigest: EXPLICIT_CANCELLED } : {}),
      };
      database.effects[index] = transitioned;
      database.revision += 1;
      const prunedOperationIds = pruneForTransition(database, new Set([effect.operationId]));
      return {
        result: structuredClone(transitioned),
        wal: {
          v: 1,
          op: "upsert_effect",
          revision: database.revision,
          effect: transitioned,
          ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
        },
      };
    });
  }

  markEffectDispatchStarted(value: unknown): Promise<DurablePiRuntimeEffect> {
    return this.transitionEffect(value, "prepared", "dispatch_started");
  }

  cancelEffectBeforeDispatch(value: unknown): Promise<DurablePiRuntimeEffect> {
    return this.transitionEffect(value, "prepared", "cancelled_before_dispatch");
  }

  async finishEffect(input: FinishPiRuntimeEffectInput): Promise<DurablePiRuntimeEffect> {
    this.requireInitialized();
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
      const finished = await this.runMutation((database) => {
        const index = database.effects.findIndex(({ effectId }) => effectId === owner.effectId);
        const effect = database.effects[index];
        if (!effect || !ownerMatches(effect, owner)) {
          throw new Error("Pi runtime effect was not found or ownership changed.");
        }
        if (effect.state !== "dispatch_started") {
          if (effect.state === input.state && effect.terminalDigest === input.terminalDigest) {
            return { result: structuredClone(effect) };
          }
          throw new Error("Pi runtime effect was not dispatch-started.");
        }
        dispatchedPrior = structuredClone(effect);
        const next: DurablePiRuntimeEffect = {
          ...effect,
          state: input.state,
          updatedAt: Math.max(effect.updatedAt, updatedAt),
          terminalDigest: input.terminalDigest,
        };
        database.effects[index] = next;
        database.revision += 1;
        const prunedOperationIds = pruneForTransition(database, new Set([effect.operationId]));
        return {
          result: structuredClone(next),
          wal: {
            v: 1,
            op: "upsert_effect",
            revision: database.revision,
            effect: next,
            ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
          },
        };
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
    this.requireInitialized();
    const owner = parseDurablePiRuntimeEffectOwner(value);
    if (!owner) return null;
    const local = this.localUnknown.get(owner.effectId);
    if (local) return ownerMatches(local, owner) ? structuredClone(local) : null;
    const database = await this.currentDatabase();
    const effect = database.effects.find(({ effectId }) => effectId === owner.effectId);
    return effect && ownerMatches(effect, owner) ? structuredClone(effect) : null;
  }

  async listOperationsByChat(chatId: string): Promise<DurablePiRuntimeOperation[]> {
    this.requireInitialized();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    return (await this.currentDatabase()).operations
      .filter((operation) => operation.chatId === chatId)
      .map((operation) => structuredClone(operation));
  }

  async listEffectsByChat(chatId: string): Promise<DurablePiRuntimeEffect[]> {
    this.requireInitialized();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    return (await this.currentDatabase()).effects
      .filter((effect) => effect.chatId === chatId)
      .map((effect) => structuredClone(this.localUnknown.get(effect.effectId) ?? effect));
  }

  /** Effects whose result may be absent from the recovered Pi branch. */
  async listEffectsNeedingRecoveryByChat(chatId: string): Promise<DurablePiRuntimeEffect[]> {
    this.requireInitialized();
    if (!isSafePiRuntimeIdentity(chatId)) return [];
    const database = await this.currentDatabase();
    return database.effects
      .map((effect) => this.localUnknown.get(effect.effectId) ?? effect)
      .filter(
        (effect) =>
          effect.chatId === chatId &&
          effect.recoveryRecordedAt === undefined &&
          (effect.state === "completed" ||
            effect.state === "remote_error" ||
            effect.state === "unknown" ||
            effect.state === "interrupted"),
      )
      .map((effect) => structuredClone(effect));
  }

  /** Publish only after the Pi recovery boundary and its idempotency marker commit. */
  async markRecoveryRecorded(value: unknown): Promise<DurablePiRuntimeEffect> {
    const [recovered] = await this.markRecoveryRecordedBatch([value]);
    return recovered!;
  }

  /** Batch variant so multi-effect recovery commits in a single durable write. */
  async markRecoveryRecordedBatch(values: readonly unknown[]): Promise<DurablePiRuntimeEffect[]> {
    this.requireInitialized();
    if (values.length === 0) return [];
    const owners: DurablePiRuntimeEffectOwner[] = [];
    for (const value of values) {
      const owner = parseDurablePiRuntimeEffectOwner(value);
      if (!owner) throw new Error("Invalid Pi runtime effect recovery owner.");
      owners.push(owner);
    }
    const recordedAt = this.currentTime();
    const results = await this.runMutation((database) => {
      const out: DurablePiRuntimeEffect[] = [];
      const changed: DurablePiRuntimeEffect[] = [];
      for (const owner of owners) {
        const local = this.localUnknown.get(owner.effectId);
        const index = database.effects.findIndex(({ effectId }) => effectId === owner.effectId);
        const durable = database.effects[index];
        if (!durable || !ownerMatches(durable, owner) || (local && !ownerMatches(local, owner))) {
          throw new Error("Pi runtime effect recovery ownership mismatch.");
        }
        const effect = local ?? durable;
        if (effect.recoveryRecordedAt !== undefined) {
          out.push(structuredClone(effect));
          continue;
        }
        if (!isPiRuntimeEffectTerminal(effect.state)) {
          throw new Error("An active Pi runtime effect cannot be recovery-recorded.");
        }
        const recovered: DurablePiRuntimeEffect = {
          ...effect,
          recoveryRecordedAt: Math.max(effect.updatedAt, recordedAt),
        };
        database.effects[index] = recovered;
        changed.push(recovered);
        out.push(structuredClone(recovered));
      }
      if (changed.length === 0) return { result: out };
      database.revision += 1;
      const prunedOperationIds = pruneForTransition(
        database,
        new Set(changed.map((effect) => effect.operationId)),
      );
      return {
        result: out,
        wal:
          changed.length === 1
            ? {
                v: 1,
                op: "upsert_effect",
                revision: database.revision,
                effect: changed[0]!,
                ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
              }
            : {
                v: 1,
                op: "upsert_effects",
                revision: database.revision,
                effects: changed,
                ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
              },
      };
    });
    for (const owner of owners) this.localUnknown.delete(owner.effectId);
    return results;
  }

  /**
   * A foreground visible-turn commit proves only foreground-lane effects have
   * a durable Pi result. Child sessions are intentionally in-memory, so their
   * effects remain pending until an explicit no-repeat recovery boundary is
   * committed to the foreground journal.
   */
  async acknowledgeChatEffectsDurable(chatId: string): Promise<void> {
    this.requireInitialized();
    if (!isSafePiRuntimeIdentity(chatId)) {
      throw new Error("Invalid Pi runtime effect chat acknowledgement.");
    }
    const recordedAt = this.currentTime();
    await this.runMutation((database) => {
      const changed: DurablePiRuntimeEffect[] = [];
      database.effects = database.effects.map((effect) => {
        if (
          effect.chatId !== chatId ||
          effect.lane !== "foreground" ||
          effect.recoveryRecordedAt !== undefined ||
          !isPiRuntimeEffectTerminal(effect.state) ||
          effect.state === "cancelled_before_dispatch"
        ) {
          return effect;
        }
        const updated: DurablePiRuntimeEffect = {
          ...effect,
          recoveryRecordedAt: Math.max(effect.updatedAt, recordedAt),
        };
        changed.push(updated);
        return updated;
      });
      if (changed.length === 0) return { result: undefined };
      database.revision += 1;
      const prunedOperationIds = pruneForTransition(
        database,
        new Set(changed.map((effect) => effect.operationId)),
      );
      return {
        result: undefined,
        wal: {
          v: 1,
          op: "upsert_effects",
          revision: database.revision,
          effects: changed,
          ...(prunedOperationIds.length ? { prunedOperationIds } : {}),
        },
      };
    });
  }

  async deleteChat(chatId: string): Promise<void> {
    this.requireInitialized();
    if (!isSafePiRuntimeIdentity(chatId)) return;
    await this.runMutation((database) => {
      if (
        database.operations.some((operation) => {
          if (operation.chatId !== chatId || operation.state !== "running") return false;
          const localTerminal = [...this.localUnknown.values()].some(
            (effect) => effect.operationId === operation.operationId,
          );
          if (!localTerminal) return true;
          return database.effects.some((effect) => {
            if (effect.operationId !== operation.operationId) return false;
            const effective = this.localUnknown.get(effect.effectId) ?? effect;
            return !isPiRuntimeEffectTerminal(effective.state);
          });
        }) ||
        database.effects.some((effect) => {
          const effective = this.localUnknown.get(effect.effectId) ?? effect;
          return effective.chatId === chatId && !isPiRuntimeEffectTerminal(effective.state);
        })
      ) {
        throw new Error("Pi runtime chat has active durable effects and cannot be deleted.");
      }
      const operationIds = new Set(
        database.operations
          .filter((operation) => operation.chatId === chatId)
          .map(({ operationId }) => operationId),
      );
      const priorOperations = database.operations.length;
      const priorEffects = database.effects.length;
      database.operations = database.operations.filter((operation) => operation.chatId !== chatId);
      database.effects = database.effects.filter(
        (effect) => effect.chatId !== chatId && !operationIds.has(effect.operationId),
      );
      if (
        database.operations.length === priorOperations &&
        database.effects.length === priorEffects
      ) {
        // Even if the chat's records were already pruned from memory, compact
        // away any lingering WAL lines that may still reference the chat.
        if (this.walEntries > 0 || this.walRequiresCompaction) {
          return { result: undefined, compact: true };
        }
        return { result: undefined };
      }
      database.revision += 1;
      // Compact immediately on chat deletion so deleted chat metadata is
      // scrubbed from both the snapshot and WAL.
      return { result: undefined, compact: true };
    });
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
    this.requireInitialized();
    const valid = new Set([...validChatIds].filter((chatId) => isSafePiRuntimeIdentity(chatId)));
    const orphanChats = new Set<string>();
    await this.runMutation((database) => {
      const orphans = database.operations.filter((operation) => !valid.has(operation.chatId));
      for (const { chatId } of orphans) orphanChats.add(chatId);
      const orphanOperationIds = new Set(orphans.map(({ operationId }) => operationId));
      if (orphanOperationIds.size === 0) {
        if (this.walEntries > 0 || this.walRequiresCompaction) {
          return { result: undefined, compact: true };
        }
        return { result: undefined };
      }
      database.operations = database.operations.filter(
        ({ operationId }) => !orphanOperationIds.has(operationId),
      );
      database.effects = database.effects.filter(
        ({ operationId }) => !orphanOperationIds.has(operationId),
      );
      database.revision += 1;
      return { result: undefined, compact: true };
    });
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
