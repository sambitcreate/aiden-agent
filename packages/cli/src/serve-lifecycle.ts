/**
 * Background lifecycle for `aiden serve`: detached spawn with stdio redirected
 * to <agentDir>/serve.log, readiness polled on the control socket, and stop/status
 * driven by the serve lease's owner.json PID (state.ts acquireLease).
 *
 * The same `serve.lock` is also taken briefly by one-shot `schedule`/`workspace`
 * commands when the daemon is down, so PID verification distinguishes three
 * cases for legacy metadata — our daemon (`<entry> serve`), another live Aiden
 * process holding the lock legitimately, and a recycled foreign PID. Newer
 * metadata is stale whenever its OS guard is free, even if the PID was reused.
 */

import {
  ensurePrivateDirectory,
  hardenPrivateFile,
} from "../../../main/services/private-storage.ts";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  closeSync,
  constants,
  existsSync,
  fchmodSync,
  fstatSync,
  ftruncateSync,
  lstatSync,
  openSync,
  readFileSync,
  readSync,
  realpathSync,
  renameSync,
  rmSync,
  writeSync,
} from "node:fs";
import { open, readFile, rename, rm } from "node:fs/promises";
import { createConnection } from "node:net";
import { join, relative, resolve } from "node:path";
import { assertDaemonSocketPathFits, daemonSocket } from "./daemon-control.ts";
import { acquireLease, cliLeaseHelperPath, leaseGuardPath, readJson } from "./state.ts";
import { tryAcquireProcessLifetimeLock } from "../../../main/services/process-lifetime-lock.ts";
import {
  watchMcpProcessGroupRecords,
  type McpProcessGroupRecord,
} from "../../../main/services/mcp-stdio-transport.js";
import { listObservedProcesses } from "../../../main/shared/process-group.js";
import {
  decideServeStopDeadline,
  decideServeStopStart,
  type ServeOwnerObservation,
  type ServeProcessClass,
} from "./serve-ownership.ts";

const SERVE_LOCK = "serve.lock";
const SERVE_LOG = "serve.log";
const SERVE_LOG_BACKUP = "serve.log.1";
const START_LOCK = "serve-start";
const MCP_GROUPS = "mcp-groups.json";

/** Rotate serve.log once it exceeds 10 MiB, retaining one bounded backup (`serve.log.1`). */
export const SERVE_LOG_MAX_BYTES = 10 * 1024 * 1024;
const SERVE_LOG_COPY_CHUNK_BYTES = 64 * 1024;

function writeLogTailBackup(
  sourceFd: number,
  backupPath: string,
  size: number,
  maxBytes: number,
): void {
  const bytesToCopy = Math.min(size, maxBytes);
  const startOffset = size - bytesToCopy;
  const temp = `${backupPath}.${randomUUID()}.tmp`;
  try {
    const destFd = openSync(temp, "wx", 0o600);
    try {
      if (process.platform !== "win32") fchmodSync(destFd, 0o600);
      const buffer = Buffer.allocUnsafe(Math.min(SERVE_LOG_COPY_CHUNK_BYTES, bytesToCopy));
      let offset = startOffset;
      let remaining = bytesToCopy;
      while (remaining > 0) {
        const readLength = Math.min(buffer.length, remaining);
        const bytesRead = readSync(sourceFd, buffer, 0, readLength, offset);
        if (bytesRead <= 0) break;
        let written = 0;
        while (written < bytesRead) {
          written += writeSync(destFd, buffer, written, bytesRead - written);
        }
        offset += bytesRead;
        remaining -= bytesRead;
      }
    } finally {
      closeSync(destFd);
    }
    renameSync(temp, backupPath);
  } finally {
    rmSync(temp, { force: true });
  }
}

function fdAppendFlag(fd: number): boolean | undefined {
  if (process.platform !== "linux") return undefined;
  try {
    const info = readFileSync(`/proc/self/fdinfo/${fd}`, "utf8");
    const match = /^flags:\s*([0-7]+)/mu.exec(info);
    if (!match) return undefined;
    return (Number.parseInt(match[1]!, 8) & constants.O_APPEND) !== 0;
  } catch {
    return undefined;
  }
}

function stdioTargetsLog(logStat: { dev: number; ino: number }, trustedAppend: boolean): boolean {
  let matched = false;
  for (const fd of [1, 2]) {
    try {
      const stat = fstatSync(fd);
      if (stat.dev === logStat.dev && stat.ino === logStat.ino) {
        matched = true;
        const appendFlag = fdAppendFlag(fd);
        if (appendFlag === false) return false;
        if (appendFlag === undefined && !trustedAppend) return false;
      }
    } catch {
      /* fd closed or unavailable */
    }
  }
  return matched;
}

