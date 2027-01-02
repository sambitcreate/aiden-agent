// Background jobs: shell commands the agent leaves running (a dev server, a
// watcher, a long test run) while it keeps working. Each job runs in its own
// process group with the workspace folder as its working directory. Output
// goes to a session log file and a bounded in-memory tail. Stopping asks the
// whole group to end, then forces it after a grace period. A job that ends on
// its own is reported through `onEnded` so the chat hears about it.

import { spawn, execFile, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import * as path from "node:path";
import type { Readable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import {
  isBackgroundJobId,
  MAX_BACKGROUND_JOB_PORTS,
  type BackgroundJobEndReason,
  type BackgroundJobState,
  type BackgroundJobView,
} from "../../../renderer/shared/background-jobs.js";
import { mapWithConcurrency } from "../../shared/concurrency.js";
import { processGroupStillRuns } from "../../shared/process-group.js";
import { tailText } from "../../../renderer/shared/agent-notices.js";
import { CheckInterruptedError } from "./done-when.js";
import {
  defaultListeningPortsByProcess,
  defaultSocketReaderDeps,
  jobProcessTree,
  processTable,
  readJobSockets,
  type JobSockets,
  type ProcessRow,
} from "./listening-ports.js";

export const MAX_RUNNING_JOBS_PER_CHAT = 10;
export const MAX_RUNNING_JOBS = 20;
/** Design-mode dev servers running at once, across all workspaces; apart from the chat caps. */
export const MAX_RUNNING_DESIGN_JOBS = 8;
/** Finished design jobs kept, apart from chats' finished jobs. */
export const MAX_FINISHED_DESIGN_JOBS = 8;
export const MAX_JOB_LOG_BYTES = 50 * 1024 * 1024;
/** A design job's log file rotates past this; one older file is kept, so at most twice this is on disk. */
export const DESIGN_JOB_LOG_ROTATE_BYTES = 25 * 1024 * 1024;
/** Characters kept in memory per job; reads return at most this much. */
export const JOB_TAIL_CHARS = 20_000;
export const JOB_STOP_GRACE_MS = 4_000;
/** Finished jobs each chat keeps listing (with their logs) in this session. */
export const MAX_FINISHED_JOBS_PER_CHAT = 10;
/**
 * Finished jobs kept across all chats, so many open chats cannot pile up tails.
 * Over the cap, the chat with the most finished jobs loses its oldest first, so
 * one busy chat cannot push out another chat's only result.
 */
export const MAX_FINISHED_JOBS = 50;
export const MAX_JOB_COMMAND_CHARS = 4_000;
export const MAX_JOB_DESCRIPTION_CHARS = 120;
/** How often ports are looked up while jobs run; a job past its first minute is looked at less often. */
export const JOB_PORT_SCAN_MS = 3_000;
export const JOB_SETTLED_PORT_SCAN_MS = 30_000;
const JOB_PORT_SETTLE_AGE_MS = 60_000;
/** How often an adopted job's process group is checked for having ended. */
export const ADOPTED_JOB_POLL_MS = 1_000;
/** How many polls pass between looks for a job's own (marked) processes. */
const ADOPTED_JOB_OWNER_CHECK_POLLS = 5;
/**
 * How long what a command left behind must keep running before it is taken
 * over, so a straggler that is already exiting is not listed as a job.
 */
export const ADOPT_SETTLE_MS = 500;
/**
 * Ports a dev tool opens beside the address a person would open: the Node
 * inspector and Vite's hot-reload socket. They are never listed.
 */
const UNLISTED_PORTS = new Set([9229, 24678]);
/** The environment entry that marks a job's processes, so cleanup never touches anything else. */
export const BACKGROUND_JOB_MARKER = "AIDEN_BACKGROUND_JOB";
const ADOPTED_JOB_NOTE =
  "[A command left this running. Aiden can stop it, but it does not see its output or exit code.]\n";
const ADOPTED_JOB_OUTPUT_NOTE =
  "[A command left this running. Its output from here on is below; it has no exit code.]\n";

export interface BackgroundJobEnded {
  job: BackgroundJobView;
  /** The end of the output, for the notice. */
  tail: string;
}

/** Who a job belongs to: a chat, or design mode's dev server for one app root of a workspace. */
export type JobOwner =
  | { kind: "chat"; chatId: string }
  | { kind: "design"; workspaceId: string; appRoot: string };

/** A design job as design mode sees it: no chat, the app root it serves, and where its kept log starts. */
export type DesignJobView = Omit<BackgroundJobView, "chatId" | "stopWhenChatSettles" | "origin"> & {
  owner: "design";
  appRoot: string;
  /** The first byte of the job's whole output still kept in its log files. */
  oldestKeptByte: number;
};

export interface StartDesignJobInput {
  workspaceId: string;
  /** POSIX, relative to the workspace root. */
  appRoot: string;
  cwd: string;
  /** Spawned as is, never through a shell. */
  argv: { file: string; args: readonly string[] };
  /** What the job shows as its command, e.g. "pnpm run dev". */
  display: string;
  description: string;
  env: NodeJS.ProcessEnv;
}

export interface DesignLogRead {
  text: string;
  /** The byte offset the text starts at. */
  from: number;
  /** The cursor for the next read. */
  next: number;
  /** The job's output so far, in bytes: the cursor at the end. */
  end: number;
  /** The cursor was before the oldest kept byte, so the read started there. */
  truncated: boolean;
}

export interface BackgroundJobsOptions {
  /** Session log directory; created on first start. */
  logDir: string;
  now?: () => number;
  /** A job ended by itself (exit) or hit the output limit; never for a stop someone asked for. */
  onEnded?: (ended: BackgroundJobEnded) => void;
  /** Any change to any chat job, for list views. Never called for design jobs. */
  onChange?: (chatId: string) => void;
  /** Any change to a design job: start, ports, end, or being forgotten. */
  onDesignChange?: (view: DesignJobView) => void;
  maxRunningDesign?: number;
  designLogRotateBytes?: number;
  stopGraceMs?: number;
  maxLogBytes?: number;
  maxRunningPerChat?: number;
  maxRunning?: number;
  maxFinished?: number;
  /** Reads a process's start time so a later launch can tell it from a reused pid. */
  processStartTime?: (pid: number) => Promise<string | undefined>;
  /** Every process group and its processes, from one look; rejects when it could not look. */
  processGroups?: () => Promise<Map<number, number[]>>;
  /** Lists the processes in a process group; rejects when it could not look. */
  processGroupMembers?: (pgid: number) => Promise<number[]>;
  /**
   * Whether a process was started with this `NAME=value` in its environment.
   * Rejects when the process still runs but could not be read.
   */
  processHasEnvironment?: (pid: number, entry: string) => Promise<boolean>;
  /** The TCP ports each of the given processes listens on; null turns port lookups off. */
  listeningPorts?: ((pids: readonly number[]) => Promise<Map<number, number[]>>) | null;
  /** Each job's listening sockets with addresses, from one look for all of them; fails closed (design jobs). */
  jobSockets?: (
    groups: ReadonlyMap<string, number>,
    roots?: ReadonlyMap<string, number>,
  ) => Promise<Map<string, JobSockets>>;
  /** A design job's processes that left its group (a `setsid` child), found by parent pid. */
  designStrays?: (pgid: number) => Promise<number[]>;
  /**
   * Every live process of this user started with this `NAME=value` in its
   * environment, wherever its group or parent is now; rejects when it could not look.
   */
  markedProcesses?: (entry: string) => Promise<number[]>;
  portScanMs?: number;
  adoptedPollMs?: number;
  adoptSettleMs?: number;
  log?: (message: string, error?: unknown) => void;
}

/** Processes a `run_command` call left running in its process group. */
export interface AdoptBackgroundJobInput {
  /** The id whose marker the command's processes carry (see `newBackgroundJobId`). */
  id: string;
  chatId: string;
  workspaceId: string;
  cwd: string;
  command: string;
  description?: string;
  processGroup: number;
  /** What the leftovers still write to, when they kept the command's output open. */
  output?: { stdout: Readable; stderr: Readable };
}

export interface StartBackgroundJobInput {
  chatId: string;
  workspaceId: string;
  cwd: string;
  command: string;
  description?: string;
  env: NodeJS.ProcessEnv;
  /** Stop the job once its chat has settled (see `ChatSettlement`). */
  stopWhenChatSettles?: boolean;
}

interface DesignLogState {
  appRoot: string;
  /** Byte offset of the current log file's first byte. */
  currentStart: number;
  /** Byte offset of the rotated file's first byte, while one is kept. */
  rotatedStart?: number;
  rotatedPath: string;
}

interface JobRecord {
  view: BackgroundJobView;
  owner: JobOwner;
  design?: DesignLogState;
  cwd: string;
  child?: ChildProcess;
  log?: fs.WriteStream;
  /** Settles once the log file is closed: the stream opens it asynchronously, so removing it earlier lets the open recreate it. */
  logClosed?: Promise<void>;
  logPath: string;
  tail: string;
  decoder: StringDecoder;
  stopRequested?: BackgroundJobEndReason;
  forceTimer?: ReturnType<typeof setTimeout>;
  leftoverTimer?: ReturnType<typeof setTimeout>;
  exited: Promise<void>;
  processStart?: string;
  /** Someone is waiting on this job right now and reports its end themselves. */
  watched?: boolean;
  /** An adopted job: the process group a command left running, with no child handle. */
  adoptedGroup?: number;
  adoptedTimer?: ReturnType<typeof setInterval>;
  /** Resolves true once the adopted job has ended, false when its end could not be confirmed. */
  adoptedStop?: Promise<boolean>;
  adoptedOutput?: { stdout: Readable; stderr: Readable };
  settleExited?: () => void;
  nextPortScanAt?: number;
  /** A design job's stop: its descendants outside the group are found first, then everything is signalled. */
  designStop?: Promise<void>;
}

/** Durable note of running jobs, so a launch after a crash can stop what was left. */
interface RunningRecordFile {
  version: 1;
  jobs: Array<{
    id: string;
    pid: number;
    processStart?: string;
    check?: { workspaceId: string; chatId: string };
    design?: true;
  }>;
}

const RECORD_FILE = "running.json";
/** Forced rounds against marked leftovers, each preceded by a fresh look for what the last round missed. */
const FORCED_REAP_ROUNDS = 3;
const FORCED_REAP_WAIT_MS = 1_000;

export function newBackgroundJobId(): string {
  return `job_${randomBytes(4).toString("hex")}`;
}

function oneLine(value: string, max: number): string {
  return value
    .replace(/[\p{Cc}\p{Cf}]+/gu, " ")
    .replace(/\s+/gu, " ")
    .trim()
    .slice(0, max);
}

export function defaultProcessStartTime(pid: number): Promise<string | undefined> {
  return new Promise((resolve) => {
    execFile(
      "ps",
      ["-o", "lstart=", "-p", String(pid)],
      { timeout: 2_000, env: { ...process.env, LC_ALL: "C" } },
      (error, stdout) => {
        const value = typeof stdout === "string" ? stdout.trim() : "";
        resolve(error || !value ? undefined : value);
      },
    );
  });
}

export function defaultProcessGroups(): Promise<Map<number, number[]>> {
  return new Promise((resolve, reject) => {
    execFile(
      "ps",
      ["-A", "-o", "pid=,pgid="],
      { timeout: 2_000, maxBuffer: 4 * 1024 * 1024 },
      (error, stdout) => {
        if (error || typeof stdout !== "string")
          return reject(error ?? new Error("ps printed nothing."));
        const groups = new Map<number, number[]>();
        for (const line of stdout.split("\n")) {
          const [pid, group] = line.trim().split(/\s+/u).map(Number);
          if (!Number.isSafeInteger(pid) || !Number.isSafeInteger(group) || pid! <= 1) continue;
          const members = groups.get(group!) ?? [];
          members.push(pid!);
          groups.set(group!, members);
        }
        resolve(groups);
      },
    );
  });
}

export async function defaultProcessGroupMembers(pgid: number): Promise<number[]> {
  return (await defaultProcessGroups()).get(pgid) ?? [];
}

/** Gone, or a zombie: ended but not yet reaped. */
async function linuxProcessEnded(pid: number): Promise<boolean> {
  const stat = await fsp.readFile(`/proc/${pid}/stat`, "utf8").catch(() => "");
  // The state follows the command name, which is in parentheses and may hold spaces.
  return !stat || stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3) === "Z";
}

export function defaultProcessHasEnvironment(pid: number, entry: string): Promise<boolean> {
  // A process that has gone carries nothing; one that still runs but could
  // not be read is unknown, never "not ours".
  const unreadable = (error: unknown) =>
    processExists(pid) ? Promise.reject(error) : Promise.resolve(false);
  if (process.platform === "linux") {
    return fsp.readFile(`/proc/${pid}/environ`, "utf8").then(
      (environment) => environment.split("\0").includes(entry),
      // An ended process that nothing has reaped yet has no environment to read.
      async (error: unknown) => ((await linuxProcessEnded(pid)) ? false : unreadable(error)),
    );
  }
  return new Promise<boolean>((resolve, reject) => {
    // macOS prints the environment a process started with after its command.
    execFile(
      "ps",
      ["-E", "-ww", "-o", "command=", "-p", String(pid)],
      { timeout: 2_000, maxBuffer: 4 * 1024 * 1024 },
      (error, stdout) => {
        if (!error && typeof stdout === "string")
          return resolve(stdout.split(/\s+/u).includes(entry));
        unreadable(error).then(resolve, reject);
      },
    );
  });
}

/**
 * Every live process of this user whose starting environment holds `entry`.
 * Linux reads each `/proc/<pid>/environ` (another user's is unreadable and
 * skipped). macOS's `ps -E` prints a process's starting environment after its
 * command for this user's processes, though not for Apple's own platform
 * binaries, so a marked `sh` or `sleep` there is not found.
 */
const PROCFS_ENVIRON_CONCURRENCY = 32;

export async function defaultMarkedProcesses(entry: string): Promise<number[]> {
  const found: number[] = [];
  if (process.platform === "linux") {
    const pids: number[] = [];
    for (const name of await fsp.readdir("/proc")) {
      const pid = Number(name);
      if (!Number.isSafeInteger(pid) || pid <= 1 || pid === process.pid) continue;
      pids.push(pid);
    }
    const matches = await mapWithConcurrency(pids, PROCFS_ENVIRON_CONCURRENCY, async (pid) => {
      const environment = await fsp.readFile(`/proc/${pid}/environ`, "utf8").catch(() => "");
      return environment.includes(entry) && environment.split("\0").includes(entry);
    });
    for (let index = 0; index < pids.length; index += 1) {
      if (matches[index]) found.push(pids[index]!);
    }
    return found;
  }
  const stdout = await new Promise<string>((resolve, reject) => {
    execFile(
      "ps",
      ["-E", "-A", "-ww", "-o", "pid=,command="],
      { timeout: 5_000, maxBuffer: 32 * 1024 * 1024 },
      (error, out) => {
        if (error || typeof out !== "string") reject(error ?? new Error("ps printed nothing."));
        else resolve(out);
      },
    );
  });
  for (const line of stdout.split("\n")) {
    const match = /^\s*(\d+)\s+(.*)$/u.exec(line);
    const pid = Number(match?.[1]);
    if (!match || pid <= 1 || pid === process.pid) continue;
    if (match[2]!.split(/\s+/u).includes(entry)) found.push(pid);
  }
  return found;
}

/** A chat, or Aiden, already runs as many background jobs as it may. */
export class BackgroundJobLimitError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "BackgroundJobLimitError";
  }
}

