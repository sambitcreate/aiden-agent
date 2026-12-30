// Which TCP ports a set of processes listen on, so a background job that runs
// a dev server can show its address. Linux reads /proc; macOS asks lsof for
// exactly those processes. Both are bounded and return nothing on failure.
// A socket Aiden itself holds is never counted: a child can inherit one of
// Aiden's listening sockets, and that address is Aiden's, not the job's.

import { execFile } from "node:child_process";
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import { isIPv4, isIPv6 } from "node:net";
import { mapWithConcurrency } from "../../shared/concurrency.js";

const LISTEN_STATE = "0A";
const LSOF_TIMEOUT_MS = 2_000;
/** File descriptors read per process; a server holds far fewer sockets. */
const MAX_FDS_PER_PROCESS = 4_096;
/**
 * Number of Linux procfs syscalls executed per event-loop slice.
 * `/proc/<pid>/fd` entries live in kernel virtual memory (no disk I/O), so 64
 * calls finish in a few milliseconds while avoiding libuv threadpool queueing.
 */
const PROCFS_FD_CHUNK_SIZE = 64;
const PROCFS_CONCURRENCY = 32;
const PROCFS_MULTI_PID_FD_CONCURRENCY = 8;
const SOCKET_PREFIX = "socket:[";

interface ProcfsSliceBudget {
  ops: number;
}