/**
 * Bound `<agentDir>/serve.log` to `maxBytes` plus one `serve.log.1` backup.
 * At daemon startup (`copyTruncate: false`), rotates via rename (up to 2x
 * `maxBytes`) or tail-copy when larger. While running (`copyTruncate: true`),
 * verifies via fd that stdio points at `serve.log` in append mode (verified
 * via `/proc/self/fdinfo` on Linux, or `trustedAppend: true` for daemon/launchd
 * `O_APPEND` descriptors; `forceCopyTruncate` is for tests), copies at most the
 * trailing `maxBytes` into `serve.log.1`, and truncates the verified fd in
 * place so inherited `O_APPEND` descriptors keep writing from offset 0 without
 * creating NUL-byte sparse loops on non-append shell redirections (`>`).
 * Best-effort: never throws.
 */
export function rotateServeLogIfNeeded(
  agentDir: string,
  options: {
    maxBytes?: number;
    copyTruncate?: boolean;
    forceCopyTruncate?: boolean;
    trustedAppend?: boolean;
  } = {},
): boolean {
  const maxBytes = options.maxBytes ?? SERVE_LOG_MAX_BYTES;
  if (!Number.isSafeInteger(maxBytes) || maxBytes <= 0) return false;
  const log = join(agentDir, SERVE_LOG);
  const backup = join(agentDir, SERVE_LOG_BACKUP);
  try {
    const preStat = lstatSync(log);
    if (preStat.isSymbolicLink() || !preStat.isFile() || preStat.size <= maxBytes) return false;
    const openFlags =
      (options.copyTruncate ? constants.O_RDWR : constants.O_RDONLY) |
      (constants.O_NOFOLLOW ?? 0) |
      (constants.O_NONBLOCK ?? 0);
    let fd: number | undefined = openSync(log, openFlags);
    try {
      const stat = fstatSync(fd);
      if (
        !stat.isFile() ||
        stat.nlink !== 1 ||
        (typeof process.getuid === "function" && stat.uid !== process.getuid()) ||
        stat.size <= maxBytes
      ) {
        return false;
      }
      if (options.copyTruncate) {
        if (!options.forceCopyTruncate && !stdioTargetsLog(stat, options.trustedAppend === true)) {
          return false;
        }
        if (process.platform !== "win32" && (stat.mode & 0o7777) !== 0o600) {
          fchmodSync(fd, 0o600);
        }
        writeLogTailBackup(fd, backup, stat.size, maxBytes);
        ftruncateSync(fd, 0);
        return true;
      }
      if (stat.size <= maxBytes * 2) {
        if (process.platform !== "win32" && (stat.mode & 0o7777) !== 0o600) {
          fchmodSync(fd, 0o600);
        }
        closeSync(fd);
        fd = undefined;
        renameSync(log, backup);
        return true;
      }
      writeLogTailBackup(fd, backup, stat.size, maxBytes);
      closeSync(fd);
      fd = undefined;
      rmSync(log, { force: true });
      return true;
    } finally {
      if (fd !== undefined) closeSync(fd);
    }
  } catch {
    return false;
  }
}

interface ServeOwner {
  protocol?: string;
  pid?: number;
  /** Recorded by acquireLease — the owner's own argv, verbatim. */
  argv?: unknown;
  startedAt?: number;
  token?: string;
  /** Set only by a daemon that startDaemon spawned in its own process group. */
  detached?: unknown;
}

/** Tells a `serve` child that startDaemon spawned it detached. */
export const DETACHED_SERVE_ENV = "AIDEN_SERVE_DETACHED";

function processGroupId(pid: number): number | undefined {
  try {
    const out = spawnSync("ps", ["-o", "pgid=", "-p", String(pid)], {
      encoding: "utf8",
      timeout: 2_000,
    });
    // A hung ps times out with a null status: the group is unknown.
    const pgid = out.status === 0 ? Number(out.stdout.trim()) : NaN;
    return Number.isSafeInteger(pgid) && pgid > 0 ? pgid : undefined;
  } catch {
    return undefined;
  }
}

export interface ObservedProcess {
  pid: number;
  ppid: number;
  pgid: number;
  uid?: number;
  zombie?: boolean;
  startId?: string;
}

export interface RecordedMcpGroupSurvivor {
  pid: number;
  startId: string;
}

export interface RecordedMcpGroup {
  pgid: number;
  leaderStartId?: string;
  survivors?: readonly RecordedMcpGroupSurvivor[];
}

async function readServeOwnerAsync(lock: string): Promise<ServeOwner | undefined> {
  try {
    return JSON.parse(await readFile(join(lock, "owner.json"), "utf8")) as ServeOwner;
  } catch {
    return undefined;
  }
}

