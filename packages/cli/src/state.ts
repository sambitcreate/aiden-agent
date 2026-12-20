import {
  closeSync,
  constants as fsConstants,
  copyFileSync,
  existsSync,
  fchmodSync,
  fstatSync,
  fsyncSync,
  linkSync,
  lstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { access, mkdir, readFile, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { writeFileAtomic, writeJsonAtomic } from "../../../main/services/durable-fs.ts";
import {
  tryAcquireProcessLifetimeLock,
  tryAcquireProcessLifetimeLockAsync,
} from "../../../main/services/process-lifetime-lock.ts";

export function readJson<T>(file: string, fallback: T): T {
  try {
    return JSON.parse(readFileSync(file, "utf8")) as T;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return structuredClone(fallback);
    throw new Error(`Cannot read ${file}: ${error instanceof Error ? error.message : error}`);
  }
}

export async function readJsonAsync<T>(file: string, fallback: T): Promise<T> {
  try {
    return JSON.parse(await readFile(file, "utf8")) as T;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return structuredClone(fallback);
    throw new Error(`Cannot read ${file}: ${error instanceof Error ? error.message : error}`);
  }
}

/**
 * The JSON file a command names, read by the running server. A missing
 * argument prints the command's usage; a missing or malformed file says so,
 * with the absolute path the server looked at, instead of reading as empty.
 */
export function requireJsonFile<T>(file: string | undefined, usage: string): T {
  if (!file) throw new Error(usage);
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT")
      throw new Error(`No file at ${resolve(file)}. ${usage}`);
    throw new Error(
      `Cannot read ${resolve(file)}: ${error instanceof Error ? error.message : error}`,
    );
  }
  try {
    return JSON.parse(text) as T;
  } catch (error) {
    throw new Error(
      `${resolve(file)} is not valid JSON: ${error instanceof Error ? error.message : error}`,
    );
  }
}

function atomicJsonSerialized(
  file: string,
  serialized: string,
  options?: { fsync?: boolean },
): void {
  const fsync = options?.fsync ?? true;
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const temporary = `${file}.${randomUUID()}.tmp`;
  try {
    const fd = openSync(temporary, "wx", 0o600);
    try {
      writeFileSync(fd, serialized);
      if (process.platform !== "win32") fchmodSync(fd, 0o600);
      if (fsync) fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
    renameSync(temporary, file);
    if (fsync) {
      const parent = openSync(dirname(file), "r");
      try {
        fsyncSync(parent);
      } finally {
        closeSync(parent);
      }
    }
  } finally {
    rmSync(temporary, { force: true });
  }
}

export interface AtomicJsonOptions {
  /** Omit indentation and trailing newline for machine-managed ledgers. */
  compact?: boolean;
  /** Flush the staged file and parent directory (default true). */
  fsync?: boolean;
}

export function atomicJson(
  file: string,
  value: unknown,
  options?: Pick<AtomicJsonOptions, "fsync">,
): void {
  atomicJsonSerialized(file, `${JSON.stringify(value, null, 2)}\n`, options);
}

export async function atomicJsonAsync(
  file: string,
  value: unknown,
  options: AtomicJsonOptions = {},
): Promise<void> {
  await writeJsonAtomic(file, value, {
    mkdirMode: 0o700,
    mode: 0o600,
    ...(options.fsync !== undefined ? { fsync: options.fsync } : {}),
    ...(options.compact ? {} : { space: 2, trailingNewline: true }),
  });
}

function isLegacyOwnerLive(owner: unknown): boolean {
  if (owner === null || typeof owner !== "object" || Array.isArray(owner)) return false;
  const record = owner as { pid?: unknown; protocol?: unknown };
  if (record.protocol === "flock-v1") return false;
  const pid = record.pid;
  if (typeof pid === "number" && Number.isSafeInteger(pid) && pid > 0) {
    try {
      process.kill(pid, 0);
      return true;
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "EPERM";
    }
  }
  return false;
}

/** Legacy owner metadata is consulted only after the permanent guard is held. */
function lockOwnerIsLive(lock: string): boolean {
  try {
    return isLegacyOwnerLive(JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")) as unknown);
  } catch {
    return false;
  }
}

async function lockOwnerIsLiveAsync(lock: string): Promise<boolean> {
  try {
    return isLegacyOwnerLive(
      JSON.parse(await readFile(join(lock, "owner.json"), "utf8")) as unknown,
    );
  } catch {
    return false;
  }
}

function leaseOwnerMetadata(details?: Record<string, unknown>) {
  return {
    ...details,
    protocol: "flock-v1",
    pid: process.pid,
    argv: process.argv.slice(0, 5),
    startedAt: Date.now(),
    token: randomUUID(),
  };
}

/**
 * Exclusive across processes; contention is explicit instead of losing updates.
 * `details` adds diagnostic fields to owner.json (never the protocol fields).
 */
export function acquireLease(file: string, details?: Record<string, unknown>): () => void {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const lock = `${file}.lock`;
  const releaseGuard = tryAcquireProcessLifetimeLock(leaseGuardPath(file), cliLeaseHelperPath());
  if (!releaseGuard) throw new Error(`Another Aiden process owns ${file}.`);
  let mayHavePublished = false;
  // argv is recorded so lifecycle checks can verify the OWNER's exact
  // invocation rather than guessing from the checking process's argv/cwd.
  try {
    if (existsSync(lock)) {
      if (lockOwnerIsLive(lock)) throw new Error(`Another Aiden process owns ${file}.`);
      rmSync(lock, { recursive: true, force: true });
    }
    mkdirSync(lock, { mode: 0o700 });
    mayHavePublished = true;
    atomicJson(
      `${lock}/owner.json`,
      leaseOwnerMetadata(details),
      // Ephemeral lock metadata deleted on release; mutual exclusion comes from the OS flock guard.
      { fsync: false },
    );
  } catch (error) {
    try {
      if (mayHavePublished) rmSync(lock, { recursive: true, force: true });
    } finally {
      releaseGuard();
    }
    throw error;
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    try {
      rmSync(lock, { recursive: true, force: true });
    } finally {
      releaseGuard();
    }
  };
}

/**
 * Non-blocking equivalent of {@link acquireLease} for long-lived server paths.
 */
export async function acquireLeaseAsync(
  file: string,
  details?: Record<string, unknown>,
): Promise<() => Promise<void>> {
  await mkdir(dirname(file), { recursive: true, mode: 0o700 });
  const lock = `${file}.lock`;
  const helper = await cliLeaseHelperPathAsync();
  const releaseGuard = await tryAcquireProcessLifetimeLockAsync(leaseGuardPath(file), helper);
  if (!releaseGuard) throw new Error(`Another Aiden process owns ${file}.`);
  let mayHavePublished = false;
  try {
    try {
      await mkdir(lock, { mode: 0o700 });
      mayHavePublished = true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      if (await lockOwnerIsLiveAsync(lock)) throw new Error(`Another Aiden process owns ${file}.`);
      await rm(lock, { recursive: true, force: true });
      await mkdir(lock, { mode: 0o700 });
      mayHavePublished = true;
    }
    await writeJsonAtomic(`${lock}/owner.json`, leaseOwnerMetadata(details), {
      mode: 0o600,
      fsync: false,
    });
  } catch (error) {
    try {
      if (mayHavePublished) await rm(lock, { recursive: true, force: true });
    } finally {
      await releaseGuard();
    }
    throw error;
  }
  let released = false;
  let releasePromise: Promise<void> | undefined;
  return () => {
    if (released) return releasePromise ?? Promise.resolve();
    released = true;
    releasePromise = (async () => {
      try {
        await rm(lock, { recursive: true, force: true });
      } finally {
        await releaseGuard();
      }
    })();
    return releasePromise;
  };
}

export function leaseGuardPath(file: string): string {
  return `${file}.lease.lock`;
}

function cliLeaseHelperCandidates(): string[] {
  const here = dirname(fileURLToPath(import.meta.url));
  const entry = process.env.AIDEN_CLI_ENTRY;
  return [
    ...(entry ? [join(dirname(entry), "native/aiden-lease-flock")] : []),
    join(here, "native/aiden-lease-flock"),
    resolve(here, "../native/aiden-lease-flock"),
    join(here, "app/native/aiden-lease-flock"),
    resolve(here, "../../../build/native/aiden-lease-flock"),
  ];
}

export function cliLeaseHelperPath(): string {
  const candidates = cliLeaseHelperCandidates();
  return candidates.find((candidate) => existsSync(candidate)) ?? candidates[0]!;
}

function fileMatchesForElision(file: string, expectedBytes: Buffer): boolean {
  let fd: number | undefined;
  try {
    const pre = lstatSync(file);
    if (pre.isSymbolicLink() || !pre.isFile()) return false;
    fd = openSync(
      file,
      fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0) | (fsConstants.O_NONBLOCK ?? 0),
    );
    const stat = fstatSync(fd);
    if (!stat.isFile()) return false;
    if (process.platform !== "win32") {
      if (stat.nlink !== 1) return false;
      if ((stat.mode & 0o7777) !== 0o600) return false;
      if (typeof process.getuid === "function" && stat.uid !== process.getuid()) return false;
    }
    if (stat.size !== expectedBytes.length) return false;
    const actual = Buffer.allocUnsafe(expectedBytes.length);
    let offset = 0;
    while (offset < expectedBytes.length) {
      const read = readSync(fd, actual, offset, expectedBytes.length - offset, offset);
      if (read <= 0) return false;
      offset += read;
    }
    const extra = Buffer.allocUnsafe(1);
    if (readSync(fd, extra, 0, 1, offset) > 0) return false;
    if (!actual.equals(expectedBytes)) return false;
    const post = lstatSync(file);
    if (post.isSymbolicLink() || !post.isFile()) return false;
    if (post.dev !== stat.dev || post.ino !== stat.ino) return false;
    return true;
  } catch {
    return false;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

export async function cliLeaseHelperPathAsync(): Promise<string> {
  const candidates = cliLeaseHelperCandidates();
  for (const candidate of candidates) {
    try {
      await access(candidate);
      return candidate;
    } catch {
      /* try next candidate */
    }
  }
  return candidates[0]!;
}

export interface JsonStoreOptions<T = unknown> {
  /** Write compact JSON for machine-managed ledgers instead of indented config JSON. */
  compact?: boolean;
  /** Refuse reads and writes larger than this byte ceiling. */
  maxBytes?: number;
  /** Normalize valid JSON whose runtime shape does not match the typed store. */
  normalize?: (value: unknown) => T;
  /** Report whether valid JSON is safe to persist after normalization. */
  isSafe?: (value: unknown) => boolean;
  /** Park an unreadable or unparseable file aside before replacing it. */
  preserveCorruptFile?: boolean;
  /** Refuse to replace unparseable or unreadable JSON. */
  rejectCorruptWrite?: boolean;
  /** Refuse to replace valid JSON that failed `isSafe`. */
  rejectUnsafeWrite?: boolean;
  /** Maintain a `.last-good` backup and restore from it when the primary file is damaged or missing. */
  lastGoodBackup?: boolean;
  /** Current schema version; when a newer integer version is found on disk, isolate writes to `.v{N}`. */
  schemaVersion?: number;
  /** Extract an integer schema version from parsed JSON (return null for legacy/unversioned payloads). */
  getSchemaVersion?: (value: unknown) => number | null;
  /** Diagnostic hook invoked when a newer schema version isolates reads/writes to `.v{N}`. */
  onFallbackIsolated?: (info: {
    primaryPath: string;
    isolatedPath: string;
    detectedVersion: number;
    supportedVersion: number;
  }) => void;
}

export class JsonStoreCorruptWriteError extends Error {
  constructor() {
    super("Cannot overwrite a JSON file that does not parse.");
    this.name = "JsonStoreCorruptWriteError";
  }
}

export class JsonStoreUnsafeWriteError extends Error {
  constructor() {
    super("Cannot overwrite a JSON file whose schema is not safe for this app version.");
    this.name = "JsonStoreUnsafeWriteError";
  }
}

function fileTooLargeError(file: string, maxBytes: number): Error {
  const error = new Error(`${file} exceeds maximum allowed size of ${maxBytes} bytes.`);
  Object.assign(error, { code: "EFBIG" });
  return error;
}

function decodeStrictUtf8(bytes: Uint8Array): string {
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
}

function readBoundedRegularFileSync(file: string, maxBytes?: number): Buffer {
  const flags =
    fsConstants.O_RDONLY |
    (typeof fsConstants.O_NOFOLLOW === "number" ? fsConstants.O_NOFOLLOW : 0);
  const fd = openSync(file, flags);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile()) {
      const error = new Error(`${file} is not a regular file.`);
      Object.assign(error, { code: "EFTYPE" });
      throw error;
    }
    if (maxBytes !== undefined && stat.size > maxBytes) {
      throw fileTooLargeError(file, maxBytes);
    }
    const chunks: Buffer[] = [];
    let total = 0;
    const chunkSize = 64 * 1024;
    while (true) {
      const buf = Buffer.allocUnsafe(chunkSize);
      const bytesRead = readSync(fd, buf, 0, chunkSize, null);
      if (bytesRead === 0) break;
      total += bytesRead;
      if (maxBytes !== undefined && total > maxBytes) {
        throw fileTooLargeError(file, maxBytes);
      }
      chunks.push(bytesRead === chunkSize ? buf : buf.subarray(0, bytesRead));
    }
    return Buffer.concat(chunks, total);
  } finally {
    closeSync(fd);
  }
}

function preserveCorruptFileSync(destination: string): void {
  let info;
  try {
    info = lstatSync(destination);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
    throw error;
  }
  if (info.isDirectory()) return;
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  const rescue = `${destination}.invalid-${stamp}-${randomUUID().slice(0, 8)}`;
  const attempts: Array<() => void> = [];
  if (!info.isSymbolicLink()) attempts.push(() => linkSync(destination, rescue));
  if (info.isFile()) {
    attempts.push(() => copyFileSync(destination, rescue, fsConstants.COPYFILE_EXCL));
  }
  attempts.push(() => renameSync(destination, rescue));
  for (const attempt of attempts) {
    try {
      attempt();
      const parent = openSync(dirname(destination), "r");
      try {
        fsyncSync(parent);
      } finally {
        closeSync(parent);
      }
      return;
    } catch {
      rmSync(rescue, { force: true });
    }
  }
  throw new JsonStoreCorruptWriteError();
}

interface LoadedJsonState<T> {
  value: T;
  targetFile: string;
  corrupt: boolean;
  unsafe: boolean;
  fallbackIsolated: boolean;
}

export class JsonStore<T> {
  readonly file: string;
  readonly fallback: T;
  readonly options: JsonStoreOptions<T>;
  private readonly compact: boolean;
  private tail: Promise<unknown> = Promise.resolve();
  private pendingDirectorySync = false;
  private lastCorrupt = false;
  private lastUnsafe = false;
  private lastFallbackIsolated = false;
  private lastTargetFile: string;

  constructor(file: string, fallback: T, options: JsonStoreOptions<T> = {}) {
    this.file = file;
    this.fallback = fallback;
    this.options = options;
    this.compact = options.compact === true;
    this.lastTargetFile = file;
  }

  private hasHardening(): boolean {
    const o = this.options;
    return (
      o.maxBytes !== undefined ||
      o.normalize !== undefined ||
      o.isSafe !== undefined ||
      o.preserveCorruptFile !== undefined ||
      o.rejectCorruptWrite === true ||
      o.rejectUnsafeWrite === true ||
      o.lastGoodBackup === true ||
      o.schemaVersion !== undefined
    );
  }

  private detectFutureVersion(parsed: unknown): number | null {
    if (this.options.schemaVersion === undefined || !this.options.getSchemaVersion) return null;
    const detected = this.options.getSchemaVersion(parsed);
    if (
      typeof detected === "number" &&
      Number.isSafeInteger(detected) &&
      detected > this.options.schemaVersion
    ) {
      return detected;
    }
    return null;
  }

  private isFutureVersion(parsed: unknown): boolean {
    return this.detectFutureVersion(parsed) !== null;
  }

  private tryReadLastGood(targetFile: string): unknown | undefined {
    if (!this.options.lastGoodBackup) return undefined;
    try {
      const bytes = readBoundedRegularFileSync(`${targetFile}.last-good`, this.options.maxBytes);
      const parsed = JSON.parse(decodeStrictUtf8(bytes)) as unknown;
      if (this.isFutureVersion(parsed)) return undefined;
      if (this.options.isSafe && !this.options.isSafe(parsed)) return undefined;
      return parsed;
    } catch {
      return undefined;
    }
  }

  private loadState(): LoadedJsonState<T> {
    if (!this.hasHardening()) {
      this.lastCorrupt = false;
      this.lastUnsafe = false;
      this.lastFallbackIsolated = false;
      this.lastTargetFile = this.file;
      return {
        value: readJson(this.file, this.fallback),
        targetFile: this.file,
        corrupt: false,
        unsafe: false,
        fallbackIsolated: false,
      };
    }

    const loadTarget = (targetFile: string, fallbackIsolated: boolean): LoadedJsonState<T> => {
      try {
        const bytes = readBoundedRegularFileSync(targetFile, this.options.maxBytes);
        const parsed = JSON.parse(decodeStrictUtf8(bytes)) as unknown;
        const futureVersion = !fallbackIsolated ? this.detectFutureVersion(parsed) : null;
        if (futureVersion !== null) {
          const isolatedFile = `${targetFile}.v${this.options.schemaVersion}`;
          if (!this.lastFallbackIsolated) {
            this.options.onFallbackIsolated?.({
              primaryPath: targetFile,
              isolatedPath: isolatedFile,
              detectedVersion: futureVersion,
              supportedVersion: this.options.schemaVersion!,
            });
          }
          return loadTarget(isolatedFile, true);
        }
        const unsafe = this.options.isSafe ? !this.options.isSafe(parsed) : false;
        const value = this.options.normalize ? this.options.normalize(parsed) : (parsed as T);
        return { value, targetFile, corrupt: false, unsafe, fallbackIsolated };
      } catch (error) {
        const code = (error as NodeJS.ErrnoException).code;
        let corrupt = true;
        let canRecoverFromLastGood = false;
        if (code === "ENOENT") {
          try {
            lstatSync(targetFile);
            corrupt = true;
          } catch (lstatError) {
            corrupt = (lstatError as NodeJS.ErrnoException).code !== "ENOENT";
            canRecoverFromLastGood = !corrupt;
          }
        } else {
          // Only parse/UTF-8 corruption may recover from `.last-good`.
          // Oversized (`EFBIG`), permission, and non-regular-file errors stay fail-closed.
          canRecoverFromLastGood =
            code !== "EFBIG" && (error instanceof SyntaxError || error instanceof TypeError);
        }
        const restored = canRecoverFromLastGood ? this.tryReadLastGood(targetFile) : undefined;
        if (restored !== undefined) {
          if (corrupt && this.options.preserveCorruptFile !== false) {
            try {
              preserveCorruptFileSync(targetFile);
            } catch {
              // Best effort before restoring backup.
            }
          }
          const value = this.options.normalize ? this.options.normalize(restored) : (restored as T);
          return { value, targetFile, corrupt: false, unsafe: false, fallbackIsolated };
        }
        return {
          value: structuredClone(this.fallback),
          targetFile,
          corrupt,
          unsafe: false,
          fallbackIsolated,
        };
      }
    };

    const state = loadTarget(this.file, false);
    this.lastCorrupt = state.corrupt;
    this.lastUnsafe = state.unsafe;
    this.lastFallbackIsolated = state.fallbackIsolated;
    this.lastTargetFile = state.targetFile;
    return state;
  }

  async loadedFromCorruptFile(): Promise<boolean> {
    this.loadState();
    return this.lastCorrupt;
  }

  async loadedFromUnsafeFile(): Promise<boolean> {
    this.loadState();
    return this.lastUnsafe;
  }

  async isFallbackIsolated(): Promise<boolean> {
    this.loadState();
    return this.lastFallbackIsolated;
  }

  async load(): Promise<T> {
    if (!this.hasHardening()) {
      this.lastCorrupt = false;
      this.lastUnsafe = false;
      this.lastFallbackIsolated = false;
      this.lastTargetFile = this.file;
      return readJsonAsync(this.file, this.fallback);
    }
    return this.loadState().value;
  }

  save(value: T): Promise<void> {
    return this.update(() => value, undefined, true).then(() => undefined);
  }

  update<R>(
    mutation: (draft: T) => R | Promise<R>,
    isCurrent?: () => boolean,
    replace = false,
  ): Promise<R> {
    const operation = this.tail
      .catch(() => undefined)
      .then(async () => {
        const release = await acquireLeaseAsync(this.file);
        try {
          const draft = await this.load();
          const targetFile = this.lastTargetFile;
          const wasCorrupt = this.lastCorrupt;
          const wasUnsafe = this.lastUnsafe;
          if (this.options.rejectCorruptWrite && wasCorrupt) {
            throw new JsonStoreCorruptWriteError();
          }
          if (this.options.rejectUnsafeWrite && wasUnsafe) {
            throw new JsonStoreUnsafeWriteError();
          }
          const result = await mutation(draft);
          if (isCurrent && !isCurrent()) throw new Error("The operation was cancelled.");
          const nextValue = (replace ? result : draft) as T;
          if (this.hasHardening() && this.options.isSafe && !this.options.isSafe(nextValue)) {
            throw new JsonStoreUnsafeWriteError();
          }
          const rawSerialized = this.compact
            ? JSON.stringify(nextValue)
            : JSON.stringify(nextValue, null, 2);
          if (rawSerialized === undefined) {
            throw new TypeError("Value is not JSON-serializable.");
          }
          const serialized = this.compact ? rawSerialized : `${rawSerialized}\n`;
          const serializedBytes = Buffer.from(serialized, "utf8");
          if (
            this.hasHardening() &&
            this.options.maxBytes !== undefined &&
            serializedBytes.length > this.options.maxBytes
          ) {
            throw new JsonStoreUnsafeWriteError();
          }
          const writeTarget = this.hasHardening() ? targetFile : this.file;
          if (
            !wasCorrupt &&
            !wasUnsafe &&
            !this.pendingDirectorySync &&
            fileMatchesForElision(writeTarget, serializedBytes) &&
            (!this.options.lastGoodBackup ||
              fileMatchesForElision(`${writeTarget}.last-good`, serializedBytes))
          ) {
            return result;
          }
          if (this.hasHardening() && wasCorrupt && this.options.preserveCorruptFile !== false) {
            preserveCorruptFileSync(writeTarget);
          }
          this.pendingDirectorySync = true;
          await writeFileAtomic(writeTarget, serializedBytes, { mkdirMode: 0o700, mode: 0o600 });
          this.pendingDirectorySync = false;
          if (this.hasHardening()) {
            if (this.options.lastGoodBackup) {
              const backupPath = `${writeTarget}.last-good`;
              try {
                await writeFileAtomic(backupPath, serializedBytes, {
                  mkdirMode: 0o700,
                  mode: 0o600,
                });
              } catch (backupError) {
                // Never leave a stale `.last-good` snapshot behind after
                // publishing a newer primary; remove it or surface the error.
                try {
                  await rm(backupPath, { force: true });
                } catch {
                  throw backupError;
                }
              }
            }
            this.lastCorrupt = false;
            this.lastUnsafe = false;
          }
          return result;
        } finally {
          await release();
        }
      });
    this.tail = operation;
    return operation;
  }
}
