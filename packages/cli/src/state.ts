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
import { dirname, join, resolve } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { tryAcquireProcessLifetimeLock } from "../../../main/services/process-lifetime-lock.ts";

export function readJson<T>(file: string, fallback: T): T {
  try {
    return JSON.parse(readFileSync(file, "utf8")) as T;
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

export function atomicJson(file: string, value: unknown, options?: { fsync?: boolean }): void {
  atomicJsonSerialized(file, `${JSON.stringify(value, null, 2)}\n`, options);
}

/** Legacy owner metadata is consulted only after the permanent guard is held. */
function lockOwnerIsLive(lock: string): boolean {
  let owner: unknown;
  try {
    owner = JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")) as unknown;
  } catch {
    return false;
  }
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
      {
        ...details,
        protocol: "flock-v1",
        pid: process.pid,
        argv: process.argv.slice(0, 5),
        startedAt: Date.now(),
        token: randomUUID(),
      },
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

export function leaseGuardPath(file: string): string {
  return `${file}.lease.lock`;
}

export function cliLeaseHelperPath(): string {
  const here = dirname(fileURLToPath(import.meta.url));
  const entry = process.env.AIDEN_CLI_ENTRY;
  const candidates = [
    ...(entry ? [join(dirname(entry), "native/aiden-lease-flock")] : []),
    join(here, "native/aiden-lease-flock"),
    resolve(here, "../native/aiden-lease-flock"),
    join(here, "app/native/aiden-lease-flock"),
    resolve(here, "../../../build/native/aiden-lease-flock"),
  ];
  return candidates.find((candidate) => existsSync(candidate)) ?? candidates[0]!;
}

export class JsonStore<T> {
  readonly file: string;
  readonly fallback: T;
  private tail: Promise<unknown> = Promise.resolve();
  constructor(file: string, fallback: T) {
    this.file = file;
    this.fallback = fallback;
  }
  async load(): Promise<T> {
    return readJson(this.file, this.fallback);
  }
  async save(value: T): Promise<void> {
    await this.update(() => value, undefined, true);
  }
  update<R>(
    mutation: (draft: T) => R | Promise<R>,
    isCurrent?: () => boolean,
    replace = false,
  ): Promise<R> {
    const operation = this.tail
      .catch(() => undefined)
      .then(async () => {
        const release = acquireLease(this.file);
        try {
          let rawBefore: string | undefined;
          try {
            rawBefore = readFileSync(this.file, "utf8");
          } catch {
            // Let this.load() handle ENOENT fallback or surface read errors.
          }
          const draft = await this.load();
          const result = await mutation(draft);
          if (isCurrent && !isCurrent()) throw new Error("The operation was cancelled.");
          const serialized = `${JSON.stringify(replace ? result : draft, null, 2)}\n`;
          if (rawBefore !== undefined && rawBefore === serialized) return result;
          atomicJsonSerialized(this.file, serialized);
          return result;
        } finally {
          release();
        }
      });
    this.tail = operation;
    return operation;
  }
}