/**
 * Publishes the serving process's live stdio MCP process groups beside its lease
 * owner, including kernel start-ID incarnation proof for any survivors captured
 * when a wrapper leader exited. Each server leads its own group, outside the
 * daemon's, and a SIGKILL skips the daemon's own cleanup, so a forced `serve stop`
 * ends them from here.
 *
 * Changes coalesce into one async fsync+rename of `mcp-groups.json` while a
 * snapshot is pending, and the listener returns a promise resolving after that
 * snapshot is durably renamed so transport lifecycle points can await it. The
 * returned async stop function flushes any pending snapshot, awaits an in-flight
 * rename, and surfaces write errors; await it before releasing the lease.
 */
export function recordServeMcpGroups(agentDir: string): () => Promise<void> {
  const lock = join(agentDir, SERVE_LOCK);
  const target = join(lock, MCP_GROUPS);
  let accepting = true;
  let scheduled = false;
  let activeFlush: Promise<void> | undefined;
  let pendingRecords: readonly McpProcessGroupRecord[] | undefined;
  let pendingPromise: Promise<void> | undefined;
  let pendingWaiters: Array<{ resolve: () => void; reject: (error: unknown) => void }> = [];
  let lastError: unknown;
  let stopped: Promise<void> | undefined;

  const writeSnapshot = async (records: readonly McpProcessGroupRecord[]): Promise<void> => {
    const owner = await readServeOwnerAsync(lock);
    const token =
      owner?.pid === process.pid && typeof owner.token === "string" ? owner.token : undefined;
    const groups = records.map((record) => record.pgid);
    const payload = `${JSON.stringify(
      {
        pid: process.pid,
        ...(token ? { token } : {}),
        groups,
        groupRecords: records,
      },
      null,
      2,
    )}\n`;
    const temporary = `${target}.${randomUUID()}.tmp`;
    let createdTemporary = false;
    try {
      // Never mkdir `lock`: opening directly fails closed if the lease directory was released.
      const handle = await open(temporary, "wx", 0o600);
      createdTemporary = true;
      try {
        await handle.writeFile(payload, "utf8");
        await handle.sync();
      } finally {
        await handle.close();
      }
      await rename(temporary, target);
      createdTemporary = false;
      try {
        const parent = await open(lock, "r");
        try {
          await parent.sync();
        } finally {
          await parent.close();
        }
      } catch {
        /* best effort directory sync */
      }
    } catch (error) {
      // A released serve.lock directory is not recreated and needs no snapshot.
      if ((error as NodeJS.ErrnoException)?.code === "ENOENT") return;
      throw error;
    } finally {
      if (createdTemporary) {
        await rm(temporary, { force: true }).catch(() => undefined);
      }
    }
  };

  const drain = (): Promise<void> | undefined => {
    if (activeFlush) return activeFlush;
    if (!pendingPromise) return undefined;
    const run = (async () => {
      try {
        while (pendingPromise) {
          const records = pendingRecords!;
          const waiters = pendingWaiters;
          pendingRecords = undefined;
          pendingWaiters = [];
          pendingPromise = undefined;
          try {
            await writeSnapshot(records);
            lastError = undefined;
            for (const waiter of waiters) waiter.resolve();
          } catch (error) {
            lastError = error;
            for (const waiter of waiters) waiter.reject(error);
          }
        }
      } finally {
        activeFlush = undefined;
      }
    })();
    activeFlush = run;
    return run;
  };

  const unsubscribe = watchMcpProcessGroupRecords((records) => {
    if (!accepting) return Promise.resolve();
    pendingRecords = records;
    if (!pendingPromise) {
      pendingPromise = new Promise<void>((resolve, reject) => {
        pendingWaiters.push({ resolve, reject });
      });
    }
    if (!activeFlush && !scheduled) {
      scheduled = true;
      queueMicrotask(() => {
        scheduled = false;
        void drain();
      });
    }
    return pendingPromise;
  });

  return () => {
    if (stopped) return stopped;
    accepting = false;
    unsubscribe();
    stopped = (async () => {
      for (;;) {
        if (activeFlush) {
          await activeFlush;
          continue;
        }
        const run = drain();
        if (run) {
          await run;
          continue;
        }
        break;
      }
      if (lastError !== undefined) {
        const error = lastError;
        lastError = undefined;
        throw error;
      }
    })();
    return stopped;
  };
}

function isDescendantOfAny(
  proc: ObservedProcess,
  roots: ReadonlySet<number>,
  byPid: ReadonlyMap<number, ObservedProcess>,
): boolean {
  if (roots.has(proc.pid)) return true;
  const visited = new Set<number>([proc.pid]);
  let parentPid = proc.ppid;
  while (validPid(parentPid)) {
    if (roots.has(parentPid)) return true;
    if (visited.has(parentPid)) return false;
    visited.add(parentPid);
    const parent = byPid.get(parentPid);
    if (!parent) return false;
    parentPid = parent.ppid;
  }
  return false;
}

