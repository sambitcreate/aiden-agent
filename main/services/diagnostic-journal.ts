import {
  closeSync,
  constants as fsConstants,
  fchmodSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  readSync,
  renameSync,
  rmSync,
  writeSync,
} from "node:fs";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { types as utilTypes } from "node:util";

import {
  MAX_DIAGNOSTIC_EVENT_BYTES,
  createDiagnosticEvent,
  createDiagnosticSessionId,
  diagnosticEventLine,
  exportableDiagnosticFields,
  projectDiagnosticError,
  sanitizeDiagnosticText,
  type DiagnosticArea,
  type DiagnosticEventInput,
  type DiagnosticEventV1,
  type DiagnosticLevel,
  type DiagnosticEventName,
} from "./diagnostics-contract.js";
import { recordDiagnosticHealth } from "./diagnostic-health.js";

export const MAX_DIAGNOSTIC_LOG_BYTES = 2 * 1024 * 1024;
export const MAX_DIAGNOSTIC_LOG_FILES = 4;
export const MAX_DIAGNOSTIC_LOG_AGE_MS = 7 * 24 * 60 * 60 * 1_000;
export const MAX_DIAGNOSTIC_FATAL_BYTES = 64 * 1024;
const MAX_PENDING_WRITES = 1_024;
const MAX_STALE_ROTATION_INDEX = 32;

export type DiagnosticRuntimeProfile = "development" | "production";

export interface DiagnosticJournalOptions {
  targetPath: string;
  profile: DiagnosticRuntimeProfile;
  writeMode?: "all" | "fatal-only";
  /** Skip synchronous startup pruning so initialization runs non-blocking post-admission. */
  deferPrune?: boolean;
  now?: () => Date;
  sessionId?: string;
}

export interface DiagnosticJournalStatus {
  enabled: boolean;
  path: string | null;
  profile: DiagnosticRuntimeProfile | null;
  pendingWrites: number;
  droppedWrites: number;
  writeFailed: boolean;
}

let targetPath: string | null = null;
let runtimeProfile: DiagnosticRuntimeProfile | null = null;
let now: () => Date = () => new Date();
let sessionId = createDiagnosticSessionId();
let queue: Promise<void> = Promise.resolve();
let pendingWrites = 0;
let droppedWrites = 0;
let writeFailed = false;
let writeMode: "all" | "fatal-only" = "all";
let activeSegmentStartedAtMs = 0;
let fatalSegmentStartedAtMs = 0;
let retentionTimer: NodeJS.Timeout | undefined;
const RETENTION_SWEEP_INTERVAL_MS = 60 * 60 * 1_000;
// Lines admitted while the queue is busy share one append. A batch closes when
// it starts draining or when another operation (deletion, snapshot, retention
// sweep) joins the queue, so no line is reordered across those barriers.
let openBatch: string[] | null = null;
// The earliest moment a rotated segment can pass retention. Appends prune only
// once the clock reaches it (or after a rotation), not on every line.
let nextRotationExpiryAtMs = 0;
// The identity of the log directory as last fully validated. Each append
// re-checks it with one lstat, so a directory swapped for a symlink or another
// directory mid-session is validated again (and refused) instead of trusted.
let validatedDirectory: { dev: number; ino: number } | null = null;

function rotatedPath(target: string, index: number): string {
  return `${target}.${index}`;
}

function fatalPath(target: string): string {
  return path.join(path.dirname(target), "aiden-fatal.log");
}

