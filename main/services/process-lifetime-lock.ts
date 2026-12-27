import { spawn, spawnSync } from "node:child_process";
import {
  closeSync,
  constants,
  fstatSync,
  mkdirSync,
  openSync,
  realpathSync,
  type Stats,
} from "node:fs";
import { mkdir, open, realpath, type FileHandle } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";

const heldPaths = new Set<string>();
/** Resolves when the current in-process holder releases `canonical`. */
const heldUntil = new Map<string, Promise<void>>();
const releaseHeldPath = new Map<string, () => void>();
/**
 * Helpers that survived SIGKILL long enough for the guard fd (or its stdio
 * pipes) to stay open. A further attempt cannot spawn another helper for the
 * same guard until this settles, or retries would stack behind the same lock.
 */
const unclosedHelpers = new Map<string, Promise<void>>();
const LOCK_HELPER_TIMEOUT_MS = 5_000;
const LOCK_HELPER_CLOSE_WAIT_MS = 500;

function markHeld(canonical: string): void {
  heldPaths.add(canonical);
  let resolveHeld!: () => void;
  heldUntil.set(
    canonical,
    new Promise<void>((resolvePromise) => {
      resolveHeld = resolvePromise;
    }),
  );
  releaseHeldPath.set(canonical, resolveHeld);
}

function markReleased(canonical: string): void {
  heldPaths.delete(canonical);
  releaseHeld(canonical);
}

function releaseHeld(canonical: string): void {
  const resolveHeld = releaseHeldPath.get(canonical);
  releaseHeldPath.delete(canonical);
  heldUntil.delete(canonical);
  resolveHeld?.();
}

function assertNoUnclosedHelper(canonical: string): void {
  if (!unclosedHelpers.has(canonical)) return;
  throw new Error(`Cannot lock ${canonical}: a previous lock helper has not exited yet`);
}

function rememberUnclosedHelper(canonical: string, closed: Promise<void>): void {
  unclosedHelpers.set(canonical, closed);
  void closed.then(() => {
    if (unclosedHelpers.get(canonical) === closed) unclosedHelpers.delete(canonical);
  });
}

function isSafeGuardStat(stat: Stats): boolean {
  return (
    stat.isFile() &&
    stat.nlink === 1 &&
    (stat.mode & 0o077) === 0 &&
    (process.getuid === undefined || stat.uid === process.getuid())
  );
}

/**
 * Wait briefly for a SIGKILLed helper to close. A helper whose grandchild holds
 * the stdio pipes can outlive the wait; it is recorded so later attempts fail
 * fast instead of stacking more helpers behind the guard it still holds.
 */
async function closeWaiter(closed: Promise<void>, canonical: string): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const closedInTime = await Promise.race([
    closed.then(() => true),
    new Promise<boolean>((resolvePromise) => {
      timer = setTimeout(() => resolvePromise(false), LOCK_HELPER_CLOSE_WAIT_MS);
    }),
  ]);
  clearTimeout(timer);
  if (!closedInTime) rememberUnclosedHelper(canonical, closed);
}

function runLockHelperAsync(
  helper: string,
  fd: number,
  canonical: string,
  timeoutMs: number,
): Promise<0 | 10> {
  return new Promise<0 | 10>((resolvePromise, rejectPromise) => {
    const child = spawn(helper, [], {
      stdio: ["ignore", "pipe", "pipe", fd],
    });
    const closed = new Promise<void>((resolveClosed) => child.once("close", () => resolveClosed()));
    let stderr = "";
    let settled = false;
    let timedOut = false;

    const finish = (outcome: { ok: true; status: 0 | 10 } | { ok: false; error: Error }) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (outcome.ok) resolvePromise(outcome.status);
      else rejectPromise(outcome.error);
    };

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGKILL");
      // A killed helper keeps a dup of the guard fd until it is reaped. Reject
      // only after `close`, so a retry cannot race the lock it still holds.
      void closeWaiter(closed, canonical).then(() => {
        finish({
          ok: false,
          error: new Error(`Cannot lock ${canonical}: helper timed out after ${timeoutMs}ms`),
        });
      });
    }, timeoutMs);

    child.stderr?.setEncoding("utf8");
    child.stderr?.on("data", (chunk: string) => {
      if (stderr.length < 4_096) stderr += chunk;
    });
    child.stdout?.resume();

    child.once("error", (error) => {
      finish({
        ok: false,
        error: new Error(`Cannot lock ${canonical}: ${error.message}`),
      });
    });

    child.once("close", (code, signal) => {
      if (timedOut) return;
      if (signal || (code !== 0 && code !== 10)) {
        finish({
          ok: false,
          error: new Error(
            `Cannot lock ${canonical}: ${signal ?? (stderr.trim() || `helper exit ${code}`)}`,
          ),
        });
        return;
      }
      finish({ ok: true, status: code });
    });
  });
}