const yieldEventLoop = (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

function parseSocketInode(target: string): string | undefined {
  if (!target.startsWith(SOCKET_PREFIX) || !target.endsWith("]")) return undefined;
  const inode = target.slice(SOCKET_PREFIX.length, -1);
  if (!inode.length) return undefined;
  for (let index = 0; index < inode.length; index += 1) {
    const code = inode.charCodeAt(index);
    if (code < 48 || code > 57) return undefined;
  }
  return inode;
}

/** Listening sockets from a /proc/net/tcp or tcp6 table: socket inode → port. */
export function parseProcNetTcp(table: string): Map<string, number> {
  const listening = new Map<string, number>();
  for (const line of table.split("\n").slice(1)) {
    const fields = line.trim().split(/\s+/u);
    if (fields.length < 10 || fields[3] !== LISTEN_STATE) continue;
    const port = Number.parseInt(fields[1]!.split(":")[1] ?? "", 16);
    const inode = fields[9]!;
    if (Number.isInteger(port) && port > 0 && port < 65_536 && inode !== "0")
      listening.set(inode, port);
  }
  return listening;
}

/** Ports from `lsof -Fpn` output, by process: a `p<pid>` line, then one `n<address>:<port>` line per socket. */
export function parseLsofListening(output: string): Map<number, number[]> {
  const byProcess = new Map<number, number[]>();
  let ports: number[] | undefined;
  for (const line of output.split("\n")) {
    if (line.startsWith("p")) {
      const pid = Number(line.slice(1));
      ports = Number.isSafeInteger(pid) ? (byProcess.get(pid) ?? []) : undefined;
      if (ports) byProcess.set(pid, ports);
      continue;
    }
    if (!line.startsWith("n") || !ports) continue;
    const port = Number(line.slice(line.lastIndexOf(":") + 1));
    if (Number.isInteger(port) && port > 0 && port < 65_536) ports.push(port);
  }
  return byProcess;
}

/** The ports `pids` listen on, leaving out any port Aiden's own process (`self`) also listens on. */
export function portsOfProcesses(
  byProcess: ReadonlyMap<number, readonly number[]>,
  pids: readonly number[],
  self: number,
): number[] {
  const own = new Set(byProcess.get(self) ?? []);
  return pids.flatMap((pid) =>
    pid === self ? [] : (byProcess.get(pid) ?? []).filter((port) => !own.has(port)),
  );
}

/** The listening socket inodes a process holds open, read in bounded procfs slices. */
async function socketInodes(
  pid: number,
  listening: ReadonlyMap<string, number>,
  budget: ProcfsSliceBudget,
): Promise<string[]> {
  let fds: string[];
  try {
    fds = fs.readdirSync(`/proc/${pid}/fd`).slice(0, MAX_FDS_PER_PROCESS);
  } catch {
    return [];
  }
  budget.ops += 1;
  if (budget.ops >= PROCFS_FD_CHUNK_SIZE) {
    budget.ops = 0;
    await yieldEventLoop();
  }
  const inodes: string[] = [];
  for (let index = 0; index < fds.length; index += 1) {
    try {
      const target = fs.readlinkSync(`/proc/${pid}/fd/${fds[index]}`);
      const inode = parseSocketInode(target);
      if (inode && listening.has(inode)) inodes.push(inode);
    } catch {
      // Closed descriptor or process exited mid-scan.
    }
    budget.ops += 1;
    if (budget.ops >= PROCFS_FD_CHUNK_SIZE) {
      budget.ops = 0;
      await yieldEventLoop();
    }
  }
  return inodes;
}

async function linuxListeningPorts(pids: readonly number[]): Promise<Map<number, number[]>> {
  const byProcess = new Map<number, number[]>();
  const tables = await Promise.all(
    ["/proc/net/tcp", "/proc/net/tcp6"].map((file) => fsp.readFile(file, "utf8").catch(() => "")),
  );
  const listening = new Map<string, number>();
  for (const table of tables)
    for (const [inode, port] of parseProcNetTcp(table)) listening.set(inode, port);
  if (!listening.size) return byProcess;
  const budget: ProcfsSliceBudget = { ops: 0 };
  const own = new Set(await socketInodes(process.pid, listening, budget));
  for (const pid of pids) {
    if (pid === process.pid) continue;
    const ports: number[] = [];
    for (const inode of await socketInodes(pid, listening, budget)) {
      const port = own.has(inode) ? undefined : listening.get(inode);
      if (port !== undefined) ports.push(port);
    }
    if (ports.length) byProcess.set(pid, ports);
  }
  return byProcess;
}

function macListeningPorts(pids: readonly number[]): Promise<Map<number, number[]>> {
  return new Promise((resolve) => {
    execFile(
      "/usr/sbin/lsof",
      ["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p", [...pids, process.pid].join(","), "-Fpn"],
      { timeout: LSOF_TIMEOUT_MS, maxBuffer: 1024 * 1024 },
      // lsof exits 1 when nothing matched; its output is still what it found.
      (_error, stdout) => {
        if (typeof stdout !== "string") return resolve(new Map());
        const found = parseLsofListening(stdout);
        resolve(new Map(pids.map((pid) => [pid, portsOfProcesses(found, [pid], process.pid)])));
      },
    );
  });
}

/** The TCP ports each of these processes listens on, from one lookup for all of them. */
export async function defaultListeningPortsByProcess(
  pids: readonly number[],
): Promise<Map<number, number[]>> {
  const valid = [...new Set(pids)].filter((pid) => Number.isSafeInteger(pid) && pid > 1);
  if (!valid.length) return new Map();
  return process.platform === "linux"
    ? linuxListeningPorts(valid)
    : process.platform === "darwin"
      ? macListeningPorts(valid)
      : new Map();
}

/** The TCP ports these processes listen on, lowest first, without repeats. */
export async function defaultListeningPorts(pids: readonly number[]): Promise<number[]> {
  const ports = [...(await defaultListeningPortsByProcess(pids)).values()].flat();
  return [...new Set(ports)].sort((left, right) => left - right);
}

// ── Design mode: every listening socket of a job's processes, with its address ──
//
// Design mode runs a dev server only while every socket its processes hold is
// on loopback (spec S14). These readers keep addresses and never turn a failed
// look into "no sockets": a timeout, an overrun, an unreadable table or fd
// folder each come back as a failure, so a server is never judged safe from a
// read that did not happen.

/** File descriptors read per process on Linux; past this the read fails rather than guesses. */
export const MAX_DESIGN_JOB_FDS = 4_096;
const PS_TIMEOUT_MS = 2_000;
const READER_MAX_BUFFER = 4 * 1024 * 1024;

export interface SocketAddress {
  address: string;
  port: number;
}

export interface ProcessRow {
  pid: number;
  ppid: number;
  pgid: number;
  /** The owner's user id (2c): a subtree with another user's process can't be confirmed. */
  uid: number;
  /**
   * The process's identity (2c), only from `processTable(…, { identity: true })`:
   * its start time and command name as `ps` printed them, whitespace runs
   * folded. Compared for equality only, so a pid reused by another process or
   * an `exec` in place shows as a change while the pid stays the same.
   * Absent when `ps` printed none.
   */
  ident?: string;
}

export type ExecResult =
  | { ok: true; stdout: string; stderr: string; exitCode: number }
  | { ok: false; reason: "timeout" | "max-buffer" | "error" };

export interface SocketReaderDeps {
  platform: NodeJS.Platform;
  /** Aiden's own pid: its sockets are never a job's. */
  self: number;
  exec(
    file: string,
    args: readonly string[],
    limits: { timeoutMs: number; maxBuffer: number },
  ): Promise<ExecResult>;
  readFile(file: string): Promise<string>;
  readdir(folder: string): Promise<string[]>;
  readlink(link: string): Promise<string>;
  processExists(pid: number): boolean;
}

export type SocketsByProcess =
  /** `incomplete` only with `{ partial: true }`: a diagnostic or an unreadable process, and the rest was read. */
  | { ok: true; byPid: Map<number, SocketAddress[]>; incomplete?: true }
  /** `pids` names the processes whose read failed when the rest were read (in `byPid`); without it, everything failed. */
  | { ok: false; reason: string; pids?: number[]; byPid?: Map<number, SocketAddress[]> };

export type JobSockets =
  /** `rows`: an attach root's subtree (2c), so the watch can check owners and re-bind. */
  | {
      ok: true;
      sockets: Array<{ pid: number; address: string; port: number }>;
      rows?: ProcessRow[];
    }
  /** `rows` (2c): an attach root's subtree even when its socket read failed, so another user's process in it still detaches (A-m1). */
  | { ok: false; reason: string; rows?: ProcessRow[] };

function execBounded(
  file: string,
  args: readonly string[],
  limits: { timeoutMs: number; maxBuffer: number },
): Promise<ExecResult> {
  return new Promise((resolve) => {
    execFile(
      file,
      [...args],
      {
        timeout: limits.timeoutMs,
        maxBuffer: limits.maxBuffer,
        env: { ...process.env, LC_ALL: "C" },
      },
      (error, stdout, stderr) => {
        if (!error)
          return resolve({ ok: true, stdout: String(stdout), stderr: String(stderr), exitCode: 0 });
        const failure = error as NodeJS.ErrnoException & {
          killed?: boolean;
          signal?: string | null;
          code?: unknown;
        };
        if (failure.code === "ERR_CHILD_PROCESS_STDIO_MAXBUFFER")
          return resolve({ ok: false, reason: "max-buffer" });
        if (failure.killed || failure.signal) return resolve({ ok: false, reason: "timeout" });
        if (typeof failure.code === "number") {
          return resolve({
            ok: true,
            stdout: String(stdout ?? ""),
            stderr: String(stderr ?? ""),
            exitCode: failure.code,
          });
        }
        resolve({ ok: false, reason: "error" });
      },
    );
  });
}

function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

const defaultReadFile = (file: string) => fsp.readFile(file, "utf8");
const defaultReaddir = (folder: string) => fsp.readdir(folder);
const defaultReadlink = (link: string) => fsp.readlink(link);

function usesNativeProcfsReadlink(deps: SocketReaderDeps): boolean {
  return (
    process.platform === "linux" && deps.platform === "linux" && deps.readlink === defaultReadlink
  );
}

function usesNativeProcfs(deps: SocketReaderDeps): boolean {
  return usesNativeProcfsReadlink(deps) && deps.readdir === defaultReaddir;
}

export function defaultSocketReaderDeps(): SocketReaderDeps {
  return {
    platform: process.platform,
    self: process.pid,
    exec: execBounded,
    readFile: defaultReadFile,
    readdir: defaultReaddir,
    readlink: defaultReadlink,
    processExists: processAlive,
  };
}

/** `[::1]` → `::1`; anything that isn't an IP address comes back unchanged. */
function bareAddress(address: string): string {
  return address.startsWith("[") && address.endsWith("]") ? address.slice(1, -1) : address;
}

/** On `127.0.0.0/8`, `::1` or `::ffff:127.x.x.x`. `*`, `0.0.0.0`, `::`, other addresses and names are not. */
export function isLoopbackAddress(address: string): boolean {
  const bare = bareAddress(address.trim());
  if (isIPv4(bare)) return bare.startsWith("127.");
  if (!isIPv6(bare)) return false;
  let normal: string;
  try {
    normal = bareAddress(new URL(`http://[${bare}]/`).hostname);
  } catch {
    return false;
  }
  if (normal === "::1") return true;
  const mapped = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/u.exec(normal);
  return mapped !== null && Number.parseInt(mapped[1]!, 16) >> 8 === 127;
}

/** `lsof -Fpn` output with addresses: `n127.0.0.1:5173`, `n*:3000`, `n[::1]:4321`. */
export function parseLsofListeningSockets(output: string): Map<number, SocketAddress[]> {
  const byProcess = new Map<number, SocketAddress[]>();
  let sockets: SocketAddress[] | undefined;
  for (const line of output.split("\n")) {
    if (line.startsWith("p")) {
      const pid = Number(line.slice(1));
      sockets = Number.isSafeInteger(pid) ? (byProcess.get(pid) ?? []) : undefined;
      if (sockets) byProcess.set(pid, sockets);
      continue;
    }
    if (!line.startsWith("n") || !sockets) continue;
    const name = line.slice(1);
    const colon = name.lastIndexOf(":");
    const port = Number(name.slice(colon + 1));
    if (colon <= 0 || !Number.isInteger(port) || port <= 0 || port >= 65_536) continue;
    sockets.push({ address: bareAddress(name.slice(0, colon)), port });
  }
  return byProcess;
}

function hexIPv6(hex: string): string | null {
  if (!/^[0-9A-Fa-f]{32}$/u.test(hex)) return null;
  // Four 32-bit words, each in the kernel's (little-endian) byte order.
  const bytes: number[] = [];
  for (let word = 0; word < 4; word += 1) {
    const chunk = hex.slice(word * 8, word * 8 + 8);
    for (let index = 3; index >= 0; index -= 1)
      bytes.push(Number.parseInt(chunk.slice(index * 2, index * 2 + 2), 16));
  }
  if (bytes.slice(0, 10).every((byte) => byte === 0) && bytes[10] === 0xff && bytes[11] === 0xff) {
    return `::ffff:${bytes.slice(12).join(".")}`;
  }
  const groups: string[] = [];
  for (let index = 0; index < 16; index += 2)
    groups.push(((bytes[index]! << 8) | bytes[index + 1]!).toString(16));
  try {
    return bareAddress(new URL(`http://[${groups.join(":")}]/`).hostname);
  } catch {
    return null;
  }
}

function hexIPv4(hex: string): string | null {
  if (!/^[0-9A-Fa-f]{8}$/u.test(hex)) return null;
  const bytes = [0, 1, 2, 3].map((index) =>
    Number.parseInt(hex.slice(index * 2, index * 2 + 2), 16),
  );
  return bytes.reverse().join(".");
}

/** Listening sockets of a /proc/net/tcp (`family` 4) or tcp6 (6) table: socket inode → address and port. */
export function parseProcNetTcpSockets(table: string, family: 4 | 6): Map<string, SocketAddress> {
  const listening = new Map<string, SocketAddress>();
  for (const line of table.split("\n").slice(1)) {
    const fields = line.trim().split(/\s+/u);
    if (fields.length < 10 || fields[3] !== LISTEN_STATE) continue;
    const [hexAddress = "", hexPort = ""] = fields[1]!.split(":");
    const port = Number.parseInt(hexPort, 16);
    const address = family === 4 ? hexIPv4(hexAddress) : hexIPv6(hexAddress);
    const inode = fields[9]!;
    if (address && Number.isInteger(port) && port > 0 && port < 65_536 && inode !== "0")
      listening.set(inode, { address, port });
  }
  return listening;
}

/**
 * One `ps -A -o pid=,ppid=,pgid=,uid=`; fails closed. With `identity` (2c)
 * the same call adds `lstart=,comm=`, the start time and command name, which
 * become each row's `ident`.
 */
export async function processTable(
  deps: SocketReaderDeps = defaultSocketReaderDeps(),
  options: { identity?: boolean } = {},
): Promise<{ ok: true; rows: ProcessRow[] } | { ok: false; reason: string }> {
  const columns = options.identity
    ? "pid=,ppid=,pgid=,uid=,lstart=,comm="
    : "pid=,ppid=,pgid=,uid=";
  const result = await deps.exec("ps", ["-A", "-o", columns], {
    timeoutMs: PS_TIMEOUT_MS,
    maxBuffer: READER_MAX_BUFFER,
  });
  if (!result.ok) return { ok: false, reason: `ps: ${result.reason}` };
  if (result.exitCode !== 0) return { ok: false, reason: `ps exited ${result.exitCode}` };
  const rows: ProcessRow[] = [];
  for (const line of result.stdout.split("\n")) {
    const words = line.trim().split(/\s+/u);
    const fields = words.slice(0, 4).map(Number);
    if (fields.length !== 4 || !fields.every((value) => Number.isSafeInteger(value) && value >= 0))
      continue;
    if (!options.identity && words.length !== 4) continue;
    const row: ProcessRow = {
      pid: fields[0]!,
      ppid: fields[1]!,
      pgid: fields[2]!,
      uid: fields[3]!,
    };
    // The start time is five words in the C locale and may be more in another; the identity is the whole rest.
    if (options.identity && words.length > 4) row.ident = words.slice(4).join(" ");
    rows.push(row);
  }
  if (!rows.length) return { ok: false, reason: "ps listed no processes" };
  return { ok: true, rows };
}

/** A job's processes: its process group, plus every descendant by parent pid (a child that called `setsid` included). */
export function jobProcessTree(
  rows: ReadonlyArray<Pick<ProcessRow, "pid" | "ppid" | "pgid">>,
  pgid: number,
): number[] {
  const children = new Map<number, number[]>();
  for (const row of rows) {
    const list = children.get(row.ppid) ?? [];
    list.push(row.pid);
    children.set(row.ppid, list);
  }
  const found = new Set<number>();
  const queue = rows.filter((row) => row.pgid === pgid).map((row) => row.pid);
  while (queue.length) {
    const pid = queue.shift()!;
    if (found.has(pid) || pid <= 1) continue;
    found.add(pid);
    queue.push(...(children.get(pid) ?? []));
  }
  return [...found].sort((left, right) => left - right);
}

/** A process and every descendant by parent pid (2c): unlike `jobProcessTree`, not its whole process group. */
export function processSubtree(rows: readonly ProcessRow[], pid: number): number[] {
  if (!rows.some((row) => row.pid === pid)) return [];
  const children = new Map<number, number[]>();
  for (const row of rows) {
    const list = children.get(row.ppid) ?? [];
    list.push(row.pid);
    children.set(row.ppid, list);
  }
  const found = new Set<number>();
  const queue = [pid];
  while (queue.length) {
    const next = queue.shift()!;
    if (found.has(next) || next <= 1) continue;
    found.add(next);
    queue.push(...(children.get(next) ?? []));
  }
  return [...found].sort((left, right) => left - right);
}

const sameSocket = (left: SocketAddress, right: SocketAddress) =>
  left.address === right.address && left.port === right.port;

async function macSockets(
  pids: readonly number[],
  deps: SocketReaderDeps,
  partial = false,
): Promise<SocketsByProcess> {
  const result = await deps.exec(
    "/usr/sbin/lsof",
    ["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p", [...pids, deps.self].join(","), "-Fpn"],
    { timeoutMs: LSOF_TIMEOUT_MS, maxBuffer: READER_MAX_BUFFER },
  );
  if (!result.ok) return { ok: false, reason: `lsof: ${result.reason}` };
  // lsof exits 1, silently, when some (or all) of the pids hold no listening socket or have gone. Any other exit, or
  // anything it printed on stderr (even next to output, even on exit 0), may mean a partial scan, so it is a failed look.
  // Discovery alone (`partial`) keeps what was read and says it may be incomplete.
  const noisy = result.stderr.trim().length > 0;
  if (noisy && !partial) return { ok: false, reason: "lsof reported a problem" };
  if (result.exitCode !== 0 && result.exitCode !== 1)
    return { ok: false, reason: `lsof exited ${result.exitCode}` };
  const found = parseLsofListeningSockets(result.stdout);
  const own = found.get(deps.self) ?? [];
  return {
    ok: true,
    byPid: new Map(
      pids.map((pid) => [
        pid,
        (found.get(pid) ?? []).filter((socket) => !own.some((mine) => sameSocket(mine, socket))),
      ]),
    ),
    ...(noisy ? { incomplete: true as const } : {}),
  };
}

const errorCode = (error: unknown) => (error as NodeJS.ErrnoException | null)?.code;

type LinuxSocketInodesResult = { inodes: string[] } | { failed: string };

/** Native Linux `/proc/<pid>/fd` reader executed in bounded event-loop slices. */
async function readDesignProcfsSocketInodes(
  pid: number,
  deps: SocketReaderDeps,
  wantedInodes: ReadonlySet<string> | ReadonlyMap<string, unknown>,
  budget: ProcfsSliceBudget,
): Promise<LinuxSocketInodesResult> {
  let fds: string[];
  try {
    fds = fs.readdirSync(`/proc/${pid}/fd`);
  } catch (error) {
    const code = errorCode(error);
    if ((code === "ENOENT" || code === "ESRCH") && !deps.processExists(pid)) return { inodes: [] };
    return { failed: `fd folder of ${pid} unreadable` };
  }
  budget.ops += 1;
  if (budget.ops >= PROCFS_FD_CHUNK_SIZE) {
    budget.ops = 0;
    await yieldEventLoop();
  }
  if (fds.length > MAX_DESIGN_JOB_FDS)
    return { failed: `${pid} has more than ${MAX_DESIGN_JOB_FDS} open files` };
  const inodes: string[] = [];
  for (let index = 0; index < fds.length; index += 1) {
    let target = "";
    try {
      target = fs.readlinkSync(`/proc/${pid}/fd/${fds[index]}`);
    } catch (error) {
      // A descriptor closed since the listing is simply gone.
      const code = errorCode(error);
      if (code !== "ENOENT" && !(code === "ESRCH" && !deps.processExists(pid)))
        return { failed: `fd of ${pid} unreadable` };
    }
    if (target) {
      const inode = parseSocketInode(target);
      if (inode && wantedInodes.has(inode)) inodes.push(inode);
    }
    budget.ops += 1;
    if (budget.ops >= PROCFS_FD_CHUNK_SIZE) {
      budget.ops = 0;
      await yieldEventLoop();
    }
  }
  return { inodes };
}

/** Injectable `SocketReaderDeps` reader with bounded concurrency across a process's fds. */
async function readInjectedSocketInodes(
  pid: number,
  deps: SocketReaderDeps,
  wantedInodes: ReadonlySet<string> | ReadonlyMap<string, unknown>,
  concurrency: number,
): Promise<LinuxSocketInodesResult> {
  let fds: string[];
  try {
    fds = await deps.readdir(`/proc/${pid}/fd`);
  } catch (error) {
    const code = errorCode(error);
    if ((code === "ENOENT" || code === "ESRCH") && !deps.processExists(pid)) return { inodes: [] };
    return { failed: `fd folder of ${pid} unreadable` };
  }
  if (fds.length > MAX_DESIGN_JOB_FDS)
    return { failed: `${pid} has more than ${MAX_DESIGN_JOB_FDS} open files` };
  let failed: string | undefined;
  const targets = await mapWithConcurrency(
    fds,
    concurrency,
    async (fd) => {
      try {
        return await deps.readlink(`/proc/${pid}/fd/${fd}`);
      } catch (error) {
        // A descriptor closed since the listing is simply gone.
        const code = errorCode(error);
        if (code === "ENOENT" || (code === "ESRCH" && !deps.processExists(pid))) return "";
        failed ??= `fd of ${pid} unreadable`;
        return "";
      }
    },
    () => failed !== undefined,
  );
  if (failed) return { failed };
  const inodes: string[] = [];
  for (const target of targets) {
    if (!target) continue;
    const inode = parseSocketInode(target);
    if (inode && wantedInodes.has(inode)) inodes.push(inode);
  }
  return { inodes };
}

/** A process's matching socket inodes; `{ failed }` when a live process's fds could not all be read. */
function linuxSocketInodes(
  pid: number,
  deps: SocketReaderDeps,
  wantedInodes: ReadonlySet<string> | ReadonlyMap<string, unknown>,
  budget: ProcfsSliceBudget,
): Promise<LinuxSocketInodesResult> {
  return usesNativeProcfs(deps)
    ? readDesignProcfsSocketInodes(pid, deps, wantedInodes, budget)
    : readInjectedSocketInodes(pid, deps, wantedInodes, PROCFS_CONCURRENCY);
}

/** Matching socket inodes for every pid in input order. */
async function readLinuxSocketInodesBatch(
  pids: readonly number[],
  deps: SocketReaderDeps,
  wantedInodes: ReadonlySet<string> | ReadonlyMap<string, unknown>,
  budget: ProcfsSliceBudget = { ops: 0 },
): Promise<LinuxSocketInodesResult[]> {
  if (usesNativeProcfs(deps)) {
    const results: LinuxSocketInodesResult[] = [];
    for (const pid of pids) {
      results.push(await readDesignProcfsSocketInodes(pid, deps, wantedInodes, budget));
    }
    return results;
  }
  const fdConcurrency = pids.length > 1 ? PROCFS_MULTI_PID_FD_CONCURRENCY : PROCFS_CONCURRENCY;
  return mapWithConcurrency(pids, PROCFS_CONCURRENCY, (pid) =>
    readInjectedSocketInodes(pid, deps, wantedInodes, fdConcurrency),
  );
}

/** Every listening socket in /proc/net/tcp and tcp6, by inode; `{ failed }` when a table that must exist couldn't be read. */
async function linuxListeningTable(
  deps: SocketReaderDeps,
): Promise<Map<string, SocketAddress> | { failed: string }> {
  const tableReads = await Promise.all(
    (
      [
        ["/proc/net/tcp", 4],
        ["/proc/net/tcp6", 6],
      ] as const
    ).map(async ([file, family]) => {
      try {
        return { ok: true as const, family, table: await deps.readFile(file) };
      } catch (error) {
        return { ok: false as const, file, family, error };
      }
    }),
  );
  const listening = new Map<string, SocketAddress>();
  for (const entry of tableReads) {
    if (!entry.ok) {
      // A kernel booted with IPv6 off has no tcp6 table and so no IPv6 socket; any other failure fails closed.
      if (entry.family === 6 && errorCode(entry.error) === "ENOENT") continue;
      return { failed: `${entry.file} unreadable` };
    }
    for (const [inode, socket] of parseProcNetTcpSockets(entry.table, entry.family))
      listening.set(inode, socket);
  }
  return listening;
}

async function linuxSockets(
  pids: readonly number[],
  deps: SocketReaderDeps,
  partial = false,
): Promise<SocketsByProcess> {
  const listening = await linuxListeningTable(deps);
  if ("failed" in listening) return { ok: false, reason: listening.failed as string };
  const budget: ProcfsSliceBudget = { ops: 0 };
  const ownRead = await linuxSocketInodes(deps.self, deps, listening, budget);
  if ("failed" in ownRead) return { ok: false, reason: "Aiden's own sockets unreadable" };
  const own = new Set(ownRead.inodes);
  const reads = await readLinuxSocketInodesBatch(pids, deps, listening, budget);
  const byPid = new Map<number, SocketAddress[]>();
  const failed: number[] = [];
  let reason = "";
  for (let index = 0; index < pids.length; index += 1) {
    const pid = pids[index]!;
    const read = reads[index]!;
    if ("failed" in read) {
      failed.push(pid);
      reason ||= read.failed;
      continue;
    }
    byPid.set(
      pid,
      read.inodes.flatMap((inode) => {
        const socket = own.has(inode) ? undefined : listening.get(inode);
        return socket ? [{ ...socket }] : [];
      }),
    );
  }
  if (failed.length && partial) return { ok: true, byPid, incomplete: true };
  return failed.length ? { ok: false, reason, pids: failed, byPid } : { ok: true, byPid };
}

/**
 * Every listening TCP socket, with its address, of each of these processes,
 * from one look for all of them: one lsof call on macOS, one pass over
 * /proc on Linux. Fails closed, except that discovery (2c's Connect list)
 * passes `partial` to keep what was read next to a diagnostic, marked
 * `incomplete`.
 */
export async function listeningSocketsByProcess(
  pids: readonly number[],
  deps: SocketReaderDeps = defaultSocketReaderDeps(),
  options: { partial?: boolean } = {},
): Promise<SocketsByProcess> {
  const valid = [...new Set(pids)].filter(
    (pid) => Number.isSafeInteger(pid) && pid > 1 && pid !== deps.self,
  );
  if (!valid.length) return { ok: true, byPid: new Map() };
  if (deps.platform === "darwin") return macSockets(valid, deps, options.partial === true);
  if (deps.platform === "linux") return linuxSockets(valid, deps, options.partial === true);
  return { ok: false, reason: "unsupported platform" };
}

/** One socket read for some trees: a failed read fails every tree, a per-pid failure only the trees with that pid. */
async function answerTrees(
  trees: ReadonlyMap<string, number[]>,
  deps: SocketReaderDeps,
  results: Map<string, JobSockets>,
  rowsOf?: (tree: number[]) => ProcessRow[],
): Promise<void> {
  if (!trees.size) return;
  const read = await listeningSocketsByProcess([...new Set([...trees.values()].flat())], deps);
  const failedPids = new Set(read.ok ? [] : (read.pids ?? []));
  for (const [key, tree] of trees) {
    if (!read.ok && (!read.pids || tree.some((pid) => failedPids.has(pid)))) {
      results.set(key, {
        ok: false,
        reason: read.reason,
        ...(rowsOf ? { rows: rowsOf(tree) } : {}),
      });
      continue;
    }
    const byPid = read.byPid ?? new Map<number, SocketAddress[]>();
    results.set(key, {
      ok: true,
      sockets: tree.flatMap((pid) => (byPid.get(pid) ?? []).map((socket) => ({ pid, ...socket }))),
      ...(rowsOf ? { rows: rowsOf(tree) } : {}),
    });
  }
}

/**
 * Each job's listening sockets, from one `ps` and one socket read for all of
 * them. `groups` maps a job id to its process group. A failed `ps` or socket
 * read fails every job; a failure for some processes fails only the jobs
 * those processes belong to.
 *
 * `roots` (2c) maps a key to an attached server's holder pid. They're
 * answered from the same `ps` (the holder and its descendants, with their
 * rows and each row's identity) but from a separate socket read, so a
 * diagnostic from one side never fails the other. A holder that has left the
 * table answers no sockets and no rows.
 */
export async function readJobSockets(
  groups: ReadonlyMap<string, number>,
  deps: SocketReaderDeps = defaultSocketReaderDeps(),
  roots?: ReadonlyMap<string, number>,
): Promise<Map<string, JobSockets>> {
  const results = new Map<string, JobSockets>();
  if (!groups.size && !roots?.size) return results;
  const table = await processTable(deps, { identity: !!roots?.size });
  if (!table.ok) {
    for (const key of [...groups.keys(), ...(roots?.keys() ?? [])])
      results.set(key, { ok: false, reason: table.reason });
    return results;
  }
  await answerTrees(
    new Map([...groups].map(([jobId, pgid]) => [jobId, jobProcessTree(table.rows, pgid)])),
    deps,
    results,
  );
  if (roots?.size) {
    const byPid = new Map(table.rows.map((row) => [row.pid, row]));
    await answerTrees(
      new Map([...roots].map(([key, pid]) => [key, processSubtree(table.rows, pid)])),
      deps,
      results,
      (tree) => tree.map((pid) => ({ ...byPid.get(pid)! })),
    );
  }
  return results;
}

// ── 2c: whose processes run where, for Connect running server… (D6, D8) ──

/** Processes discovery looks at, at most; past this it fails closed. */
export const MAX_SCAN_PIDS = 4_096;

/** `lsof -d cwd -Fpn` output: a `p<pid>` line, then `n<folder>` (the rest of the line, spaces included). */
export function parseLsofCwd(output: string): Map<number, string> {
  const byPid = new Map<number, string>();
  let pid: number | undefined;
  for (const line of output.split("\n")) {
    if (line.startsWith("p")) {
      const value = Number(line.slice(1));
      pid = Number.isSafeInteger(value) && value > 0 && line.length > 1 ? value : undefined;
      continue;
    }
    if (line.startsWith("n") && pid !== undefined && line.length > 1 && !byPid.has(pid))
      byPid.set(pid, line.slice(1));
  }
  return byPid;
}

export type ProcessFolders =
  | { ok: true; byPid: Map<number, string>; incomplete: boolean }
  | { ok: false; reason: string };

/** Pids `processFolders` names to lsof, at most; a longer list reads every process of the uid instead. */
const MAX_NAMED_FOLDER_PIDS = 256;

/**
 * Each process's working folder. macOS: one `lsof -d cwd` for the uid's
 * processes (its folders are canonical), naming them when there are few, so
 * an attached server's every-tick look reads one process, not all of the
 * person's; Linux: `readlink /proc/<pid>/cwd`
 * for exactly these pids, skipping EACCES and ENOENT. A skipped pid or an
 * lsof diagnostic is `incomplete` with `partial` and a failure without; a
 * timeout, an overrun, an exit other than 0 or 1, or more than `maxPids`
 * processes always fails.
 */
export async function processFolders(
  pids: readonly number[],
  deps: SocketReaderDeps,
  options: { uid: number; maxPids: number; partial?: boolean },
): Promise<ProcessFolders> {
  const wanted = [...new Set(pids)].filter((pid) => Number.isSafeInteger(pid) && pid > 1);
  if (wanted.length > options.maxPids) return { ok: false, reason: "too many processes" };
  const partial = options.partial === true;
  const byPid = new Map<number, string>();
  if (!wanted.length) return { ok: true, byPid, incomplete: false };
  if (deps.platform === "darwin") {
    const named = wanted.length <= MAX_NAMED_FOLDER_PIDS ? ["-p", wanted.join(",")] : [];
    const result = await deps.exec(
      "/usr/sbin/lsof",
      ["-nP", "-a", "-d", "cwd", "-Fpn", "-u", String(options.uid), ...named],
      {
        timeoutMs: LSOF_TIMEOUT_MS,
        maxBuffer: READER_MAX_BUFFER,
      },
    );
    if (!result.ok) return { ok: false, reason: `lsof: ${result.reason}` };
    if (result.exitCode !== 0 && result.exitCode !== 1)
      return { ok: false, reason: `lsof exited ${result.exitCode}` };
    const noisy = result.stderr.trim().length > 0;
    if (noisy && !partial) return { ok: false, reason: "lsof reported a problem" };
    const found = parseLsofCwd(result.stdout);
    for (const pid of wanted) {
      const folder = found.get(pid);
      if (folder !== undefined) byPid.set(pid, folder);
    }
    return { ok: true, byPid, incomplete: noisy };
  }
  if (deps.platform === "linux") {
    if (usesNativeProcfsReadlink(deps)) {
      let skipped = false;
      for (let index = 0; index < wanted.length; index += 1) {
        const pid = wanted[index]!;
        try {
          byPid.set(pid, fs.readlinkSync(`/proc/${pid}/cwd`));
        } catch (error) {
          const code = errorCode(error);
          const skippable =
            code === "EACCES" || code === "ENOENT" || code === "EPERM" || code === "ESRCH";
          if (!skippable || !partial) return { ok: false, reason: `cwd of ${pid} unreadable` };
          skipped = true;
        }
        if ((index + 1) % PROCFS_FD_CHUNK_SIZE === 0 && index + 1 < wanted.length)
          await yieldEventLoop();
      }
      return { ok: true, byPid, incomplete: skipped };
    }
    let fatalError = false;
    const outcomes = await mapWithConcurrency(
      wanted,
      PROCFS_CONCURRENCY,
      async (pid) => {
        try {
          return { ok: true as const, pid, folder: await deps.readlink(`/proc/${pid}/cwd`) };
        } catch (error) {
          const code = errorCode(error);
          const skippable =
            code === "EACCES" || code === "ENOENT" || code === "EPERM" || code === "ESRCH";
          if (!skippable || !partial) {
            fatalError = true;
            return { ok: false as const, reason: `cwd of ${pid} unreadable` };
          }
          return { ok: "skipped" as const };
        }
      },
      () => fatalError,
    );
    let skipped = false;
    for (const outcome of outcomes) {
      if (!outcome) continue;
      if (outcome.ok === false) return { ok: false, reason: outcome.reason };
      if (outcome.ok === "skipped") skipped = true;
      else byPid.set(outcome.pid, outcome.folder);
    }
    return { ok: true, byPid, incomplete: skipped };
  }
  return { ok: false, reason: "unsupported platform" };
}

/** A process name as shown: the last path segment of `comm`, at most 64 characters. */
const PROCESS_NAME_MAX = 64;

/** Each process's name, from one `ps -o pid=,comm= -p <list>`; fails closed. */
export async function processNames(
  pids: readonly number[],
  deps: SocketReaderDeps,
): Promise<{ ok: true; byPid: Map<number, string> } | { ok: false; reason: string }> {
  const wanted = [...new Set(pids)].filter((pid) => Number.isSafeInteger(pid) && pid > 1);
  const byPid = new Map<number, string>();
  if (!wanted.length) return { ok: true, byPid };
  const result = await deps.exec("ps", ["-o", "pid=,comm=", "-p", wanted.join(",")], {
    timeoutMs: PS_TIMEOUT_MS,
    maxBuffer: READER_MAX_BUFFER,
  });
  if (!result.ok) return { ok: false, reason: `ps: ${result.reason}` };
  // ps exits 1 when some pid has gone; what it printed is still right.
  if (result.exitCode !== 0 && result.exitCode !== 1)
    return { ok: false, reason: `ps exited ${result.exitCode}` };
  for (const line of result.stdout.split("\n")) {
    const match = /^\s*(\d+)\s+(.+?)\s*$/u.exec(line);
    if (!match) continue;
    const pid = Number(match[1]);
    const name = match[2]!.split("/").filter(Boolean).pop() ?? "";
    if (wanted.includes(pid) && name) byPid.set(pid, [...name].slice(0, PROCESS_NAME_MAX).join(""));
  }
  return { ok: true, byPid };
}

/**
 * The processes of `uid` that hold a listening TCP socket on `port`, on any
 * address. macOS: one `lsof -iTCP:<port> -sTCP:LISTEN -u <uid>`, failing
 * closed on any diagnostic; Linux: the port's listening inodes from
 * /proc/net/tcp and tcp6, then the fds of this uid's processes only. Fails
 * closed; on Linux an unreadable process is skipped only when the readable
 * ones hold every socket on the port, so it can't be the holder.
 */
export async function portHolders(
  port: number,
  uid: number,
  deps: SocketReaderDeps,
): Promise<{ ok: true; pids: number[] } | { ok: false; reason: string }> {
  if (!Number.isInteger(port) || port < 1 || port > 65_535)
    return { ok: false, reason: "bad port" };
  if (deps.platform === "darwin") {
    const result = await deps.exec(
      "/usr/sbin/lsof",
      ["-nP", "-a", `-iTCP:${port}`, "-sTCP:LISTEN", "-u", String(uid), "-Fpn"],
      { timeoutMs: LSOF_TIMEOUT_MS, maxBuffer: READER_MAX_BUFFER },
    );
    if (!result.ok) return { ok: false, reason: `lsof: ${result.reason}` };
    if (result.stderr.trim().length > 0) return { ok: false, reason: "lsof reported a problem" };
    if (result.exitCode !== 0 && result.exitCode !== 1)
      return { ok: false, reason: `lsof exited ${result.exitCode}` };
    const found = parseLsofListeningSockets(result.stdout);
    return {
      ok: true,
      pids: [...found]
        .filter(([, sockets]) => sockets.some((socket) => socket.port === port))
        .map(([pid]) => pid),
    };
  }
  if (deps.platform === "linux") {
    const listening = await linuxListeningTable(deps);
    if ("failed" in listening) return { ok: false, reason: listening.failed as string };
    const inodes = new Set(
      [...listening].filter(([, socket]) => socket.port === port).map(([inode]) => inode),
    );
    if (!inodes.size) return { ok: true, pids: [] };
    const table = await processTable(deps);
    if (!table.ok) return { ok: false, reason: table.reason };
    const mine = table.rows.filter((row) => row.uid === uid && row.pid > 1).map((row) => row.pid);
    if (mine.length > MAX_SCAN_PIDS) return { ok: false, reason: "too many processes" };
    const reads = await readLinuxSocketInodesBatch(mine, deps, inodes);
    const pids: number[] = [];
    const held = new Set<string>();
    const unreadable = new Set<number>();
    for (let index = 0; index < mine.length; index += 1) {
      const pid = mine[index]!;
      const read = reads[index]!;
      // Some of the person's processes can't be read (Chromium's sandboxed helpers aren't dumpable).
      // One may be skipped only if the readable ones turn out to hold every socket on the port.
      if ("failed" in read) {
        unreadable.add(pid);
        continue;
      }
      if (read.inodes.length) pids.push(pid);
      for (const inode of read.inodes) held.add(inode);
    }
    if (unreadable.size && [...inodes].some((inode) => !held.has(inode)))
      return { ok: false, reason: `a holder of port ${port} couldn't be read` };
    // A skipped process right above the outermost holder of a chain may share its socket (a descriptor
    // handed down by fork), and so be the outermost holder itself (A-m2). One higher up could have handed it
    // down only through the readable process below it, which doesn't hold it; an unreadable session daemon
    // above everything (an sshd session, a sandbox agent) is therefore no reason to fail.
    if (unreadable.size) {
      const parent = new Map(table.rows.map((row) => [row.pid, row.ppid]));
      const holding = new Set(pids);
      for (const pid of pids) {
        const seen = new Set<number>();
        let outermost = pid;
        while (holding.has(parent.get(outermost) ?? -1) && !seen.has(outermost)) {
          seen.add(outermost);
          outermost = parent.get(outermost)!;
        }
        if (unreadable.has(parent.get(outermost) ?? -1))
          return { ok: false, reason: `the process above port ${port}'s holder couldn't be read` };
      }
    }
    return { ok: true, pids };
  }
  return { ok: false, reason: "unsupported platform" };
}

/**
 * What `processEnvironmentMarks` read: the pids whose starting environment
 * carries the prefix, and the ones it couldn't read. `gone` are the
 * unreadable ones that had exited by the end of the read; `changed` are the
 * unreadable ones whose command changed between macOS's two reads (an
 * `exec` in place mid-read), so the read says nothing about what runs now.
 */
export type EnvironmentMarks =
  | {
      ok: true;
      marked: Set<number>;
      unreadable: Set<number>;
      gone: Set<number>;
      changed: Set<number>;
    }
  | { ok: false; reason: string };

/**
 * Which of these processes started with an environment entry beginning
 * `prefix` (2c, A-M2). Fails closed per process: one whose environment can't
 * be shown is `unreadable`, never "not marked". Linux reads
 * `/proc/<pid>/environ`. macOS runs `ps -E` and plain `ps` over the same
 * pids: `ps -E` appends the environment after the command, except for
 * Apple's platform binaries (and a process with an empty environment), whose
 * two lines then match, so those are unreadable. A process that left between
 * the reads is unreadable too, and `gone` when the later, plain `ps` no
 * longer shows it (Linux: when it no longer exists). One both reads show but
 * running different commands exec'd between them: unreadable, and `changed`.
 */
export async function processEnvironmentMarks(
  pids: readonly number[],
  prefix: string,
  deps: SocketReaderDeps,
): Promise<EnvironmentMarks> {
  const wanted = [...new Set(pids)].filter((pid) => Number.isSafeInteger(pid) && pid > 1);
  const marked = new Set<number>();
  const unreadable = new Set<number>();
  const gone = new Set<number>();
  const changed = new Set<number>();
  if (!wanted.length) return { ok: true, marked, unreadable, gone, changed };
  if (wanted.length > MAX_SCAN_PIDS) return { ok: false, reason: "too many processes" };
  if (deps.platform === "linux") {
    const outcomes = await mapWithConcurrency(wanted, PROCFS_CONCURRENCY, async (pid) => {
      try {
        const environment = await deps.readFile(`/proc/${pid}/environ`);
        const hasMark =
          environment.includes(prefix) &&
          environment.split("\0").some((entry) => entry.startsWith(prefix));
        return { pid, status: hasMark ? ("marked" as const) : ("clear" as const) };
      } catch {
        return { pid, status: "unreadable" as const, gone: !deps.processExists(pid) };
      }
    });
    for (const outcome of outcomes) {
      if (outcome.status === "marked") marked.add(outcome.pid);
      else if (outcome.status === "unreadable") {
        unreadable.add(outcome.pid);
        if (outcome.gone) gone.add(outcome.pid);
      }
    }
    return { ok: true, marked, unreadable, gone, changed };
  }
  if (deps.platform === "darwin") {
    const list = wanted.join(",");
    const limits = { timeoutMs: PS_TIMEOUT_MS, maxBuffer: 32 * 1024 * 1024 };
    const withEnvironment = await deps.exec(
      "ps",
      ["-E", "-ww", "-o", "pid=,command=", "-p", list],
      limits,
    );
    const plain = await deps.exec("ps", ["-ww", "-o", "pid=,command=", "-p", list], limits);
    for (const result of [withEnvironment, plain]) {
      if (!result.ok) return { ok: false, reason: `ps: ${result.reason}` };
      // ps exits 1 when some pid has gone; those are unreadable below.
      if (result.exitCode !== 0 && result.exitCode !== 1)
        return { ok: false, reason: `ps exited ${result.exitCode}` };
    }
    const lines = (stdout: string) => {
      const byPid = new Map<number, string>();
      for (const line of stdout.split("\n")) {
        const match = /^\s*(\d+) (.*)$/u.exec(line);
        if (match) byPid.set(Number(match[1]), match[2]!);
      }
      return byPid;
    };
    const full = lines((withEnvironment as { stdout: string }).stdout);
    const bare = lines((plain as { stdout: string }).stdout);
    for (const pid of wanted) {
      const line = full.get(pid);
      const command = bare.get(pid);
      if (
        line === undefined ||
        command === undefined ||
        !line.startsWith(command) ||
        line.length === command.length
      ) {
        unreadable.add(pid);
        if (command === undefined) gone.add(pid);
        // `ps -E` prints the command and then the environment, so a line that doesn't start with the command ran another one.
        else if (line !== undefined && !line.startsWith(command)) changed.add(pid);
        continue;
      }
      // Fail closed: an argument that only looks like the entry counts as one.
      if (
        line
          .slice(command.length)
          .split(/\s+/u)
          .some((entry) => entry.startsWith(prefix))
      )
        marked.add(pid);
    }
    return { ok: true, marked, unreadable, gone, changed };
  }
  return { ok: false, reason: "unsupported platform" };
}