/**
 * Selects which recorded MCP process groups belong to `daemonPid` and may be
 * force-stopped when the daemon is SIGKILLed:
 * - A group whose leader PID is currently held by a process outside the
 *   daemon's tree (or whose kernel start ID mismatches the recorded leader
 *   incarnation) was recycled and is never signalled.
 * - A group with a live or zombie member descended from `daemonPid` is owned.
 * - A leaderless group (`pid === group` already exited and was reaped, e.g. an
 *   `npx`/`uvx` wrapper whose grandchild server outlived it) is owned ONLY when
 *   it carries recorded process-incarnation proof (`survivors` with `{ pid, startId }`)
 *   that matches a current same-UID member of the group (and a live non-zombie
 *   member is or descends from that verified survivor). Same-UID membership alone
 *   is never sufficient, so a stale PGID reused by an unrelated same-UID wrapper
 *   that exits fails closed.
 */
export function selectDaemonMcpGroups(
  daemonPid: number,
  recordedGroups: readonly (number | RecordedMcpGroup)[],
  processes: readonly ObservedProcess[],
  options: { daemonPgid?: number; daemonUid?: number } = {},
): number[] {
  const byPid = new Map<number, ObservedProcess>();
  const byPgid = new Map<number, ObservedProcess[]>();
  for (const proc of processes) {
    byPid.set(proc.pid, proc);
    let members = byPgid.get(proc.pgid);
    if (!members) {
      members = [];
      byPgid.set(proc.pgid, members);
    }
    members.push(proc);
  }
  const daemonProc = byPid.get(daemonPid);
  const daemonPgid = options.daemonPgid ?? daemonProc?.pgid;
  const daemonUid = daemonProc?.uid ?? options.daemonUid;
  const daemonRoots = new Set<number>([daemonPid]);
  const isDescendantOfDaemon = (proc: ObservedProcess): boolean => {
    if (proc.pid === daemonPid) return false;
    return isDescendantOfAny(proc, daemonRoots, byPid);
  };
  const owned = new Set<number>();
  for (const entry of recordedGroups) {
    const group = typeof entry === "number" ? entry : entry.pgid;
    const leaderStartId = typeof entry === "number" ? undefined : entry.leaderStartId;
    const recordedSurvivors = typeof entry === "number" ? [] : (entry.survivors ?? []);
    if (!validPid(group) || group === daemonPid || group === daemonPgid) continue;
    const members = byPgid.get(group);
    if (!members || members.length === 0) continue;
    const leader = byPid.get(group);
    if (leader) {
      if (!isDescendantOfDaemon(leader)) continue;
      if (leaderStartId && leader.startId && leader.startId !== leaderStartId) continue;
    }
    if (members.some((member) => isDescendantOfDaemon(member))) {
      owned.add(group);
      continue;
    }
    const liveMembers = members.filter((member) => !member.zombie);
    if (liveMembers.length === 0) continue;
    if (daemonUid !== undefined && liveMembers.some((member) => member.uid !== daemonUid)) continue;
    // Fail closed for leaderless groups unless a member proves the recorded incarnation.
    const validSurvivors = recordedSurvivors.filter(
      (survivor) =>
        validPid(survivor.pid) &&
        survivor.pid !== group &&
        survivor.pid !== daemonPid &&
        typeof survivor.startId === "string" &&
        survivor.startId.length > 0,
    );
    if (validSurvivors.length === 0) continue;
    const verifiedSurvivorPids = new Set<number>();
    for (const member of members) {
      if (daemonUid !== undefined && member.uid !== daemonUid) continue;
      if (typeof member.startId !== "string" || member.startId.length === 0) continue;
      if (
        validSurvivors.some(
          (survivor) => survivor.pid === member.pid && survivor.startId === member.startId,
        )
      ) {
        verifiedSurvivorPids.add(member.pid);
      }
    }
    if (verifiedSurvivorPids.size === 0) continue;
    if (liveMembers.some((member) => isDescendantOfAny(member, verifiedSurvivorPids, byPid))) {
      owned.add(group);
    }
  }
  return [...owned];
}

function parseRecordedMcpGroups(
  recorded: { groups?: unknown; groupRecords?: unknown },
  daemonPid: number,
): RecordedMcpGroup[] {
  if (Array.isArray(recorded.groupRecords)) {
    const parsed: RecordedMcpGroup[] = [];
    for (const item of recorded.groupRecords) {
      if (!item || typeof item !== "object") continue;
      const raw = item as { pgid?: unknown; leaderStartId?: unknown; survivors?: unknown };
      if (!validPid(raw.pgid) || raw.pgid === daemonPid) continue;
      const leaderStartId =
        typeof raw.leaderStartId === "string" && raw.leaderStartId.length > 0
          ? raw.leaderStartId
          : undefined;
      const survivors: RecordedMcpGroupSurvivor[] = [];
      if (Array.isArray(raw.survivors)) {
        for (const survivor of raw.survivors) {
          if (!survivor || typeof survivor !== "object") continue;
          const s = survivor as { pid?: unknown; startId?: unknown };
          if (validPid(s.pid) && typeof s.startId === "string" && s.startId.length > 0) {
            survivors.push({ pid: s.pid, startId: s.startId });
          }
        }
      }
      parsed.push({
        pgid: raw.pgid,
        ...(leaderStartId ? { leaderStartId } : {}),
        survivors,
      });
    }
    return parsed;
  }
  if (!Array.isArray(recorded.groups)) return [];
  return recorded.groups
    .filter((group): group is number => validPid(group) && group !== daemonPid)
    .map((pgid) => ({ pgid, survivors: [] }));
}

