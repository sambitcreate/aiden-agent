import {
  mkdirSync,
  readFileSync,
  writeFileSync,
  renameSync,
  rmSync,
  openSync,
  closeSync,
  fsyncSync,
  existsSync,
} from "node:fs";
import { access, mkdir, readFile, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { writeJsonAtomic } from "../../../main/services/durable-fs.ts";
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

export function atomicJson(file: string, value: unknown): void {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const temporary = `${file}.${randomUUID()}.tmp`;
  try {
    const fd = openSync(temporary, "wx", 0o600);
    try {
      writeFileSync(fd, `${JSON.stringify(value, null, 2)}\n`);
      fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
    renameSync(temporary, file);
    const parent = openSync(dirname(file), "r");
    try {
      fsyncSync(parent);
    } finally {
      closeSync(parent);
    }
  } finally {
    rmSync(temporary, { force: true });
  }
}

export interface AtomicJsonOptions {
  /** Omit indentation and trailing newline for machine-managed ledgers. */
  compact?: boolean;
}

export async function atomicJsonAsync(
  file: string,
  value: unknown,
  options: AtomicJsonOptions = {},
): Promise<void> {
  await writeJsonAtomic(file, value, {
    mkdirMode: 0o700,
    mode: 0o600,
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
    atomicJson(`${lock}/owner.json`, leaseOwnerMetadata(details));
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

export interface JsonStoreOptions {
  /** Write compact JSON for machine-managed ledgers instead of indented config JSON. */
  compact?: boolean;
}

export class JsonStore<T> {
  readonly file: string;
  readonly fallback: T;
  private readonly compact: boolean;
  private tail: Promise<unknown> = Promise.resolve();
  constructor(file: string, fallback: T, options: JsonStoreOptions = {}) {
    this.file = file;
    this.fallback = fallback;
    this.compact = options.compact === true;
  }
  async load(): Promise<T> {
    return readJsonAsync(this.file, this.fallback);
  }
  save(value: T): Promise<void> {
    const operation = this.tail
      .catch(() => undefined)
      .then(async () => {
        const release = await acquireLeaseAsync(this.file);
        try {
          // Read first so a damaged file is refused, not silently replaced:
          // a save must not erase the evidence of an unreadable config.
          await this.load();
          await atomicJsonAsync(this.file, value, { compact: this.compact });
        } finally {
          await release();
        }
      });
    this.tail = operation;
    return operation;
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
          const result = await mutation(draft);
          if (isCurrent && !isCurrent()) throw new Error("The operation was cancelled.");
          await atomicJsonAsync(this.file, replace ? result : draft, {
            compact: this.compact,
          });
          return result;
        } finally {
          await release();
        }
      });
    this.tail = operation;
    return operation;
  }
}