function signalEach(pids: readonly number[], signal: NodeJS.Signals): void {
  for (const pid of pids) {
    try {
      process.kill(pid, signal);
    } catch {
      // Already gone.
    }
  }
}

function processExists(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

function groupExists(pid: number): boolean {
  try {
    process.kill(-pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

function signalPid(pid: number, signal: NodeJS.Signals): void {
  try {
    process.kill(pid, signal);
  } catch {
    // Already gone.
  }
}

/** Descendants of a group leader that are in another process group. */
async function defaultDesignStrays(pgid: number): Promise<number[]> {
  const table = await processTable(defaultSocketReaderDeps());
  if (!table.ok) return [];
  const groupOf = new Map(table.rows.map((row) => [row.pid, row.pgid]));
  return jobProcessTree(table.rows, pgid).filter(
    (pid) => pid > 1 && pid !== process.pid && groupOf.get(pid) !== pgid,
  );
}

function signalGroup(pid: number, signal: NodeJS.Signals): void {
  try {
    process.kill(-pid, signal);
  } catch {
    try {
      process.kill(pid, signal);
    } catch {
      // Already gone.
    }
  }
}

function ownedBy(job: JobRecord, chatId: string): boolean {
  return job.owner.kind === "chat" && job.owner.chatId === chatId;
}

function isDesign(job: JobRecord): boolean {
  return job.owner.kind === "design";
}

function designView(job: JobRecord): DesignJobView {
  const { chatId: _chatId, stopWhenChatSettles: _settles, origin: _origin, ...rest } = job.view;
  return {
    ...rest,
    ...(rest.ports ? { ports: [...rest.ports] } : {}),
    owner: "design",
    appRoot: job.design!.appRoot,
    oldestKeptByte: job.design!.rotatedStart ?? job.design!.currentStart,
  };
}

/** Opened synchronously, so the file exists at once and a rotation can rename it at any time. */
function openLogStream(logPath: string): fs.WriteStream {
  const fd = fs.openSync(logPath, "w", 0o600);
  return fs.createWriteStream("", { fd });
}

export class BackgroundJobs {
  private readonly jobs = new Map<string, JobRecord>();
  private readonly now: () => number;
  private readonly stopGraceMs: number;
  private readonly maxLogBytes: number;
  private readonly maxRunningPerChat: number;
  private readonly maxRunning: number;
  private readonly maxRunningDesign: number;
  private readonly designLogRotateBytes: number;
  private readonly maxFinished: number;
  private readonly processStartTime: (pid: number) => Promise<string | undefined>;
  private readonly processGroups: () => Promise<Map<number, number[]>>;
  private readonly processGroupMembers: (pgid: number) => Promise<number[]>;
  private readonly processHasEnvironment: (pid: number, entry: string) => Promise<boolean>;
  private readonly listeningPorts:
    | ((pids: readonly number[]) => Promise<Map<number, number[]>>)
    | null;
  private readonly portScanMs: number;
  private readonly adoptedPollMs: number;
  private readonly adoptSettleMs: number;
  private portTimer?: ReturnType<typeof setInterval>;
  private portScanRunning = false;
  private recordWrite: Promise<void> = Promise.resolve();
  /** Last launch's jobs whose marked processes outlived cleanup; kept in the record so the next launch tries again. */
  private carriedOver: RunningRecordFile["jobs"] = [];
  private readonly checkGroups = new Map<string, RunningRecordFile["jobs"][number]>();
  private closed = false;

  constructor(private readonly options: BackgroundJobsOptions) {
    this.now = options.now ?? Date.now;
    this.stopGraceMs = options.stopGraceMs ?? JOB_STOP_GRACE_MS;
    this.maxLogBytes = options.maxLogBytes ?? MAX_JOB_LOG_BYTES;
    this.maxRunningPerChat = options.maxRunningPerChat ?? MAX_RUNNING_JOBS_PER_CHAT;
    this.maxRunning = options.maxRunning ?? MAX_RUNNING_JOBS;
    this.maxRunningDesign = options.maxRunningDesign ?? MAX_RUNNING_DESIGN_JOBS;
    this.designLogRotateBytes = options.designLogRotateBytes ?? DESIGN_JOB_LOG_ROTATE_BYTES;
    this.maxFinished = options.maxFinished ?? MAX_FINISHED_JOBS;
    this.processStartTime = options.processStartTime ?? defaultProcessStartTime;
    this.processGroups = options.processGroups ?? defaultProcessGroups;
    this.processGroupMembers =
      options.processGroupMembers ?? (async (pgid) => (await this.processGroups()).get(pgid) ?? []);
    this.processHasEnvironment = options.processHasEnvironment ?? defaultProcessHasEnvironment;
    this.listeningPorts =
      options.listeningPorts === undefined
        ? defaultListeningPortsByProcess
        : options.listeningPorts;
    this.portScanMs = options.portScanMs ?? JOB_PORT_SCAN_MS;
    this.adoptedPollMs = options.adoptedPollMs ?? ADOPTED_JOB_POLL_MS;
    this.adoptSettleMs = options.adoptSettleMs ?? ADOPT_SETTLE_MS;
  }

  start(input: StartBackgroundJobInput): BackgroundJobView {
    if (this.closed) throw new Error("Aiden is closing; background jobs cannot start now.");
    if (process.platform === "win32") throw new Error("Background jobs run on macOS and Linux.");
    const command = input.command.trim();
    if (!command) throw new Error("Give the command to run.");
    if (command.length > MAX_JOB_COMMAND_CHARS) throw new Error("The command is too long.");
    this.assertRoomFor(input.chatId);
    fs.mkdirSync(this.options.logDir, { recursive: true, mode: 0o700 });
    const id = newBackgroundJobId();
    const logPath = path.join(this.options.logDir, `${id}.log`);
    const { log, logClosed } = this.openLog(logPath);
    const description = input.description
      ? oneLine(input.description, MAX_JOB_DESCRIPTION_CHARS)
      : "";
    const view: BackgroundJobView = {
      id,
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      command,
      ...(description ? { description } : {}),
      state: "running",
      startedAt: this.now(),
      outputBytes: 0,
      ...(input.stopWhenChatSettles ? { stopWhenChatSettles: true as const } : {}),
    };
    let resolveExited!: () => void;
    const exited = new Promise<void>((resolve) => {
      resolveExited = resolve;
    });
    const record: JobRecord = {
      view,
      owner: { kind: "chat", chatId: input.chatId },
      cwd: input.cwd,
      log,
      logClosed,
      logPath,
      tail: "",
      decoder: new StringDecoder("utf8"),
      exited,
    };
    let child: ChildProcess;
    try {
      child = spawn(command, {
        cwd: input.cwd,
        detached: true,
        env: { ...input.env, [BACKGROUND_JOB_MARKER]: id },
        shell: true,
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch (error) {
      log.end();
      throw error instanceof Error ? error : new Error(String(error));
    }
    this.track(record, child, resolveExited);
    this.options.onChange?.(input.chatId);
    this.schedulePortScans();
    return { ...view };
  }

  /**
   * Design mode's dev server (or its install) for one app root: the argv runs
   * as is, with no shell, in its own process group. No chat owns it, so it
   * never wakes or lists in a chat; `onDesignChange` hears about it instead.
   * Its log rotates rather than stopping the job.
   */
  startDesign(input: StartDesignJobInput): DesignJobView {
    if (this.closed) throw new Error("Aiden is closing; background jobs cannot start now.");
    if (process.platform === "win32") throw new Error("Background jobs run on macOS and Linux.");
    const display = oneLine(input.display, MAX_JOB_COMMAND_CHARS);
    if (!input.argv.file || !display) throw new Error("Give the command to run.");
    this.assertRoomForDesign();
    fs.mkdirSync(this.options.logDir, { recursive: true, mode: 0o700 });
    const id = newBackgroundJobId();
    const logPath = path.join(this.options.logDir, `${id}.log`);
    const { log, logClosed } = this.openLog(logPath);
    const description = oneLine(input.description, MAX_JOB_DESCRIPTION_CHARS);
    const view: BackgroundJobView = {
      id,
      chatId: "",
      workspaceId: input.workspaceId,
      command: display,
      ...(description ? { description } : {}),
      state: "running",
      startedAt: this.now(),
      outputBytes: 0,
    };
    let resolveExited!: () => void;
    const exited = new Promise<void>((resolve) => {
      resolveExited = resolve;
    });
    const record: JobRecord = {
      view,
      owner: { kind: "design", workspaceId: input.workspaceId, appRoot: input.appRoot },
      design: {
        appRoot: input.appRoot,
        currentStart: 0,
        rotatedPath: path.join(this.options.logDir, `${id}.1.log`),
      },
      cwd: input.cwd,
      log,
      logClosed,
      logPath,
      tail: "",
      decoder: new StringDecoder("utf8"),
      exited,
    };
    let child: ChildProcess;
    try {
      child = spawn(input.argv.file, [...input.argv.args], {
        cwd: input.cwd,
        detached: true,
        env: { ...input.env, [BACKGROUND_JOB_MARKER]: id },
        shell: false,
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch (error) {
      log.end();
      throw error instanceof Error ? error : new Error(String(error));
    }
    this.track(record, child, resolveExited);
    this.options.onDesignChange?.(designView(record));
    this.schedulePortScans();
    return designView(record);
  }

  /** Wires a spawned child to its record: output, end, start time and the running record. */
  private track(record: JobRecord, child: ChildProcess, resolveExited: () => void): void {
    const view = record.view;
    const id = view.id;
    record.child = child;
    if (child.pid) view.pid = child.pid;
    this.jobs.set(id, record);
    const capture = (chunk: Buffer) => this.capture(record, chunk);
    child.stdout?.on("data", capture);
    child.stderr?.on("data", capture);
    child.once("error", (error) => {
      this.append(record, `\n[Aiden could not run this command: ${error.message}]\n`);
      this.finish(record, null, null);
      resolveExited();
    });
    child.once("exit", () => {
      this.endLeftovers(record);
      // A design job's setsid children outlive its group when it crashes: end them by marker.
      if (isDesign(record))
        void this.sweepMarked(id).catch((error: unknown) =>
          this.options.log?.("A design job's leftovers could not be ended.", error),
        );
    });
    child.once("close", (code, signal) => {
      this.finish(record, code, signal);
      resolveExited();
    });
    if (child.pid) {
      const pid = child.pid;
      void this.processStartTime(pid).then((start) => {
        if (start && record.view.state === "running") {
          record.processStart = start;
          this.writeRecord();
        }
      });
    }
    this.writeRecord();
  }

  private assertRoomFor(chatId: string): void {
    const running = [...this.jobs.values()].filter(
      (job) => job.view.state === "running" && !isDesign(job),
    );
    if (running.filter((job) => ownedBy(job, chatId)).length >= this.maxRunningPerChat) {
      throw new BackgroundJobLimitError(
        `This chat already has ${this.maxRunningPerChat} background jobs running. Stop one before starting another.`,
      );
    }
    if (running.length >= this.maxRunning) {
      throw new BackgroundJobLimitError(
        `Aiden already has ${this.maxRunning} background jobs running. Stop one before starting another.`,
      );
    }
  }

  private assertRoomForDesign(): void {
    const running = [...this.jobs.values()].filter(
      (job) => job.view.state === "running" && isDesign(job),
    ).length;
    if (running >= this.maxRunningDesign) {
      throw new BackgroundJobLimitError(
        `Design mode already runs ${this.maxRunningDesign} apps. Stop one before starting another.`,
      );
    }
  }

  /**
   * Track what a `run_command` call left running (a server started with a
   * trailing `&`) as a job of the chat, so it is listed, can be stopped, and
   * ends with the chat or with Aiden. Only processes in that group carrying
   * the command's marker count; nothing is adopted without one. Adopted jobs
   * have no exit code, and their end is not announced to the chat. What is
   * still exiting after a short wait is not taken over. Throws
   * `BackgroundJobLimitError` when the chat or Aiden has no room for another
   * job; nothing is adopted then.
   */
  async adopt(input: AdoptBackgroundJobInput): Promise<BackgroundJobView | undefined> {
    if (this.closed || process.platform === "win32") return undefined;
    const group = input.processGroup;
    if (!isBackgroundJobId(input.id) || this.jobs.has(input.id)) return undefined;
    if (!Number.isSafeInteger(group) || group <= 1 || !groupExists(group)) return undefined;
    if (this.adoptSettleMs > 0)
      await new Promise((resolve) => setTimeout(resolve, this.adoptSettleMs));
    if (this.closed || this.jobs.has(input.id) || !groupExists(group)) return undefined;
    if (!(await this.markedMembers(group, input.id)).length) return undefined;
    if (this.closed || this.jobs.has(input.id)) return undefined;
    this.assertRoomFor(input.chatId);
    const command = oneLine(input.command, MAX_JOB_COMMAND_CHARS);
    const description = input.description
      ? oneLine(input.description, MAX_JOB_DESCRIPTION_CHARS)
      : "";
    const view: BackgroundJobView = {
      id: input.id,
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      command,
      ...(description ? { description } : {}),
      state: "running",
      startedAt: this.now(),
      pid: group,
      outputBytes: 0,
      origin: "command",
    };
    let settleExited!: () => void;
    const exited = new Promise<void>((resolve) => {
      settleExited = resolve;
    });
    const logPath = path.join(this.options.logDir, `${input.id}.log`);
    const record: JobRecord = {
      view,
      owner: { kind: "chat", chatId: input.chatId },
      cwd: input.cwd,
      logPath,
      tail: input.output ? ADOPTED_JOB_OUTPUT_NOTE : ADOPTED_JOB_NOTE,
      decoder: new StringDecoder("utf8"),
      exited,
      adoptedGroup: group,
      settleExited,
    };
    if (input.output) {
      fs.mkdirSync(this.options.logDir, { recursive: true, mode: 0o700 });
      ({ log: record.log, logClosed: record.logClosed } = this.openLog(logPath));
      record.adoptedOutput = input.output;
      const capture = (chunk: Buffer) => this.capture(record, chunk);
      input.output.stdout.on("data", capture);
      input.output.stderr.on("data", capture);
      // The command paused them when it returned, so nothing is lost meanwhile.
      input.output.stdout.resume();
      input.output.stderr.resume();
    }
    this.jobs.set(input.id, record);
    // The group can outlive the job: a helper started without the marker, or
    // ended processes nobody has reaped yet. So every few polls, look for live
    // marked processes too; a failed look proves nothing and changes nothing.
    let polls = 0;
    let looking = false;
    record.adoptedTimer = setInterval(() => {
      if (!groupExists(group)) {
        this.finishAdopted(record);
        return;
      }
      polls += 1;
      if (polls % ADOPTED_JOB_OWNER_CHECK_POLLS !== 0 || looking || record.adoptedStop) return;
      looking = true;
      void this.markedMembers(group, input.id)
        .then((left) => {
          if (left.length === 0 && !record.adoptedStop) this.finishAdopted(record);
        })
        .catch(() => undefined)
        .finally(() => {
          looking = false;
        });
    }, this.adoptedPollMs);
    record.adoptedTimer.unref?.();
    this.writeRecord();
    this.options.onChange?.(input.chatId);
    this.schedulePortScans();
    return { ...view };
  }

  list(chatId: string): BackgroundJobView[] {
    return [...this.jobs.values()]
      .filter((job) => ownedBy(job, chatId))
      .map((job) => ({ ...job.view }))
      .sort((left, right) => right.startedAt - left.startedAt);
  }

  /** Every job Aiden tracks, in every chat (keep-awake reads which are running). */
  listAll(): BackgroundJobView[] {
    return [...this.jobs.values()].map((job) => ({ ...job.view }));
  }

  get(chatId: string, jobId: string): BackgroundJobView | undefined {
    const job = this.jobs.get(jobId);
    return job && ownedBy(job, chatId) ? { ...job.view } : undefined;
  }

  /** The newest output, at most `maxChars` (default all of the kept tail). */
  read(
    chatId: string,
    jobId: string,
    maxChars = JOB_TAIL_CHARS,
  ): { job: BackgroundJobView; output: string; truncated: boolean } {
    const job = this.jobs.get(jobId);
    if (!job || !ownedBy(job, chatId))
      throw new Error(`There is no background job "${jobId}" in this chat.`);
    const limit = Math.max(1, Math.min(JOB_TAIL_CHARS, Math.floor(maxChars)));
    const { text, truncated } = tailText(job.tail, limit);
    return {
      job: { ...job.view },
      output: text,
      truncated: truncated || job.view.outputBytes > Buffer.byteLength(job.tail),
    };
  }

  /**
   * Wait up to `ms` for a job to end. A job that ends while someone waits is
   * reported to that waiter, not through `onEnded`.
   */
  async settle(chatId: string, jobId: string, ms: number): Promise<BackgroundJobView> {
    const job = this.jobs.get(jobId);
    if (!job || !ownedBy(job, chatId))
      throw new Error(`There is no background job "${jobId}" in this chat.`);
    if (job.view.state !== "running") return { ...job.view };
    job.watched = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        job.exited,
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, ms);
        }),
      ]);
    } finally {
      if (timer) clearTimeout(timer);
      job.watched = false;
    }
    return { ...job.view };
  }

  runningCount(chatId?: string): number {
    return [...this.jobs.values()].filter(
      (job) =>
        job.view.state === "running" &&
        !isDesign(job) &&
        (chatId === undefined || ownedBy(job, chatId)),
    ).length;
  }

  /** Stop one job: polite first, forced after the grace period. Resolves once it has ended. */
  async stop(
    chatId: string,
    jobId: string,
    reason: BackgroundJobEndReason,
  ): Promise<BackgroundJobView> {
    const job = this.jobs.get(jobId);
    if (!job || !ownedBy(job, chatId))
      throw new Error(`There is no background job "${jobId}" in this chat.`);
    await this.stopRecord(job, reason);
    return { ...job.view };
  }

  getDesign(jobId: string): DesignJobView | undefined {
    const job = this.jobs.get(jobId);
    return job && isDesign(job) ? designView(job) : undefined;
  }

  /** A design job's newest output kept in memory (at most `JOB_TAIL_CHARS`), for its printed URL and crash tail; "" for any other id. */
  designTail(jobId: string): string {
    const job = this.jobs.get(jobId);
    return job && isDesign(job) ? job.tail : "";
  }

  /** A workspace's design jobs, newest first. */
  listDesign(workspaceId: string): DesignJobView[] {
    return [...this.jobs.values()]
      .filter((job) => isDesign(job) && job.view.workspaceId === workspaceId)
      .map(designView)
      .sort((left, right) => right.startedAt - left.startedAt);
  }

  /**
   * Every listening TCP socket, with its address, of each design job's process
   * group and descendants: one `ps` and one socket read for all of them. A job
   * that isn't a running design job, or whose read failed, comes back failed,
   * never as an empty list.
   */
  async designSockets(
    jobIds: readonly string[],
    roots?: ReadonlyMap<string, number>,
  ): Promise<Map<string, JobSockets>> {
    const results = new Map<string, JobSockets>();
    const groups = new Map<string, number>();
    for (const jobId of jobIds) {
      const job = this.jobs.get(jobId);
      const pid = job?.child?.pid;
      if (!job || !isDesign(job) || job.view.state !== "running" || !pid)
        results.set(jobId, { ok: false, reason: "not running" });
      else groups.set(jobId, pid);
    }
    // 2c: attached servers' holders ride the same `ps`, with their own socket read.
    if (groups.size || roots?.size) {
      const look =
        this.options.jobSockets ??
        ((jobGroups: ReadonlyMap<string, number>, attachRoots?: ReadonlyMap<string, number>) =>
          readJobSockets(jobGroups, undefined, attachRoots));
      const read = roots?.size ? await look(groups, roots) : await look(groups);
      for (const key of [...groups.keys(), ...(roots?.keys() ?? [])])
        results.set(key, read.get(key) ?? { ok: false, reason: "not read" });
    }
    return results;
  }

  /**
   * Every process in a running job's tree (2c, A-M1): design jobs, chat and
   * check jobs, and adopted groups alike, from rows the caller already read.
   * Connect running server… never lists these, and an attach never accepts one.
   */
  ownedPids(rows: readonly ProcessRow[]): Set<number> {
    const owned = new Set<number>();
    for (const job of this.jobs.values()) {
      if (job.view.state !== "running") continue;
      const group = job.adoptedGroup ?? job.child?.pid;
      if (!group) continue;
      for (const pid of jobProcessTree(rows, group)) owned.add(pid);
    }
    return owned;
  }

  /** Stop a design job: polite first, forced after the grace period. Resolves once it has ended. Idempotent. */
  async stopDesign(
    jobId: string,
    reason: BackgroundJobEndReason = "person",
  ): Promise<DesignJobView> {
    const job = this.jobs.get(jobId);
    if (!job || !isDesign(job)) throw new Error(`There is no design job "${jobId}".`);
    await this.stopRecord(job, reason);
    return designView(job);
  }

  /**
   * Bytes of a design job's whole output from `after`, read from its log
   * files: at most `maxBytes`. A cursor before the oldest kept byte starts
   * there (`truncated`); one past the end reads nothing. The text is decoded
   * leniently, so a character cut at either edge reads as U+FFFD.
   */
  async readDesignLog(
    jobId: string,
    options: { after: number; maxBytes: number },
  ): Promise<DesignLogRead> {
    const job = this.jobs.get(jobId);
    if (!job || !isDesign(job)) throw new Error(`There is no design job "${jobId}".`);
    const state = job.design!;
    const end = job.view.outputBytes;
    const oldest = state.rotatedStart ?? state.currentStart;
    const requested = Math.max(0, Math.floor(Number.isFinite(options.after) ? options.after : 0));
    const truncated = requested < oldest;
    const from = Math.min(Math.max(requested, oldest), end);
    const maxBytes = Math.max(0, Math.floor(options.maxBytes));
    if (from >= end || maxBytes === 0) return { text: "", from, next: from, end, truncated };
    const segments = [
      ...(state.rotatedStart !== undefined
        ? [{ file: state.rotatedPath, start: state.rotatedStart, end: state.currentStart }]
        : []),
      { file: job.logPath, start: state.currentStart, end },
    ];
    const chunks: Buffer[] = [];
    let at = from;
    let left = Math.min(maxBytes, end - from);
    for (const segment of segments) {
      if (left <= 0 || at >= segment.end || at < segment.start) continue;
      const want = Math.min(left, segment.end - at);
      const got = await readAt(segment.file, at - segment.start, want);
      chunks.push(got);
      at += got.length;
      left -= got.length;
      // A short read (output not flushed yet, or a file rotated away) ends here, so nothing is skipped.
      if (got.length < want) break;
    }
    let bytes = Buffer.concat(chunks);
    // A cursor on continuation bytes starts at the next character (D4), so no read begins with half a character.
    const skipped = leadingContinuationBytes(bytes);
    bytes = bytes.subarray(skipped);
    // While more bytes can follow (the job runs, or this read stopped short), end before an incomplete
    // character: its bytes stay in the log and arrive whole in the next read. An ended job's last bytes
    // are returned as they are, so `next` reaches `end`.
    if (job.view.state === "running" || at < end) {
      const cut = incompleteTrailingBytes(bytes);
      bytes = bytes.subarray(0, bytes.length - cut);
      at -= cut;
    }
    return { text: bytes.toString("utf8"), from: from + skipped, next: at, end, truncated };
  }

  private openLog(logPath: string): { log: fs.WriteStream; logClosed: Promise<void> } {
    const log = openLogStream(logPath);
    log.on("error", (error) =>
      this.options.log?.("A background job log could not be written.", error),
    );
    const logClosed = new Promise<void>((resolve) => log.once("close", () => resolve()));
    return { log, logClosed };
  }

  /** Delete a job's log once its stream has closed, so a late open cannot bring it back. */
  private async removeLog(job: JobRecord): Promise<void> {
    job.log?.end();
    job.log = undefined;
    await job.logClosed;
    await fsp.rm(job.logPath, { force: true }).catch(() => undefined);
    if (job.design) await fsp.rm(job.design.rotatedPath, { force: true }).catch(() => undefined);
  }

  async stopChat(chatId: string, reason: BackgroundJobEndReason, forget = false): Promise<void> {
    const jobs = [...this.jobs.values()].filter((job) => ownedBy(job, chatId));
    await Promise.all(jobs.map((job) => this.stopRecord(job, reason)));
    if (forget) {
      for (const job of jobs) {
        // A stop that could not be confirmed keeps the job, so quitting and
        // the next launch still stop what may be running.
        if (job.view.state === "running") continue;
        this.jobs.delete(job.view.id);
        await this.removeLog(job);
      }
      this.options.onChange?.(chatId);
    }
  }

  /** Whether the chat has a running job that asked to stop once the chat settles. */
  hasSettleStoppable(chatId: string): boolean {
    return [...this.jobs.values()].some(
      (job) =>
        ownedBy(job, chatId) &&
        job.view.state === "running" &&
        job.view.stopWhenChatSettles === true,
    );
  }

  /**
   * The chat went quiet: stop only its running jobs that asked for this, with
   * `chat-settled`. Other jobs keep running. Returns the jobs that were stopped.
   */
  async stopSettled(chatId: string): Promise<BackgroundJobView[]> {
    const jobs = [...this.jobs.values()].filter(
      (job) =>
        ownedBy(job, chatId) &&
        job.view.state === "running" &&
        job.view.stopWhenChatSettles === true,
    );
    await Promise.all(jobs.map((job) => this.stopRecord(job, "chat-settled")));
    return jobs.map((job) => ({ ...job.view }));
  }

  async stopWorkspace(workspaceId: string, reason: BackgroundJobEndReason): Promise<void> {
    const jobs = [...this.jobs.values()].filter((job) => job.view.workspaceId === workspaceId);
    await Promise.all(jobs.map((job) => this.stopRecord(job, reason)));
    for (const entry of this.checkGroups.values()) {
      if (entry.check?.workspaceId === workspaceId) await this.releaseCheckGroup(entry);
    }
    if (jobs.some((job) => job.view.state === "running")) {
      throw new Error("Could not confirm the workspace’s background jobs stopped. Try again.");
    }
  }

  /** Stop everything for quit; no new jobs start afterwards. */
  async shutdown(): Promise<void> {
    this.closed = true;
    if (this.portTimer) clearInterval(this.portTimer);
    this.portTimer = undefined;
    await Promise.all([...this.jobs.values()].map((job) => this.stopRecord(job, "app-quit")));
    await this.recordWrite;
  }

  /**
   * After a crash, jobs from the last launch may still run. Stop each one whose
   * pid still names the same process (same start time). When that shell has
   * already gone, stop what it left in its group, but only processes that
   * carry the job's marker, so a reused pid is never mistaken for a job. A
   * process can start another while it ends, so each forced round looks for
   * marked members again, and a job whose marked processes still run stays
   * in the record for the next launch. Then clear old logs.
   */
  async reapPreviousLaunch(): Promise<number> {
    const recordPath = path.join(this.options.logDir, RECORD_FILE);
    let parsed: RunningRecordFile | undefined;
    try {
      const value = JSON.parse(await fsp.readFile(recordPath, "utf8")) as RunningRecordFile;
      if (value?.version === 1 && Array.isArray(value.jobs)) parsed = value;
    } catch {
      parsed = undefined;
    }
    let stopped = 0;
    const survivors: RunningRecordFile["jobs"] = [];
    for (const entry of parsed?.jobs ?? []) {
      if (!entry || !Number.isSafeInteger(entry.pid) || entry.pid <= 1 || !groupExists(entry.pid))
        continue;
      const current = entry.processStart ? await this.processStartTime(entry.pid) : undefined;
      if (current && current === entry.processStart) {
        signalGroup(entry.pid, "SIGTERM");
        await this.waitUntil(() => !groupExists(entry.pid));
        if (groupExists(entry.pid)) signalGroup(entry.pid, "SIGKILL");
        if (entry.check && (await processGroupStillRuns(entry.pid))) survivors.push(entry);
        else stopped += 1;
        continue;
      }
      if (typeof entry.id !== "string" || !/^job_[0-9a-f]{8}$/u.test(entry.id)) continue;
      // A look that failed keeps the job for the next launch rather than counting it as gone.
      const left = await this.endMarked(entry.pid, entry.id).catch(() => undefined);
      if (left === undefined) {
        survivors.push(entry);
        continue;
      }
      // Without the original leader, an unobservable marker cannot prove a
      // surviving check group is safe to release. Never signal by group here.
      if (entry.check && !current && (await processGroupStillRuns(entry.pid))) {
        survivors.push(entry);
        continue;
      }
      if (left.signalled === 0) continue;
      if (left.remaining) survivors.push(entry);
      else stopped += 1;
    }
    this.carriedOver = survivors.filter((entry) => !entry.check);
    for (const entry of survivors) {
      if (entry.check) this.checkGroups.set(entry.id, entry);
    }
    try {
      for (const name of await fsp.readdir(this.options.logDir)) {
        if (
          /^job_[0-9a-f]{8}(?:\.1)?\.log$/u.test(name) ||
          (name === RECORD_FILE && !survivors.length)
        ) {
          await fsp.rm(path.join(this.options.logDir, name), { force: true });
        }
      }
    } catch {
      // No log directory yet.
    }
    if (survivors.length) {
      this.writeRecord();
      await this.recordWrite;
    }
    // A design job's setsid children left its group, so ending the group missed them: find them by marker.
    for (const entry of parsed?.jobs ?? []) {
      if (
        entry?.design === true &&
        typeof entry.id === "string" &&
        /^job_[0-9a-f]{8}$/u.test(entry.id)
      )
        await this.sweepMarked(entry.id);
    }
    return stopped;
  }

  /**
   * Ends every process still carrying a job's marker, wherever it is now:
   * politely, then forced. A look that fails ends nothing.
   */
  private async sweepMarked(jobId: string): Promise<void> {
    const find = this.options.markedProcesses ?? defaultMarkedProcesses;
    const entry = `${BACKGROUND_JOB_MARKER}=${jobId}`;
    const asked = await find(entry).catch((): number[] => []);
    if (!asked.length) return;
    signalEach(asked, "SIGTERM");
    await this.waitUntil(() => asked.every((pid) => !processExists(pid)));
    const left = await find(entry).catch(() => asked.filter((pid) => processExists(pid)));
    signalEach(left, "SIGKILL");
  }

  /**
   * Ends the processes in the group that carry this job's marker: politely,
   * then forced, looking again each round for any they started meanwhile.
   * Rejects when a look failed, since that proves nothing ended.
   */
  private async endMarked(
    group: number,
    jobId: string,
  ): Promise<{ signalled: number; remaining: number }> {
    let left = await this.markedMembers(group, jobId);
    const signalled = left.length;
    if (!signalled) return { signalled, remaining: 0 };
    signalEach(left, "SIGTERM");
    const asked = left;
    await this.waitUntil(() => asked.every((pid) => !processExists(pid)));
    for (
      let round = 0;
      (left = await this.markedMembers(group, jobId)).length && round < FORCED_REAP_ROUNDS;
      round += 1
    ) {
      const forced = left;
      signalEach(forced, "SIGKILL");
      await this.waitUntil(() => forced.every((pid) => !processExists(pid)), FORCED_REAP_WAIT_MS);
    }
    return { signalled, remaining: left.length };
  }

  /** Processes in the group that carry this job's marker. */
  private async markedMembers(group: number, jobId: string): Promise<number[]> {
    const marker = `${BACKGROUND_JOB_MARKER}=${jobId}`;
    const found: number[] = [];
    for (const pid of await this.processGroupMembers(group)) {
      if (await this.processHasEnvironment(pid, marker)) found.push(pid);
    }
    return found;
  }

  private async waitUntil(done: () => boolean, withinMs = this.stopGraceMs): Promise<void> {
    const deadline = this.now() + withinMs;
    while (!done() && this.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }

  /**
   * The shell has exited, but what it started in the background can keep the
   * output pipes, and so the job, open. End the rest of its group: politely
   * first, then forced, then let go of the pipes.
   */
  private endLeftovers(job: JobRecord): void {
    const pid = job.child?.pid;
    if (!pid || job.view.state !== "running" || job.forceTimer || !groupExists(pid)) return;
    signalGroup(pid, "SIGTERM");
    job.leftoverTimer = setTimeout(() => {
      if (groupExists(pid)) signalGroup(pid, "SIGKILL");
      const release = setTimeout(() => {
        job.child?.stdout?.destroy();
        job.child?.stderr?.destroy();
      }, 1_000);
      release.unref?.();
    }, this.stopGraceMs);
    job.leftoverTimer.unref?.();
  }

  private stopRecord(job: JobRecord, reason: BackgroundJobEndReason): Promise<void> {
    if (job.view.state !== "running") return job.exited;
    job.stopRequested ??= reason;
    const designPid = job.child?.pid;
    if (isDesign(job) && designPid) {
      job.designStop ??= this.stopDesignProcesses(job, designPid);
      return job.designStop.then(() => job.exited);
    }
    if (job.adoptedGroup !== undefined) {
      const stopping = (job.adoptedStop ??= this.stopAdopted(job, job.adoptedGroup));
      // A stop that could not confirm the end leaves the job running.
      return stopping.then((ended) => (ended ? job.exited : undefined));
    }
    const pid = job.child?.pid;
    if (!pid) return job.exited;
    if (!job.forceTimer) {
      signalGroup(pid, "SIGTERM");
      job.forceTimer = setTimeout(() => {
        if (groupExists(pid)) signalGroup(pid, "SIGKILL");
        // A process that left the group can still hold the output pipes open.
        const release = setTimeout(() => {
          job.child?.stdout?.destroy();
          job.child?.stderr?.destroy();
        }, 1_000);
        release.unref?.();
      }, this.stopGraceMs);
      job.forceTimer.unref?.();
    }
    return job.exited;
  }

  /**
   * A design job's processes are its group plus every descendant by parent
   * pid (D9), so a `setsid` child, such as a wildcard listener, ends with it.
   * The descendants are found before anything is signalled, while their
   * parents still link them to the job.
   */
  private async stopDesignProcesses(job: JobRecord, pid: number): Promise<void> {
    const strays = await (this.options.designStrays ?? defaultDesignStrays)(pid).catch(
      (): number[] => [],
    );
    signalGroup(pid, "SIGTERM");
    for (const stray of strays) signalPid(stray, "SIGTERM");
    job.forceTimer = setTimeout(() => {
      if (groupExists(pid)) signalGroup(pid, "SIGKILL");
      for (const stray of strays) signalPid(stray, "SIGKILL");
      const release = setTimeout(() => {
        job.child?.stdout?.destroy();
        job.child?.stderr?.destroy();
      }, 1_000);
      release.unref?.();
    }, this.stopGraceMs);
    job.forceTimer.unref?.();
  }

  /**
   * Polite, then forced, and only ever to processes carrying the job's marker.
   * The job ends only once its group is gone or a look finds none of them
   * left; otherwise it stays running and listed, and Stop can be tried again.
   */
  private async stopAdopted(job: JobRecord, group: number): Promise<boolean> {
    const left = groupExists(group)
      ? await this.endMarked(group, job.view.id).catch(() => undefined)
      : { remaining: 0 };
    if (!groupExists(group) || left?.remaining === 0) {
      this.finishAdopted(job);
      return true;
    }
    this.options.log?.(
      "An adopted background job could not be confirmed stopped; it stays listed.",
    );
    job.adoptedStop = undefined;
    // Not stopping any more: a later end of its own reads as one, and the output limit still applies.
    job.stopRequested = undefined;
    return false;
  }

  private finishAdopted(job: JobRecord): void {
    if (job.view.state !== "running") return;
    if (job.adoptedTimer) clearInterval(job.adoptedTimer);
    // A process that left the group can still hold the output open.
    job.adoptedOutput?.stdout.destroy();
    job.adoptedOutput?.stderr.destroy();
    if (job.log) {
      this.appendTail(job, job.decoder.end());
      job.log.end();
      job.log = undefined;
    }
    const reason = job.stopRequested;
    job.view.state = reason ? "stopped" : "exited";
    job.view.endedAt = this.now();
    delete job.view.ports;
    if (reason) job.view.endReason = reason;
    this.forgetOldFinished(job);
    this.writeRecord();
    this.notifyChange(job);
    job.settleExited?.();
  }

  private schedulePortScans(): void {
    if (this.portTimer || !this.listeningPorts || this.closed) return;
    this.portTimer = setInterval(() => void this.scanPorts(), this.portScanMs);
    this.portTimer.unref?.();
  }

  /**
   * Look up the ports each running job listens on: every few seconds for a
   * new job (a dev server takes a moment to bind), less often after its first
   * minute, and not at all once nothing runs.
   */
  async scanPorts(): Promise<void> {
    const lookUp = this.listeningPorts;
    if (!lookUp || this.portScanRunning) return;
    this.portScanRunning = true;
    try {
      const running = [...this.jobs.values()].filter((job) => job.view.state === "running");
      if (!running.length) {
        if (this.portTimer) clearInterval(this.portTimer);
        this.portTimer = undefined;
        return;
      }
      const now = this.now();
      const due = running.filter(
        (job) => (job.nextPortScanAt ?? 0) <= now && (job.adoptedGroup ?? job.child?.pid),
      );
      if (!due.length) return;
      for (const job of due) {
        job.nextPortScanAt =
          now + (now - job.view.startedAt < JOB_PORT_SETTLE_AGE_MS ? 0 : JOB_SETTLED_PORT_SCAN_MS);
      }
      // One look at the process table and one port lookup for every job due.
      const groups = await this.processGroups();
      const members = new Map(
        due.map((job) => [job, groups.get((job.adoptedGroup ?? job.child?.pid)!) ?? []]),
      );
      const byProcess = await lookUp([...new Set([...members.values()].flat())]);
      for (const job of due) {
        const found = (members.get(job) ?? []).flatMap((pid) => byProcess.get(pid) ?? []);
        const ports = [...new Set(found)]
          .filter((port) => !UNLISTED_PORTS.has(port))
          .sort((left, right) => left - right)
          .slice(0, MAX_BACKGROUND_JOB_PORTS);
        if (job.view.state !== "running") continue;
        const before = job.view.ports ?? [];
        if (ports.length === before.length && ports.every((port, index) => port === before[index]))
          continue;
        if (ports.length) job.view.ports = ports;
        else delete job.view.ports;
        this.notifyChange(job);
      }
    } catch (error) {
      this.options.log?.("Background job ports could not be read.", error);
    } finally {
      this.portScanRunning = false;
    }
  }

  private capture(job: JobRecord, chunk: Buffer): void {
    if (job.design) {
      this.captureDesign(job, chunk);
      return;
    }
    job.view.outputBytes += chunk.length;
    if (job.view.outputBytes > this.maxLogBytes) {
      if (!job.stopRequested) {
        this.append(
          job,
          `\n[Aiden stopped this job: its output passed ${Math.round(this.maxLogBytes / (1024 * 1024))} MB.]\n`,
        );
        void this.stopRecord(job, "output-limit");
      }
      return;
    }
    job.log?.write(chunk);
    this.appendTail(job, job.decoder.write(chunk));
  }

  /** A design job's log rotates instead of stopping the job: a dev server that logs every update must not die after hours. */
  private captureDesign(job: JobRecord, chunk: Buffer): void {
    const state = job.design!;
    const inCurrent = job.view.outputBytes - state.currentStart;
    if (job.log && inCurrent > 0 && inCurrent + chunk.length > this.designLogRotateBytes) {
      try {
        // The old stream keeps writing what it holds to the renamed file.
        fs.renameSync(job.logPath, state.rotatedPath);
        job.log.end();
        ({ log: job.log, logClosed: job.logClosed } = this.openLog(job.logPath));
        state.rotatedStart = state.currentStart;
        state.currentStart = job.view.outputBytes;
      } catch (error) {
        this.options.log?.("A design job log could not be rotated.", error);
      }
    }
    job.view.outputBytes += chunk.length;
    job.log?.write(chunk);
    this.appendTail(job, job.decoder.write(chunk));
  }

  private append(job: JobRecord, text: string): void {
    if (job.design) {
      this.captureDesign(job, Buffer.from(text, "utf8"));
      return;
    }
    job.log?.write(text);
    this.appendTail(job, text);
  }

  /** Chat jobs tell their chat's list; design jobs tell design mode. */
  private notifyChange(job: JobRecord): void {
    if (job.owner.kind === "design") this.options.onDesignChange?.(designView(job));
    else this.options.onChange?.(job.owner.chatId);
  }

  private appendTail(job: JobRecord, text: string): void {
    if (!text) return;
    const combined = job.tail + text;
    job.tail =
      combined.length > JOB_TAIL_CHARS * 2 ? tailText(combined, JOB_TAIL_CHARS).text : combined;
  }

  private finish(job: JobRecord, code: number | null, signal: NodeJS.Signals | null): void {
    if (job.view.state !== "running") return;
    if (job.forceTimer) clearTimeout(job.forceTimer);
    if (job.leftoverTimer) clearTimeout(job.leftoverTimer);
    // Anything still in the group after the shell left is ended with it.
    const pid = job.child?.pid;
    if (pid && groupExists(pid)) signalGroup(pid, "SIGKILL");
    this.appendTail(job, job.decoder.end());
    job.log?.end();
    job.log = undefined;
    job.child = undefined;
    const reason = job.stopRequested;
    const state: BackgroundJobState = reason ? "stopped" : code === 0 ? "exited" : "failed";
    job.view.state = state;
    job.view.endedAt = this.now();
    delete job.view.ports;
    job.view.exitCode = code;
    if (signal) job.view.signal = signal;
    if (reason) job.view.endReason = reason;
    this.forgetOldFinished(job);
    this.writeRecord();
    this.notifyChange(job);
    if (isDesign(job)) return;
    if ((!reason || reason === "output-limit") && !job.watched) {
      this.options.onEnded?.({ job: { ...job.view }, tail: job.tail });
    }
  }

  private forgetOldFinished(ended: JobRecord): void {
    const oldestFirst = (left: JobRecord, right: JobRecord) =>
      (left.view.endedAt ?? 0) - (right.view.endedAt ?? 0);
    if (isDesign(ended)) {
      const finished = [...this.jobs.values()]
        .filter((record) => isDesign(record) && record.view.state !== "running")
        .sort(oldestFirst);
      for (const job of finished.slice(
        0,
        Math.max(0, finished.length - MAX_FINISHED_DESIGN_JOBS),
      )) {
        this.jobs.delete(job.view.id);
        void this.removeLog(job);
        this.options.onDesignChange?.(designView(job));
      }
      return;
    }
    const chatId = ended.view.chatId;
    const byChat = new Map<string, JobRecord[]>();
    let total = 0;
    for (const job of [...this.jobs.values()]
      .filter((record) => record.view.state !== "running" && !isDesign(record))
      .sort(oldestFirst)) {
      const list = byChat.get(job.view.chatId) ?? [];
      list.push(job);
      byChat.set(job.view.chatId, list);
      total += 1;
    }
    const forget: JobRecord[] = [];
    const chatFinished = byChat.get(chatId) ?? [];
    while (chatFinished.length > MAX_FINISHED_JOBS_PER_CHAT) {
      forget.push(chatFinished.shift()!);
      total -= 1;
    }
    while (total > this.maxFinished) {
      // The chat with the most finished jobs gives up its oldest; ties go to the older job.
      let fullest: JobRecord[] | undefined;
      for (const list of byChat.values()) {
        if (
          list.length > 0 &&
          (!fullest ||
            list.length > fullest.length ||
            (list.length === fullest.length && oldestFirst(list[0], fullest[0]) < 0))
        ) {
          fullest = list;
        }
      }
      forget.push(fullest!.shift()!);
      total -= 1;
    }
    const otherChats = new Set<string>();
    for (const job of forget) {
      this.jobs.delete(job.view.id);
      void this.removeLog(job);
      if (job.view.chatId !== chatId) otherChats.add(job.view.chatId);
    }
    for (const other of otherChats) this.options.onChange?.(other);
  }

  /** The caller holds the shell behind a pipe until this write commits. */
  async recordCheckGroup(
    id: string,
    pid: number,
    workspaceId: string,
    chatId: string,
  ): Promise<() => Promise<void>> {
    const processStart = await this.processStartTime(pid);
    if (!processStart)
      throw new CheckInterruptedError(
        "Could not verify the check process. The command was not started.",
      );
    await this.confirmChatChecksStopped(chatId);
    const entry = { id, pid, processStart, check: { workspaceId, chatId } };
    this.checkGroups.set(id, entry);
    try {
      await this.writeRecord();
    } catch {
      this.checkGroups.delete(id);
      throw new CheckInterruptedError(
        "Could not save the check’s recovery record. The command was not started.",
      );
    }
    return () => this.releaseCheckGroup(entry);
  }

  async confirmChatChecksStopped(chatId: string): Promise<void> {
    for (const entry of this.checkGroups.values()) {
      if (entry.check?.chatId === chatId) await this.releaseCheckGroup(entry);
    }
  }

  private async releaseCheckGroup(entry: RunningRecordFile["jobs"][number]): Promise<void> {
    // SIGKILL is asynchronous and can be denied. Keep the durable record and
    // workspace guard until exit is observable, including zombie-only groups.
    await this.waitUntil(() => !groupExists(entry.pid), 250);
    if (await processGroupStillRuns(entry.pid)) {
      throw new CheckInterruptedError(
        "Could not confirm the workspace’s check stopped. Try again once its processes have ended.",
      );
    }
    this.checkGroups.delete(entry.id);
    // Exit is confirmed. A failed ledger update is logged by the write queue.
    // The previous on-disk entry is safe for crash recovery to inspect again.
    this.writeRecord();
    await this.recordWrite;
  }

  private writeRecord(): Promise<void> {
    const file: RunningRecordFile = {
      version: 1,
      jobs: [
        ...this.carriedOver,
        ...this.checkGroups.values(),
        ...[...this.jobs.values()]
          .filter((job) => job.view.state === "running" && job.view.pid)
          .map((job) => ({
            id: job.view.id,
            pid: job.view.pid!,
            ...(job.processStart ? { processStart: job.processStart } : {}),
            ...(isDesign(job) ? { design: true as const } : {}),
          })),
      ],
    };
    const target = path.join(this.options.logDir, RECORD_FILE);
    const write = this.recordWrite.then(async () => {
      await fsp.mkdir(this.options.logDir, { recursive: true, mode: 0o700 });
      const temporary = `${target}.${process.pid}.tmp`;
      await fsp.writeFile(temporary, JSON.stringify(file), { mode: 0o600 });
      await fsp.rename(temporary, target);
    });
    this.recordWrite = write.catch((error: unknown) =>
      this.options.log?.("The background job record could not be saved.", error),
    );
    return write;
  }
}

/** One status line for the model and the card: what ran and how it ended. */
export function describeJobEnd(job: BackgroundJobView): string {
  if (job.state === "running") return "still running";
  if (job.endReason === "output-limit") return "stopped: its output passed the size limit";
  if (job.endReason === "chat-settled") return "stopped after the chat went quiet";
  if (job.endReason) return "stopped";
  if (job.origin === "command") return "ended";
  if (job.signal) return `ended by signal ${job.signal}`;
  return `exited with code ${job.exitCode ?? "unknown"}`;
}

export function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${minutes % 60}m`;
}

/** Up to `length` bytes of a file from `position`; fewer at its end, none when it is gone. */
/** How many continuation bytes (10xxxxxx) a buffer starts with, at most 3: the tail of a character begun before it. */
function leadingContinuationBytes(bytes: Buffer): number {
  let count = 0;
  while (count < 3 && count < bytes.length && (bytes[count]! & 0xc0) === 0x80) count += 1;
  return count;
}

/** How many bytes at a buffer's end are an incomplete UTF-8 character (0–3). */
function incompleteTrailingBytes(bytes: Buffer): number {
  for (let back = 1; back <= Math.min(4, bytes.length); back += 1) {
    const byte = bytes[bytes.length - back]!;
    if ((byte & 0xc0) === 0x80) continue;
    const length = byte >= 0xf0 ? 4 : byte >= 0xe0 ? 3 : byte >= 0xc0 ? 2 : 1;
    return length > back ? back : 0;
  }
  return 0;
}

async function readAt(file: string, position: number, length: number): Promise<Buffer> {
  let handle: fsp.FileHandle | undefined;
  try {
    handle = await fsp.open(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
    const buffer = Buffer.alloc(length);
    let read = 0;
    while (read < length) {
      const { bytesRead } = await handle.read(buffer, read, length - read, position + read);
      if (bytesRead === 0) break;
      read += bytesRead;
    }
    return buffer.subarray(0, read);
  } catch {
    return Buffer.alloc(0);
  } finally {
    await handle?.close().catch(() => undefined);
  }
}