/**
 * The recorded MCP groups of daemon `pid` that still belong to it, read before
 * the daemon dies and its live children are reparented. Covers both direct
 * children and incarnation-verified orphaned grandchild servers whose wrapper exited.
 */
function daemonMcpGroups(agentDir: string, pid: number, owner?: ServeOwner): number[] {
  let recorded:
    | { pid?: unknown; token?: unknown; groups?: unknown; groupRecords?: unknown }
    | undefined;
  try {
    recorded = readJson<
      { pid?: unknown; token?: unknown; groups?: unknown; groupRecords?: unknown } | undefined
    >(join(agentDir, SERVE_LOCK, MCP_GROUPS), undefined);
  } catch {
    return [];
  }
  if (
    recorded?.pid !== pid ||
    (!Array.isArray(recorded.groups) && !Array.isArray(recorded.groupRecords))
  )
    return [];
  if (
    typeof recorded.token === "string" &&
    typeof owner?.token === "string" &&
    recorded.token !== owner.token
  )
    return [];
  const wanted = parseRecordedMcpGroups(recorded, pid);
  if (!wanted.length) return [];
  const processes = listObservedProcesses({
    exactStartIdForPgids: new Set(wanted.map((entry) => entry.pgid)),
  });
  if (!processes) return [];
  return selectDaemonMcpGroups(pid, wanted, processes, {
    daemonUid: typeof process.getuid === "function" ? process.getuid() : undefined,
  });
}

function serveOwner(agentDir: string): ServeOwner | undefined {
  try {
    return readJson<ServeOwner | undefined>(join(agentDir, SERVE_LOCK, "owner.json"), undefined);
  } catch {
    // Corrupt owner.json is treated as a dead owner so recovery still works.
    return undefined;
  }
}

function validPid(pid: unknown): pid is number {
  return typeof pid === "number" && Number.isSafeInteger(pid) && pid > 0;
}

/** True when the PID refers to a live process (EPERM still means alive). */
export function pidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

/** A process's command line, or undefined when the platform cannot report it. */
function processCommandLine(pid: number): string | undefined {
  try {
    const proc = `/proc/${pid}/cmdline`;
    if (existsSync(proc)) return readFileSync(proc, "utf8").replaceAll("\0", " ");
  } catch {
    /* fall through to ps */
  }
  try {
    const out = spawnSync("ps", ["-o", "args=", "-p", String(pid)], {
      encoding: "utf8",
      timeout: 2_000,
    });
    if (out.status === 0 && out.stdout) return out.stdout;
  } catch {
    /* ps unavailable */
  }
  return undefined;
}