export function desktopLeaseHelperPath(
  runtime: {
    defaultApp: boolean;
    resourcesPath?: string;
    cwd: string;
  } = {
    defaultApp: process.defaultApp === true,
    resourcesPath: typeof process.resourcesPath === "string" ? process.resourcesPath : undefined,
    cwd: process.cwd(),
  },
): string {
  return runtime.defaultApp !== true && runtime.resourcesPath
    ? resolve(runtime.resourcesPath, "..", "Helpers", "aiden-lease-flock")
    : resolve(runtime.cwd, "build", "native", "aiden-lease-flock");
}

/**
 * `flock` belongs to an open file description on macOS and Linux. The short
 * helper locks a duplicate of our fd 3, then exits; this process retains the
 * same description until release or death. An unrelated read/open/close of the
 * guard cannot cancel this lock, unlike a POSIX SQLite transaction lock.
 */
export function tryAcquireProcessLifetimeLock(file: string, helper: string): (() => void) | null {
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const canonical = join(realpathSync(dirname(file)), basename(file));
  if (heldPaths.has(canonical)) return null;
  assertNoUnclosedHelper(canonical);
  markHeld(canonical);
  let fd: number | undefined;
  try {
    fd = openSync(canonical, constants.O_RDWR | constants.O_CREAT | constants.O_NOFOLLOW, 0o600);
    const stat = fstatSync(fd);
    if (!isSafeGuardStat(stat)) {
      throw new Error(`Unsafe lease guard at ${canonical}`);
    }
    const result = spawnSync(helper, [], {
      stdio: ["ignore", "pipe", "pipe", fd],
      timeout: LOCK_HELPER_TIMEOUT_MS,
      encoding: "utf8",
    });
    if (result.error || result.signal || (result.status !== 0 && result.status !== 10)) {
      throw new Error(
        `Cannot lock ${canonical}: ${result.error?.message ?? result.signal ?? result.stderr?.trim() ?? `helper exit ${result.status}`}`,
      );
    }
    if (result.status === 10) {
      closeSync(fd);
      markReleased(canonical);
      return null;
    }
  } catch (error) {
    if (fd !== undefined) closeSync(fd);
    markReleased(canonical);
    throw error;
  }
  const heldFd = fd;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    closeSync(heldFd);
    markReleased(canonical);
  };
}

/**
 * Async equivalent of {@link tryAcquireProcessLifetimeLock} for long-lived
 * server event loops. Cross-process contention is reported at once; a lease
 * this process already holds is waited for, so two stores for one file
 * serialize instead of telling a paired client another process owns it.
 */
export async function tryAcquireProcessLifetimeLockAsync(
  file: string,
  helper: string,
  timeoutMs = LOCK_HELPER_TIMEOUT_MS,
): Promise<(() => Promise<void>) | null> {
  await mkdir(dirname(file), { recursive: true, mode: 0o700 });
  const canonical = join(await realpath(dirname(file)), basename(file));
  for (;;) {
    const held = heldUntil.get(canonical);
    if (!held) break;
    await held;
  }
  assertNoUnclosedHelper(canonical);
  markHeld(canonical);
  let handle: FileHandle | undefined;
  try {
    handle = await open(
      canonical,
      constants.O_RDWR | constants.O_CREAT | constants.O_NOFOLLOW,
      0o600,
    );
    const stat = await handle.stat();
    if (!isSafeGuardStat(stat)) {
      throw new Error(`Unsafe lease guard at ${canonical}`);
    }
    const status = await runLockHelperAsync(helper, handle.fd, canonical, timeoutMs);
    if (status === 10) {
      await handle.close();
      markReleased(canonical);
      return null;
    }
  } catch (error) {
    if (handle !== undefined) await handle.close().catch(() => undefined);
    markReleased(canonical);
    throw error;
  }
  const heldHandle = handle;
  let released = false;
  let releasePromise: Promise<void> | undefined;
  return () => {
    if (released) return releasePromise ?? Promise.resolve();
    released = true;
    releasePromise = (async () => {
      try {
        await heldHandle.close();
      } finally {
        markReleased(canonical);
      }
    })();
    return releasePromise;
  };
}