function ensurePrivateDirectory(directory: string): { dev: number; ino: number } {
  try {
    const metadata = lstatSync(directory);
    if (!metadata.isDirectory() || metadata.isSymbolicLink()) {
      throw new Error("Diagnostic directory is not a private directory.");
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    mkdirSync(directory, { recursive: true, mode: 0o700 });
    const metadata = lstatSync(directory);
    if (!metadata.isDirectory() || metadata.isSymbolicLink()) {
      throw new Error("Diagnostic directory is not a private directory.");
    }
  }
  const descriptor = openSync(
    directory,
    fsConstants.O_RDONLY | fsConstants.O_DIRECTORY | fsConstants.O_NOFOLLOW,
  );
  try {
    const metadata = fstatSync(descriptor);
    if (!metadata.isDirectory()) throw new Error("Diagnostic directory changed during validation.");
    fchmodSync(descriptor, 0o700);
    return { dev: metadata.dev, ino: metadata.ino };
  } finally {
    closeSync(descriptor);
  }
}

function ensureJournalFile(target: string): void {
  ensurePrivateDirectory(path.dirname(target));
  const descriptor = openSync(
    target,
    fsConstants.O_RDWR | fsConstants.O_CREAT | fsConstants.O_NOFOLLOW,
    0o600,
  );
  try {
    const metadata = fstatSync(descriptor);
    if (!metadata.isFile() || metadata.nlink !== 1) {
      throw new Error("Diagnostic journal is not an owned regular file.");
    }
    fchmodSync(descriptor, 0o600);
  } finally {
    closeSync(descriptor);
  }
}

function removeLegacyDevelopmentLogs(target: string): void {
  if (path.basename(target) !== "aiden-dev.log") return;
  const directory = path.dirname(target);
  const pruneExistingLegacy = (candidate: string): void => {
    try {
      const metadata = lstatSync(candidate);
      if (
        !metadata.isFile() ||
        metadata.isSymbolicLink() ||
        metadata.nlink !== 1 ||
        metadata.size > MAX_DIAGNOSTIC_LOG_BYTES ||
        metadata.mtimeMs < now().getTime() - MAX_DIAGNOSTIC_LOG_AGE_MS
      )
        rmSync(candidate, { force: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  };
  pruneExistingLegacy(path.join(directory, "aiden-dev.legacy.log"));
  pruneExistingLegacy(path.join(directory, "aiden-dev.legacy.prev.log"));
  const preserveLegacy = (source: string, destination: string): void => {
    try {
      const metadata = lstatSync(source);
      if (
        !metadata.isFile() ||
        metadata.isSymbolicLink() ||
        metadata.nlink !== 1 ||
        metadata.size > MAX_DIAGNOSTIC_LOG_BYTES ||
        metadata.mtimeMs < now().getTime() - MAX_DIAGNOSTIC_LOG_AGE_MS
      ) {
        rmSync(source, { force: true });
        return;
      }
      rmSync(destination, { force: true });
      renameSync(source, destination);
      const descriptor = openSync(destination, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
      try {
        fchmodSync(descriptor, 0o600);
      } finally {
        closeSync(descriptor);
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  };
  preserveLegacy(
    path.join(directory, "aiden-dev.prev.log"),
    path.join(directory, "aiden-dev.legacy.prev.log"),
  );
  try {
    const metadata = lstatSync(target);
    if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.nlink !== 1) return;
    if (metadata.size === 0) return;
    const descriptor = openSync(target, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
    let isLegacy = false;
    try {
      const prefix = Buffer.alloc(Math.min(256, metadata.size));
      readSync(descriptor, prefix, 0, prefix.length, 0);
      isLegacy = !prefix.toString("utf8").trimStart().startsWith("{");
    } finally {
      closeSync(descriptor);
    }
    if (isLegacy) preserveLegacy(target, path.join(directory, "aiden-dev.legacy.log"));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

function parseOldestRecordTimestamp(prefix: Buffer): number | null {
  const firstLine = prefix.toString("utf8").split("\n", 1)[0];
  if (!firstLine) return null;
  const at = (JSON.parse(firstLine) as { at?: unknown }).at;
  if (typeof at !== "string") return null;
  const value = Date.parse(at);
  return Number.isFinite(value) ? value : null;
}

function oldestRecordAtMs(target: string): number | null {
  const descriptor = openSync(target, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
  try {
    const metadata = fstatSync(descriptor);
    if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size === 0) return null;
    const prefix = Buffer.alloc(Math.min(MAX_DIAGNOSTIC_EVENT_BYTES + 1, metadata.size));
    const bytesRead = readSync(descriptor, prefix, 0, prefix.length, 0);
    return parseOldestRecordTimestamp(prefix.subarray(0, bytesRead));
  } catch {
    return null;
  } finally {
    closeSync(descriptor);
  }
}

async function oldestRecordAtMsAsync(target: string): Promise<number | null> {
  let handle: fs.FileHandle | undefined;
  try {
    handle = await fs.open(target, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
    const metadata = await handle.stat();
    if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size === 0) return null;
    const prefix = Buffer.alloc(Math.min(MAX_DIAGNOSTIC_EVENT_BYTES + 1, metadata.size));
    const { bytesRead } = await handle.read(prefix, 0, prefix.length, 0);
    return parseOldestRecordTimestamp(prefix.subarray(0, bytesRead));
  } catch {
    return null;
  } finally {
    await handle?.close().catch(() => undefined);
  }
}

function removeStaleRotationArtifacts(target: string): void {
  rmSync(`${target}.tmp`, { force: true });
  for (let index = MAX_DIAGNOSTIC_LOG_FILES; index <= MAX_STALE_ROTATION_INDEX; index += 1) {
    rmSync(rotatedPath(target, index), { force: true });
  }
}

function rotateSync(target: string): void {
  rmSync(rotatedPath(target, MAX_DIAGNOSTIC_LOG_FILES - 1), { force: true });
  for (let index = MAX_DIAGNOSTIC_LOG_FILES - 2; index >= 1; index -= 1) {
    try {
      renameSync(rotatedPath(target, index), rotatedPath(target, index + 1));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  try {
    renameSync(target, rotatedPath(target, 1));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  ensureJournalFile(target);
}

function pruneExpiredSync(target: string): void {
  const cutoff = now().getTime() - MAX_DIAGNOSTIC_LOG_AGE_MS;
  for (let index = 1; index < MAX_DIAGNOSTIC_LOG_FILES; index += 1) {
    const candidate = rotatedPath(target, index);
    try {
      const metadata = lstatSync(candidate);
      const oldestAtMs = oldestRecordAtMs(candidate);
      if (
        !metadata.isFile() ||
        metadata.isSymbolicLink() ||
        metadata.nlink !== 1 ||
        metadata.size > MAX_DIAGNOSTIC_LOG_BYTES ||
        metadata.mtimeMs < cutoff ||
        oldestAtMs === null ||
        oldestAtMs < cutoff
      ) {
        rmSync(candidate, { force: true });
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
}

function isValidatedDirectory(directory: string): boolean {
  if (!validatedDirectory) return false;
  const metadata = lstatSync(directory, { throwIfNoEntry: false });
  return (
    metadata !== undefined &&
    metadata.isDirectory() &&
    !metadata.isSymbolicLink() &&
    metadata.dev === validatedDirectory.dev &&
    metadata.ino === validatedDirectory.ino
  );
}

function openAppendNoFollow(target: string): Promise<fs.FileHandle> {
  return fs.open(
    target,
    fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_APPEND | fsConstants.O_NOFOLLOW,
    0o600,
  );
}

async function appendNoFollow(target: string, contents: string): Promise<void> {
  const directory = path.dirname(target);
  if (!isValidatedDirectory(directory)) {
    validatedDirectory = null;
    validatedDirectory = ensurePrivateDirectory(directory);
  }
  let handle: fs.FileHandle;
  try {
    handle = await openAppendNoFollow(target);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    // The directory disappeared since it was validated: recreate it privately.
    validatedDirectory = null;
    validatedDirectory = ensurePrivateDirectory(directory);
    handle = await openAppendNoFollow(target);
  }
  try {
    const metadata = await handle.stat();
    if (!metadata.isFile() || metadata.nlink !== 1) {
      throw new Error("Diagnostic journal is not an owned regular file.");
    }
    if ((metadata.mode & 0o777) !== 0o600) await handle.chmod(0o600);
    await handle.writeFile(contents, "utf8");
  } finally {
    await handle.close();
  }
}

/** Rotate when the incoming bytes would overflow or age out the active segment; resolves its size. */
async function rotateBeforeAppend(target: string, incomingBytes: number): Promise<number> {
  let currentBytes = 0;
  try {
    const metadata = await fs.lstat(target);
    if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.nlink !== 1) {
      throw new Error("Diagnostic journal is not an owned regular file.");
    }
    currentBytes = metadata.size;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  const ageExpired = now().getTime() - activeSegmentStartedAtMs >= MAX_DIAGNOSTIC_LOG_AGE_MS;
  if (currentBytes + incomingBytes <= MAX_DIAGNOSTIC_LOG_BYTES && !ageExpired) return currentBytes;

  if (ageExpired) {
    await fs.rm(target, { force: true });
    await appendNoFollow(target, "");
    activeSegmentStartedAtMs = now().getTime();
    return 0;
  }

  await fs.rm(rotatedPath(target, MAX_DIAGNOSTIC_LOG_FILES - 1), { force: true });
  for (let index = MAX_DIAGNOSTIC_LOG_FILES - 2; index >= 1; index -= 1) {
    try {
      await fs.rename(rotatedPath(target, index), rotatedPath(target, index + 1));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  if (currentBytes > 0) {
    await fs.rename(target, rotatedPath(target, 1));
  }
  await appendNoFollow(target, "");
  activeSegmentStartedAtMs = now().getTime();
  // The retired segment's records start a new retention clock.
  nextRotationExpiryAtMs = 0;
  return 0;
}

async function pruneExpired(target: string): Promise<void> {
  const cutoff = now().getTime() - MAX_DIAGNOSTIC_LOG_AGE_MS;
  let nextExpiryAtMs = Number.POSITIVE_INFINITY;
  for (let index = 1; index < MAX_DIAGNOSTIC_LOG_FILES; index += 1) {
    const candidate = rotatedPath(target, index);
    try {
      const metadata = await fs.lstat(candidate);
      const oldestAtMs = await oldestRecordAtMsAsync(candidate);
      if (
        !metadata.isFile() ||
        metadata.isSymbolicLink() ||
        metadata.nlink !== 1 ||
        metadata.size > MAX_DIAGNOSTIC_LOG_BYTES ||
        metadata.mtimeMs < cutoff ||
        oldestAtMs === null ||
        oldestAtMs < cutoff
      ) {
        await fs.rm(candidate, { force: true });
      } else {
        nextExpiryAtMs = Math.min(
          nextExpiryAtMs,
          Math.min(metadata.mtimeMs, oldestAtMs) + MAX_DIAGNOSTIC_LOG_AGE_MS,
        );
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  nextRotationExpiryAtMs = nextExpiryAtMs;
}

/**
 * Append one admitted batch in order. Each chunk is sized so the active
 * segment never exceeds its cap, and retained rotations are pruned before a
 * write whenever one of them can have expired.
 */
async function appendBatch(
  target: string,
  lines: readonly string[],
  progress: { written: number },
): Promise<void> {
  let index = 0;
  while (index < lines.length) {
    const first = lines[index]!;
    let chunk = first;
    let chunkBytes = Buffer.byteLength(first);
    const currentBytes = await rotateBeforeAppend(target, chunkBytes);
    if (now().getTime() > nextRotationExpiryAtMs) await pruneExpired(target);
    index += 1;
    while (index < lines.length) {
      const nextBytes = Buffer.byteLength(lines[index]!);
      if (currentBytes + chunkBytes + nextBytes > MAX_DIAGNOSTIC_LOG_BYTES) break;
      chunk += lines[index]!;
      chunkBytes += nextBytes;
      index += 1;
    }
    await appendNoFollow(target, chunk);
    progress.written = index;
  }
}

async function pruneGeneralRetentionAt(target: string, currentMs: number): Promise<void> {
  const cutoff = currentMs - MAX_DIAGNOSTIC_LOG_AGE_MS;
  const removeExpiredStructured = async (
    candidate: string,
    maximumBytes: number,
  ): Promise<boolean> => {
    try {
      const metadata = await fs.lstat(candidate);
      if (
        !metadata.isFile() ||
        metadata.isSymbolicLink() ||
        metadata.nlink !== 1 ||
        metadata.size > maximumBytes
      ) {
        await fs.rm(candidate, { force: true });
        return true;
      }
      const oldestAtMs = await oldestRecordAtMsAsync(candidate);
      if (
        metadata.size > 0 &&
        (oldestAtMs === null ? metadata.mtimeMs < cutoff : oldestAtMs < cutoff)
      ) {
        await fs.rm(candidate, { force: true });
        return true;
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    return false;
  };

  if (await removeExpiredStructured(target, MAX_DIAGNOSTIC_LOG_BYTES)) {
    await appendNoFollow(target, "");
    activeSegmentStartedAtMs = currentMs;
  }
  for (let index = 1; index < MAX_DIAGNOSTIC_LOG_FILES; index += 1) {
    await removeExpiredStructured(rotatedPath(target, index), MAX_DIAGNOSTIC_LOG_BYTES);
  }
  if (path.basename(target) === "aiden-dev.log") {
    for (const name of ["aiden-dev.legacy.log", "aiden-dev.legacy.prev.log"]) {
      const candidate = path.join(path.dirname(target), name);
      try {
        const metadata = await fs.lstat(candidate);
        if (
          !metadata.isFile() ||
          metadata.isSymbolicLink() ||
          metadata.nlink !== 1 ||
          metadata.size > MAX_DIAGNOSTIC_LOG_BYTES ||
          metadata.mtimeMs < cutoff
        )
          await fs.rm(candidate, { force: true });
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
  }
}

function pruneFatalRetentionSync(target: string, currentMs: number): void {
  const fatal = fatalPath(target);
  const cutoff = currentMs - MAX_DIAGNOSTIC_LOG_AGE_MS;
  try {
    const metadata = lstatSync(fatal);
    let remove =
      !metadata.isFile() ||
      metadata.isSymbolicLink() ||
      metadata.nlink !== 1 ||
      metadata.size > MAX_DIAGNOSTIC_FATAL_BYTES;
    if (!remove && metadata.size > 0) {
      const oldestAtMs = oldestRecordAtMs(fatal);
      remove = oldestAtMs === null ? metadata.mtimeMs < cutoff : oldestAtMs < cutoff;
    }
    if (remove) {
      rmSync(fatal, { force: true });
      ensureJournalFile(fatal);
      fatalSegmentStartedAtMs = currentMs;
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

export function pruneDiagnosticJournalRetention(at = new Date()): Promise<void> {
  if (!targetPath) return Promise.resolve();
  const target = targetPath;
  // Fatal operations share a synchronous admission order with fatal writes and
  // deletion; queued general maintenance must not revisit fatal records accepted later.
  try {
    pruneFatalRetentionSync(target, at.getTime());
  } catch (error) {
    writeFailed = true;
    return Promise.reject(error);
  }
  openBatch = null;
  const sweep = queue.then(() => pruneGeneralRetentionAt(target, at.getTime()));
  queue = sweep.catch(() => {
    writeFailed = true;
  });
  return sweep;
}

export function pruneExpiredDiagnosticJournal(): Promise<void> {
  if (!targetPath) return Promise.resolve();
  const target = targetPath;
  openBatch = null;
  const sweep = queue.then(() => pruneExpired(target));
  queue = sweep.catch(() => {
    writeFailed = true;
  });
  return sweep;
}

export function initDiagnosticJournal(options: DiagnosticJournalOptions): void {
  if (retentionTimer) clearInterval(retentionTimer);
  targetPath = options.targetPath;
  runtimeProfile = options.profile;
  now = options.now ?? (() => new Date());
  sessionId = options.sessionId ?? createDiagnosticSessionId();
  queue = Promise.resolve();
  openBatch = null;
  nextRotationExpiryAtMs = 0;
  validatedDirectory = null;
  pendingWrites = 0;
  droppedWrites = 0;
  writeFailed = false;
  writeMode = options.writeMode ?? "all";
  activeSegmentStartedAtMs = now().getTime();
  fatalSegmentStartedAtMs = activeSegmentStartedAtMs;
  try {
    ensurePrivateDirectory(path.dirname(options.targetPath));
    removeLegacyDevelopmentLogs(options.targetPath);
    removeStaleRotationArtifacts(options.targetPath);
    ensureJournalFile(options.targetPath);
    const currentMetadata = lstatSync(options.targetPath);
    if (
      !currentMetadata.isFile() ||
      currentMetadata.isSymbolicLink() ||
      currentMetadata.nlink !== 1
    ) {
      throw new Error("Diagnostic journal is not an owned regular file.");
    }
    if (currentMetadata.size > MAX_DIAGNOSTIC_LOG_BYTES) {
      rmSync(options.targetPath, { force: true });
      ensureJournalFile(options.targetPath);
    } else if (currentMetadata.size > 0) {
      rotateSync(options.targetPath);
    }
    if (!options.deferPrune) pruneExpiredSync(options.targetPath);
    const fatal = fatalPath(options.targetPath);
    ensureJournalFile(fatal);
    const fatalMetadata = lstatSync(fatal);
    const oldestFatalAtMs = oldestRecordAtMs(fatal);
    if (
      fatalMetadata.size > MAX_DIAGNOSTIC_FATAL_BYTES ||
      (fatalMetadata.size > 0 &&
        (oldestFatalAtMs === null || oldestFatalAtMs < now().getTime() - MAX_DIAGNOSTIC_LOG_AGE_MS))
    ) {
      rmSync(fatal, { force: true });
      ensureJournalFile(fatal);
    } else if (oldestFatalAtMs !== null) {
      fatalSegmentStartedAtMs = oldestFatalAtMs;
    }
  } catch {
    writeFailed = true;
    targetPath = null;
  }
  writeDiagnosticEvent({
    level: "info",
    area: "diagnostics",
    event: "session-started",
    outcome: "started",
    fields: { profile: options.profile },
  });
  retentionTimer = setInterval(() => {
    void pruneDiagnosticJournalRetention(now()).catch(() => undefined);
  }, RETENTION_SWEEP_INTERVAL_MS);
  retentionTimer.unref?.();
}

export function diagnosticJournalPath(): string | null {
  return targetPath;
}

export function diagnosticJournalProfile(): DiagnosticRuntimeProfile | null {
  return runtimeProfile;
}

export function diagnosticJournalStatus(): DiagnosticJournalStatus {
  return {
    enabled: targetPath !== null,
    path: targetPath,
    profile: runtimeProfile,
    pendingWrites,
    droppedWrites,
    writeFailed,
  };
}

function enqueueLine(line: string): void {
  if (!targetPath) return;
  if (pendingWrites >= MAX_PENDING_WRITES) {
    droppedWrites += 1;
    return;
  }
  pendingWrites += 1;
  if (openBatch) {
    openBatch.push(line);
    return;
  }
  const target = targetPath;
  const batch = [line];
  const progress = { written: 0 };
  openBatch = batch;
  queue = queue
    .then(async () => {
      // Lines admitted from here on belong to a later append.
      if (openBatch === batch) openBatch = null;
      await appendBatch(target, batch, progress);
    })
    .catch(() => {
      writeFailed = true;
      validatedDirectory = null;
      // The failed chunk and the rest of its batch are not written.
      droppedWrites += batch.length - progress.written;
    })
    .finally(() => {
      pendingWrites -= batch.length;
    });
}

function eventForRuntime(input: DiagnosticEventInput): DiagnosticEventV1 {
  const event = createDiagnosticEvent(input, sessionId, now);
  if (runtimeProfile !== "production" || !event.fields) return event;
  const fields = exportableDiagnosticFields(event.fields);
  const { fields: _developmentOnlyFields, ...base } = event;
  return fields ? { ...base, fields } : base;
}

/** Passed to the observer beside an event and never written to the journal. */
export interface DiagnosticEventDetail {
  /** The original error, or a renderer's raw fields. It may hold anything, so only a sanitizer reads it. */
  readonly rawError?: unknown;
  readonly duringShutdown?: boolean;
}

export type DiagnosticEventObserver = (
  event: DiagnosticEventV1,
  detail: DiagnosticEventDetail | undefined,
) => void;

let eventObserver: DiagnosticEventObserver | undefined;
let observing = false;

/** One observer sees every event, including those the journal itself does not keep. */
export function observeDiagnosticEvents(observer: DiagnosticEventObserver | undefined): void {
  eventObserver = observer;
}

// Runs on the crash path. It cannot throw into the writer, and an event written
// while the observer runs cannot reach the observer again.
function notifyEventObserver(
  event: DiagnosticEventV1,
  detail: DiagnosticEventDetail | undefined,
): void {
  if (!eventObserver || observing) return;
  observing = true;
  try {
    eventObserver(event, detail);
  } catch {
    // The journal outlives any observer failure.
  } finally {
    observing = false;
  }
}

export function writeDiagnosticEvent(
  input: DiagnosticEventInput,
  detail?: DiagnosticEventDetail,
): DiagnosticEventV1 {
  const event = eventForRuntime(input);
  if (writeMode !== "fatal-only" || event.level === "fatal") {
    recordDiagnosticHealth(event);
    enqueueLine(diagnosticEventLine(event));
  }
  notifyEventObserver(event, detail);
  return event;
}

export function writeDiagnosticEventSync(
  input: DiagnosticEventInput,
  detail?: DiagnosticEventDetail,
): DiagnosticEventV1 {
  const event = eventForRuntime(input);
  if (writeMode !== "fatal-only" || event.level === "fatal") writeFatalLine(event);
  notifyEventObserver(event, detail);
  return event;
}

function writeFatalLine(event: DiagnosticEventV1): void {
  recordDiagnosticHealth(event);
  if (!targetPath) return;
  const line = diagnosticEventLine(event);
  const target = fatalPath(targetPath);
  try {
    ensurePrivateDirectory(path.dirname(target));
    ensureJournalFile(target);
    const current = lstatSync(target);
    if (!current.isFile() || current.isSymbolicLink() || current.nlink !== 1)
      throw new Error("Invalid fatal journal.");
    if (
      current.size + Buffer.byteLength(line) > MAX_DIAGNOSTIC_FATAL_BYTES ||
      now().getTime() - fatalSegmentStartedAtMs >= MAX_DIAGNOSTIC_LOG_AGE_MS
    ) {
      rmSync(target, { force: true });
      ensureJournalFile(target);
      fatalSegmentStartedAtMs = now().getTime();
    }
    const descriptor = openSync(
      target,
      fsConstants.O_WRONLY | fsConstants.O_APPEND | fsConstants.O_NOFOLLOW,
    );
    try {
      const metadata = fstatSync(descriptor);
      if (!metadata.isFile() || metadata.nlink !== 1) throw new Error("Invalid fatal journal.");
      writeSync(descriptor, line, undefined, "utf8");
      fchmodSync(descriptor, 0o600);
    } finally {
      closeSync(descriptor);
    }
  } catch {
    writeFailed = true;
  }
}

const LEGACY_AREA_MAP: Readonly<Record<string, DiagnosticArea>> = {
  app: "app",
  assistant: "assistant",
  "aiden-remote": "remote",
  bots: "bots",
  chat: "chat",
  config: "config",
  devlog: "diagnostics",
  "dev-log": "diagnostics",
  dictation: "dictation",
  electron: "electron",
  "electron-lifecycle": "electron",
  git: "git",
  handlers: "ipc",
  ipc: "ipc",
  main: "app",
  "main-window": "renderer",
  mcp: "mcp",
  "mcp-oauth": "mcp",
  models: "models",
  "models-catalog": "models",
  pi: "generation",
  process: "diagnostics",
  providers: "providers",
  "provider-auth": "providers",
  "renderer-lifecycle": "renderer",
  renderer: "renderer",
  schedule: "schedules",
  "scheduled-tasks": "schedules",
  shortcut: "shortcuts",
  subagents: "subagents",
  telegram: "telegram",
  terminal: "terminal",
  updater: "updater",
  usage: "usage",
  voice: "voice",
};

function legacyText(values: unknown[]): string {
  return sanitizeDiagnosticText(
    values
      .filter((value) => !utilTypes.isNativeError(value) && !utilTypes.isProxy(value))
      .map((value) => {
        if (typeof value === "string") return value;
        try {
          return JSON.stringify(value);
        } catch {
          return "[unavailable]";
        }
      })
      .join(" "),
    1_024,
  );
}

function legacyEventName(
  level: Exclude<DiagnosticLevel, "fatal">,
  area: DiagnosticArea,
): DiagnosticEventName {
  if (level === "error") return `${area}-failed`;
  if (level === "warn") return `${area}-degraded`;
  return "legacy-log";
}

export function writeLegacyDiagnostic(
  level: Exclude<DiagnosticLevel, "fatal">,
  scope: string,
  values: unknown[],
  synchronous = false,
): DiagnosticEventV1 {
  const error =
    values.find((value) => utilTypes.isNativeError(value)) ??
    values.find((value) => {
      if (!value || typeof value !== "object" || utilTypes.isProxy(value)) return false;
      try {
        if (value instanceof DOMException) return true;
        // SDKs also throw plain structural envelopes. Classification never retains
        // their message, response body, request, headers, or arbitrary properties.
        // An arbitrary context object with a status/code alone is not an error.
        const message = Object.getOwnPropertyDescriptor(value, "message");
        return (
          message &&
          "value" in message &&
          typeof message.value === "string" &&
          projectDiagnosticError(value).code !== "unknown"
        );
      } catch {
        // Even a non-proxy object may inherit from a hostile/revoked proxy.
        return false;
      }
    });
  const projection = error ? projectDiagnosticError(error) : undefined;
  const input: DiagnosticEventInput = {
    level,
    area: LEGACY_AREA_MAP[scope] ?? "diagnostics",
    event:
      runtimeProfile === "production"
        ? legacyEventName(level, LEGACY_AREA_MAP[scope] ?? "diagnostics")
        : "legacy-log",
    ...(projection?.code === "cancelled"
      ? { outcome: "cancelled" as const }
      : level === "error"
        ? { outcome: "failed" as const }
        : level === "warn"
          ? { outcome: "degraded" as const }
          : {}),
    ...(projection ? { code: projection.code } : {}),
    fields: {
      legacyScope: sanitizeDiagnosticText(scope, 64) || "unknown",
      ...(runtimeProfile === "development" && legacyText(values)
        ? { message: legacyText(values) }
        : {}),
      ...(projection ? { errorType: projection.errorType } : {}),
      ...(projection?.fingerprint ? { fingerprint: projection.fingerprint } : {}),
      ...(projection?.causeCode ? { causeCode: projection.causeCode } : {}),
      ...(projection?.httpStatus === undefined ? {} : { httpStatus: projection.httpStatus }),
    },
  };
  if (runtimeProfile === "production" && (level === "debug" || level === "info")) {
    return createDiagnosticEvent(input, sessionId, now);
  }
  return synchronous ? writeDiagnosticEventSync(input) : writeDiagnosticEvent(input);
}

export function formatDiagnosticConsole(event: DiagnosticEventV1): string {
  const details = {
    ...(event.outcome ? { outcome: event.outcome } : {}),
    ...(event.code ? { code: event.code } : {}),
    ...(event.fields ? event.fields : {}),
  };
  return `${event.at} ${event.level.toUpperCase()} [${event.area}:${event.event}]${Object.keys(details).length ? ` ${JSON.stringify(details)}` : ""}`;
}

export async function flushDiagnosticJournal(timeoutMs?: number): Promise<boolean> {
  if (timeoutMs === undefined) {
    await queue;
    return true;
  }
  let timer: NodeJS.Timeout | undefined;
  try {
    return await Promise.race([
      queue.then(() => true),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), Math.max(0, timeoutMs));
        timer.unref?.();
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

export async function listDiagnosticJournalFiles(): Promise<string[]> {
  if (!targetPath) return [];
  await flushDiagnosticJournal();
  const files: string[] = [];
  for (let index = 0; index < MAX_DIAGNOSTIC_LOG_FILES; index += 1) {
    const candidate = index === 0 ? targetPath : rotatedPath(targetPath, index);
    try {
      const metadata = await fs.stat(candidate);
      if (metadata.isFile()) files.push(candidate);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  const fatal = fatalPath(targetPath);
  try {
    const metadata = await fs.lstat(fatal);
    if (metadata.isFile() && !metadata.isSymbolicLink() && metadata.nlink === 1) files.push(fatal);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  return files;
}

async function writeSnapshot(destination: string, contents: Buffer): Promise<void> {
  const handle = await fs.open(
    destination,
    fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_EXCL | fsConstants.O_NOFOLLOW,
    0o600,
  );
  try {
    await handle.writeFile(contents);
    await handle.chmod(0o600);
  } finally {
    await handle.close();
  }
}

function readFatalSnapshotSync(target: string, currentMs: number): Buffer | null {
  pruneFatalRetentionSync(target, currentMs);
  let descriptor: number | undefined;
  try {
    descriptor = openSync(fatalPath(target), fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
    const metadata = fstatSync(descriptor);
    if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size > MAX_DIAGNOSTIC_FATAL_BYTES) {
      throw new Error("Invalid fatal diagnostic source.");
    }
    const contents = Buffer.alloc(metadata.size);
    let offset = 0;
    while (offset < contents.length) {
      const count = readSync(descriptor, contents, offset, contents.length - offset, offset);
      if (count === 0) break;
      offset += count;
    }
    return contents.subarray(0, offset);
  } catch (error) {
    if (["ENOENT", "ELOOP"].includes((error as NodeJS.ErrnoException).code ?? "")) return null;
    throw error;
  } finally {
    if (descriptor !== undefined) closeSync(descriptor);
  }
}

async function copyNoFollow(source: string, destination: string): Promise<boolean> {
  let sourceHandle: fs.FileHandle | undefined;
  try {
    sourceHandle = await fs.open(source, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW);
    const metadata = await sourceHandle.stat();
    if (!metadata.isFile() || metadata.nlink !== 1) throw new Error("Invalid diagnostic source.");
    await writeSnapshot(destination, await sourceHandle.readFile());
    return true;
  } catch (error) {
    if (["ENOENT", "ELOOP"].includes((error as NodeJS.ErrnoException).code ?? "")) return false;
    throw error;
  } finally {
    await sourceHandle?.close();
  }
}

export async function snapshotDiagnosticJournalFiles(
  destinationDirectory: string,
  at = new Date(),
): Promise<string[]> {
  if (!targetPath) return [];
  const target = targetPath;
  // Copy the bounded fatal bytes before yielding: a later synchronous deletion
  // or write must not change the evidence admitted to this snapshot.
  let fatalContents: Buffer | null;
  try {
    fatalContents = readFatalSnapshotSync(target, at.getTime());
  } catch (error) {
    writeFailed = true;
    throw error;
  }
  openBatch = null;
  const snapshot = queue.then(async () => {
    await pruneGeneralRetentionAt(target, at.getTime());
    await fs.mkdir(destinationDirectory, { recursive: true, mode: 0o700 });
    const sources = [
      target,
      ...Array.from({ length: MAX_DIAGNOSTIC_LOG_FILES - 1 }, (_, index) =>
        rotatedPath(target, index + 1),
      ),
    ];
    const copied: string[] = [];
    for (const source of sources) {
      const destination = path.join(destinationDirectory, path.basename(source));
      if (await copyNoFollow(source, destination)) copied.push(destination);
    }
    if (fatalContents !== null) {
      const destination = path.join(destinationDirectory, path.basename(fatalPath(target)));
      await writeSnapshot(destination, fatalContents);
      copied.push(destination);
    }
    return copied;
  });
  queue = snapshot
    .then(() => undefined)
    .catch(() => {
      writeFailed = true;
    });
  return snapshot;
}

export async function deleteDiagnosticJournalFiles(): Promise<void> {
  if (!targetPath) return;
  const target = targetPath;
  let fatalResetFailure: { error: unknown } | undefined;
  // Reserve deletion before yielding so later appends, rotations, retention and
  // exports cannot run against the files being removed.
  openBatch = null;
  const deletion = queue.then(async () => {
    if (fatalResetFailure) throw fatalResetFailure.error;
    for (let index = 0; index < MAX_DIAGNOSTIC_LOG_FILES; index += 1) {
      const candidate = index === 0 ? target : rotatedPath(target, index);
      await fs.rm(candidate, { force: true });
    }
    ensureJournalFile(target);
    activeSegmentStartedAtMs = now().getTime();
  });
  queue = deletion.catch(() => {
    writeFailed = true;
  });

  // Fatal writes bypass the queue. Reset their file synchronously at admission
  // so a crash recorded while general deletion drains is preserved.
  try {
    const fatal = fatalPath(target);
    rmSync(fatal, { force: true });
    ensureJournalFile(fatal);
    fatalSegmentStartedAtMs = now().getTime();
  } catch (error) {
    fatalResetFailure = { error };
  }
  return deletion;
}