/** Every path spelling this CLI invocation might appear under in a cmdline. */
function cliEntryCandidates(): string[] {
  const candidates = new Set<string>();
  // cli.ts records the realpath'd entry for exactly this kind of identity
  // check; only trust it when it still names a real file (env is spoofable).
  const envEntry = process.env.AIDEN_CLI_ENTRY?.trim();
  if (envEntry && existsSync(envEntry)) candidates.add(envEntry);
  const argv1 = process.argv[1];
  if (argv1) {
    const resolved = resolve(argv1);
    candidates.add(resolved);
    try {
      candidates.add(realpathSync(resolved));
    } catch {
      /* keep resolved */
    }
    // A process launched with a relative entry (e.g. `node --test
    // tests/x.mjs`) shows the relative spelling in its cmdline.
    const relativeEntry = relative(process.cwd(), resolved);
    if (relativeEntry && !relativeEntry.startsWith("..") && relativeEntry !== resolved) {
      candidates.add(relativeEntry);
      try {
        candidates.add(relative(process.cwd(), realpathSync(resolved)));
      } catch {
        /* keep */
      }
    }
  }
  return [...candidates];
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** Process names that may legitimately exec the CLI entry. */
const RUNTIME_ARGV0 = /(?:^|[/\\])(?:node(?:js)?|bun|deno|tsx|aiden(?:-cli)?)(?:\.exe)?$/iu;

/**
 * Classify the process behind a recorded PID:
 * - "daemon": cmdline shows `<entry> serve` (the exact argv startDaemon spawns).
 * - "aiden": cmdline shows the CLI entry with a different subcommand — a live,
 *   legitimate lease holder (e.g. a `schedule` fallback); never disturbed.
 * - "foreign": cmdline inspectable and is not our CLI at all — a recycled PID.
 * - "unknown": cmdline cannot be inspected on this platform.
 */
function classifyPid(pid: number, owner?: ServeOwner): ServeProcessClass {
  const command = processCommandLine(pid)?.trim();
  if (command === undefined) return "unknown";
  // Strongest check: acquireLease records the owner's argv, so matching the
  // recorded invocation verbatim identifies the owner regardless of how this
  // checker was launched (relative entries, symlinks, other working dirs,
  // or a different install of the CLI sharing the agent dir).
  const recorded = Array.isArray(owner?.argv)
    ? owner.argv.filter((arg): arg is string => typeof arg === "string")
    : undefined;
  if (recorded && recorded.length >= 2) {
    const prefix = recorded.join(" ");
    if (command === prefix || command.startsWith(`${prefix} `)) {
      return recorded[2] === "serve" ? "daemon" : "aiden";
    }
    // The recorded owner's cmdline no longer matches — its PID was recycled;
    // classify the live process on its own merits below.
  }
  const candidates = cliEntryCandidates();
  if (candidates.length === 0) return "unknown";
  // Token-boundary matching only: `cli.js server`/`servex` are not the daemon,
  // and the entry must be argv0 or follow a JS-runtime argv0 — an editor that
  // happens to have `cli.js serve` among its arguments is not ours.
  const argv0 = command.split(/\s/, 1)[0] ?? "";
  const runtimeArgv0 = RUNTIME_ARGV0.test(argv0);
  const matches = (suffix: string): boolean =>
    candidates.some((candidate) => {
      const found = command.match(new RegExp(`(?:^|\\s)${escapeRegExp(candidate)}${suffix}`));
      return !!found && (found.index === 0 || runtimeArgv0);
    });
  if (matches("\\s+serve(?:\\s|$)")) return "daemon";
  return matches("(?:\\s|$)") ? "aiden" : "foreign";
}

function sameOwner(current: ServeOwner | undefined, expected: ServeOwner): boolean {
  return (
    current?.pid === expected.pid &&
    current?.startedAt === expected.startedAt &&
    current?.token === expected.token &&
    current?.protocol === expected.protocol
  );
}

/** Cleanup owns the same permanent guard as the daemon. Re-evaluate after taking it. */
function clearServeArtifacts(agentDir: string, expected?: ServeOwner): boolean {
  ensurePrivateDirectory(agentDir, "reject");
  const lock = join(agentDir, SERVE_LOCK);
  const release = tryAcquireProcessLifetimeLock(
    leaseGuardPath(join(agentDir, "serve")),
    cliLeaseHelperPath(),
  );
  if (!release) return false;
  try {
    const current = serveOwner(agentDir);
    if (expected && !sameOwner(current, expected)) return false;
    if (
      current &&
      current.protocol !== "flock-v1" &&
      validPid(current.pid) &&
      pidAlive(current.pid) &&
      classifyPid(current.pid, current) !== "foreign"
    )
      return false;
    if (!existsSync(lock)) return false;
    rmSync(lock, { recursive: true, force: true });
    rmSync(daemonSocket(agentDir), { force: true });
    return true;
  } finally {
    release();
  }
}

/**
 * Drop a serve lock left behind by a killed daemon or a crashed one-shot
 * command. The guard decides for new metadata; legacy metadata also requires
 * a dead owner or a verifiably recycled foreign PID.
 */
export function recoverStaleServeLease(agentDir: string): boolean {
  ensurePrivateDirectory(agentDir, "reject");
  const lock = join(agentDir, SERVE_LOCK);
  if (!existsSync(lock)) return false;
  return clearServeArtifacts(agentDir);
}

export function daemonStatus(agentDir: string): {
  running: boolean;
  pid?: number;
  startedAt?: number;
  socket: string;
  log: string;
} {
  recoverStaleServeLease(agentDir);
  const owner = serveOwner(agentDir);
  const socket = daemonSocket(agentDir);
  const klass =
    owner && validPid(owner.pid) && pidAlive(owner.pid) ? classifyPid(owner.pid, owner) : undefined;
  const running = !!klass && klass !== "foreign" && klass !== "aiden" && existsSync(socket);
  return {
    running,
    ...(owner?.pid ? { pid: owner.pid } : {}),
    ...(owner?.startedAt ? { startedAt: owner.startedAt } : {}),
    socket,
    log: join(agentDir, SERVE_LOG),
  };
}

async function waitForSocket(
  agentDir: string,
  child: Pick<ChildProcess, "pid" | "exitCode" | "once">,
  timeoutMs: number,
): Promise<void> {
  const socket = daemonSocket(agentDir);
  const deadline = Date.now() + timeoutMs;
  let exited = false;
  child.once("exit", () => {
    exited = true;
  });
  // A spawn 'error' without 'exit' must not burn the whole timeout.
  child.once("error", () => {
    exited = true;
  });
  while (Date.now() < deadline) {
    if (exited || child.exitCode !== null) {
      throw new Error(
        `The daemon exited during startup (code ${child.exitCode ?? "unknown"}). See ${join(agentDir, SERVE_LOG)}.`,
      );
    }
    if (
      existsSync(socket) &&
      serveOwner(agentDir)?.pid === child.pid &&
      (await new Promise<boolean>((resolveReady) => {
        const connection = createConnection(socket);
        const timer = setTimeout(() => {
          connection.destroy();
          resolveReady(false);
        }, 250);
        connection.once("connect", () => {
          clearTimeout(timer);
          connection.destroy();
          resolveReady(true);
        });
        connection.once("error", () => {
          clearTimeout(timer);
          resolveReady(false);
        });
      }))
    )
      return;
    await new Promise((resolveWait) => setTimeout(resolveWait, 150));
  }
  throw new Error(
    `The daemon did not open its control socket within ${Math.round(timeoutMs / 1000)}s. See ${join(agentDir, SERVE_LOG)}.`,
  );
}

/**
 * Serialize `serve --daemon` startups through a short-lived lease of their own
 * so two invocations cannot both pass the not-running check and spawn twice.
 * A crashed starter's lock is reclaimed by the same dead-PID rule as serve.lock.
 */
function acquireStartLease(agentDir: string): () => void {
  try {
    // acquireLease itself reclaims dead-owner and stale-debris locks; a throw
    // here means a live starter (or one inside its mid-acquire window).
    return acquireLease(join(agentDir, START_LOCK));
  } catch {
    throw new Error("Another daemon start is already in progress.");
  }
}

/**
 * Spawn `aiden serve` detached and wait for its control socket. Remote is on
 * unless `remote` is false; the child never opens a startup pairing window.
 */
export async function startDaemon(
  agentDir: string,
  options: { remote?: boolean; timeoutMs?: number } = {},
): Promise<{ pid: number; log: string }> {
  // The control socket is a filesystem path — on Windows it becomes a named
  // pipe with no file, so readiness polling and PID classification cannot work.
  if (process.platform === "win32") {
    throw new Error(
      "`aiden serve --daemon` is not supported on Windows; run `aiden serve` in the foreground instead.",
    );
  }
  assertDaemonSocketPathFits(agentDir);
  ensurePrivateDirectory(agentDir, "reject");
  const releaseStart = acquireStartLease(agentDir);
  try {
    recoverStaleServeLease(agentDir);
    if (daemonStatus(agentDir).running) throw new Error("The Aiden daemon is already running.");
    // The child removes a leftover socket after it acquires the serve lease.
    const entry = process.argv[1];
    if (!entry)
      throw new Error("Cannot determine the Aiden CLI entry point for a background daemon.");
    const log = join(agentDir, SERVE_LOG);
    hardenPrivateFile(log);
    rotateServeLogIfNeeded(agentDir);
    const logFd = openSync(log, "a", 0o600);
    let child: ChildProcess;
    try {
      child = spawn(
        process.execPath,
        [
          ...(entry.endsWith(".ts") || entry.endsWith(".mts")
            ? ["--experimental-strip-types"]
            : []),
          resolve(entry),
          "serve",
          ...(options.remote === false ? ["--no-remote"] : []),
          "--no-pair",
        ],
        {
          detached: true,
          stdio: ["ignore", logFd, logFd],
          env: { ...process.env, [DETACHED_SERVE_ENV]: "1" },
        },
      );
    } catch (error) {
      closeSync(logFd);
      throw error;
    }
    closeSync(logFd);
    // Swallow late 'error' events so a spawn failure cannot crash the CLI.
    child.on("error", () => undefined);
    child.unref();
    if (!child.pid) throw new Error("The daemon process could not be started.");
    const childPid = child.pid;
    // The child is detached (its own process group) — signal the group so
    // early-spawned grandchildren (workers, MCP servers) are not orphaned.
    const killTree = (signal: "SIGTERM" | "SIGKILL"): void => {
      try {
        process.kill(-childPid, signal);
      } catch {
        try {
          child.kill(signal);
        } catch {
          /* already gone */
        }
      }
    };
    try {
      await waitForSocket(agentDir, child, options.timeoutMs ?? 20_000);
    } catch (error) {
      // Never leave a still-booting daemon orphaned after reporting failure.
      killTree("SIGTERM");
      await new Promise((resolveWait) => setTimeout(resolveWait, 2_000));
      if (child.exitCode === null) killTree("SIGKILL");
      throw error;
    }
    // waitForSocket returns only once the child recorded itself as the serve owner,
    // so a foreground `serve` that won the lease first has already failed the start.
    return { pid: childPid, log };
  } finally {
    releaseStart();
  }
}

/**
 * SIGTERM the daemon recorded in the serve lease and wait for it to release.
 * Graceful shutdown cancels every turn first, so a daemon still running after
 * the wait is stuck: it is then SIGKILLed, with its process group when
 * startDaemon spawned it detached, and with its recorded stdio MCP server groups.
 */
export async function stopDaemon(
  agentDir: string,
  timeoutMs = 15_000,
): Promise<{ stopped: boolean; pid?: number; forced?: true }> {
  recoverStaleServeLease(agentDir);
  const owner = serveOwner(agentDir);
  if (!owner || !validPid(owner.pid)) {
    recoverStaleServeLease(agentDir);
    throw new Error("The Aiden daemon is not running.");
  }
  const pid = owner.pid;
  const observe = (): ServeOwnerObservation => (pidAlive(pid) ? classifyPid(pid, owner) : "gone");
  switch (decideServeStopStart(observe())) {
    case "clear_stale":
      // A dead owner, or a PID recycled by an unrelated process that is never signalled.
      clearServeArtifacts(agentDir, owner);
      throw new Error(
        `The Aiden daemon was not running; cleared the stale lock left by PID ${pid}.`,
      );
    case "refuse_aiden":
      throw new Error(
        `PID ${pid} is a running Aiden command, not the daemon — its lock releases when the command exits.`,
      );
    case "refuse_unverified":
      throw new Error(
        `Cannot verify that PID ${pid} is the Aiden daemon; refusing to signal it. ` +
          `If it is, run kill ${pid} and remove ${join(agentDir, SERVE_LOCK)}.`,
      );
    case "signal":
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch (error) {
    // The daemon died between classification and the signal.
    if ((error as NodeJS.ErrnoException).code === "ESRCH") {
      clearServeArtifacts(agentDir, owner);
      return { stopped: true, pid };
    }
    throw error;
  }
  const deadline = Date.now() + timeoutMs;
  let polls = 0;
  while (Date.now() < deadline) {
    if (!existsSync(join(agentDir, SERVE_LOCK)) && !existsSync(daemonSocket(agentDir)))
      return { stopped: true, pid };
    if (!sameOwner(serveOwner(agentDir), owner)) return { stopped: true, pid };
    if (!pidAlive(pid) || (polls % 10 === 9 && classifyPid(pid, owner) === "foreign")) {
      clearServeArtifacts(agentDir, owner);
      return { stopped: true, pid };
    }
    polls += 1;
    await new Promise((resolveWait) => setTimeout(resolveWait, 150));
  }
  // Re-verify the owner and PID before the forced kill: both must still be this daemon.
  const atDeadline = decideServeStopDeadline(observe(), sameOwner(serveOwner(agentDir), owner));
  if (atDeadline === "stopped") return { stopped: true, pid };
  if (atDeadline === "clear_stale") {
    clearServeArtifacts(agentDir, owner);
    return { stopped: true, pid };
  }
  if (atDeadline === "unconfirmed") {
    // The PID is alive but cannot be shown to be this daemon, so nothing may suggest signalling it.
    throw new Error(
      `Could not confirm that PID ${pid} is still the Aiden daemon ${Math.round(timeoutMs / 1000)}s after asking it to stop. Check what that process is before acting on it; its lock stays at ${join(agentDir, SERVE_LOCK)}.`,
    );
  }
  if (atDeadline === "force") {
    // A background daemon leads its own process group; killing the group also
    // takes its Remote advertiser instead of orphaning it. A foreground serve
    // shares its group with the shell job (`aiden serve | tee`), so only the
    // serve process itself is killed. Either way its stdio MCP servers each lead
    // a group of their own, which the daemon recorded, and are killed as well.
    const mcpGroups = daemonMcpGroups(agentDir, pid, owner);
    const ownGroup = owner.detached === true && processGroupId(pid) === pid;
    try {
      process.kill(ownGroup ? -pid : pid, "SIGKILL");
    } catch {
      /* already gone */
    }
    for (const group of mcpGroups) {
      try {
        process.kill(-group, "SIGKILL");
      } catch {
        /* already gone */
      }
    }
    const killDeadline = Date.now() + 5_000;
    while (pidAlive(pid) && Date.now() < killDeadline)
      await new Promise((resolveWait) => setTimeout(resolveWait, 50));
  }
  if (!pidAlive(pid)) {
    clearServeArtifacts(agentDir, owner);
    return { stopped: true, pid, forced: true };
  }
  throw new Error(
    `The Aiden daemon (PID ${pid}) did not stop within ${Math.round(timeoutMs / 1000)}s — try kill -9 ${pid} and remove ${join(agentDir, SERVE_LOCK)}.`,
  );
}
