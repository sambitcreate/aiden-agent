// Interactive, workspace-scoped terminal sessions. Processes are started only
// through a user's selected workspace and are owned by the renderer that
// created them; the renderer never supplies a shell command or working path.

import * as path from "path";
import * as fs from "fs/promises";
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { accessSync, constants as fsConstants } from "node:fs";
import { createRequire } from "module";
import { spawn, type IPty } from "node-pty";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import type { RendererDocumentOwner } from "./renderer-document-owner.js";
import { resolveNodePtySpawnHelperPaths } from "./terminal-spawn-helper.js";
import { agentCommandEnvironment } from "./agent-command-environment.js";
import { ManagedWorktreeProcessActiveError } from "./managed-worktree-cleanup-errors.js";
import { managedWorktreeSessionHasMembers } from "./managed-worktree-remover.js";
import {
  OpencodePtyDaemonError,
  type DaemonAttachment,
  type DaemonHandoffDescriptor,
  type DaemonProcessInfo,
  type OpencodePtyDaemonClient,
} from "./opencode-pty-daemon.js";
import { isTerminalReport } from "../../renderer/shared/terminal-reports.js";

const MAX_INPUT_CHARS = 64_000;
const MAX_BUFFER_CHARS = 200_000;
/** Pty chunks arriving within this window reach the renderer as one message. */
const OUTPUT_COALESCE_MS = 8;
/** Grace between SIGHUP and SIGKILL for a shell that ignores hangup. */
const PTY_KILL_GRACE_MS = 2_000;
/** Pending output that forces delivery without waiting for the window. */
const OUTPUT_COALESCE_MAX_CHARS = 64_000;
const MAX_SESSIONS_PER_WEB_CONTENTS = 8;
/** How often the foreground program of each open terminal is read. */
const FOREGROUND_POLL_MS = 1_000;
const MAX_COMMAND_NAME_CHARS = 64;
const FOREGROUND_GROUP_TIMEOUT_MS = 1_000;
/**
 * How long a close check watches a shell that holds its own terminal before it
 * decides. One `ps` reading is an instant: a loop of builtins can be between
 * steps, and a prompt being drawn can look busy.
 */
const FOREGROUND_CONFIRM_MS = 100;
/** Linux reports CPU time in clock ticks of 1/100 s (`USER_HZ`). */
const PROC_STAT_TICK_MS = 10;
const MIN_COLS = 20;
const MAX_COLS = 500;
const MIN_ROWS = 4;
const MAX_ROWS = 300;

export interface TerminalSessionInfo {
  id: string;
  workspaceId: string;
  cwd: string;
  /** The shell that actually launched this session (e.g. `/bin/zsh`). */
  resolvedShell: string;
  /**
   * True when the preferred shell was skipped and a fallback launched the
   * session. The renderer surfaces a one-time toast so the user knows their
   * `$SHELL` was unavailable.
   */
  preferredShellSkipped: boolean;
}

export interface TerminalSnapshot {
  buffer: string;
  sequence: number;
}

export interface TerminalAttachResult {
  session: TerminalSessionInfo;
  snapshot: TerminalSnapshot;
}

interface TerminalSession extends TerminalSessionInfo {
  pty?: IPty;
  pid: number;
  daemonPtyId?: number;
  attachmentId?: string;
  daemonAttachment?: DaemonAttachment;
  cols: number;
  rows: number;
  exited: Promise<void>;
  settleExit: () => void;
  ownerWebContentsId: number | null;
  ownerDocumentId: string | null;
  owner: RendererDocumentOwner | null;
  removeOwnerInvalidation: () => void;
  removeActivityListener?: () => void;
  /** Replay tail; may exceed MAX_BUFFER_CHARS until compaction. */
  buffer: string;
  sequence: number;
  historyWorkspaceId: string;
  /** Output already in `buffer` but not yet delivered to the renderer. */
  pendingOutput: string;
  outputTimer?: ReturnType<typeof setTimeout>;
  /** The foreground program last reported to the renderer. */
  foregroundCommand: string | null;
  /** The previous poll's reading; a program must hold across two polls to be reported. */
  foregroundCandidate: string | null;
  /** Someone has typed or pasted here. The terminal's answers to the shell's own queries do not count. */
  typed: boolean;
}

export interface TerminalServiceOptions {
  /** Optional opencode-pty daemon client for persistent workspace terminals. */
  daemon?: OpencodePtyDaemonClient;
  /** Diagnostic callback invoked if opencode-pty fails to start and falls back to node-pty. */
  onDaemonFallback?: (error: unknown) => void;
  prepareSpawnHelper?: () => Promise<void>;
  spawnPty?: typeof spawn;
  /**
   * Ordered shell candidates. The first that exists and is executable wins.
   * Exposed for tests; production resolves `$SHELL` then platform defaults.
   */
  shellCandidates?: () => string[];
  /** Test seam for candidate executability checks. */
  shellIsExecutable?: (filePath: string) => boolean;
  /**
   * Returns the `spawn-helper` paths node-pty will use. Exposed for tests so
   * the chmod/verify path can be exercised without touching node_modules.
   */
  spawnHelperPaths?: () => Promise<string[]>;
  /**
   * Optional persisted-history store. When present, prior output is restored on
   * open and new output is debounced-to-disk so a terminal survives close and
   * app restart. Defaults to none (in-memory only) for tests and legacy paths.
   */
  historyStore?: TerminalHistoryStoreLike;
  /** POSIX session liveness seam for deletion tests. */
  sessionHasMembers?: (sessionId: number) => Promise<boolean>;
  /** Test seam for process-group signaling. */
  signalProcess?: (pid: number, signal: NodeJS.Signals) => void;
  /** How long a hung-up shell has to exit before SIGKILL. Test seam. */
  killGraceMs?: number;
  /** Foreground polling interval. Test seam. */
  foregroundPollMs?: number;
  /** Who holds the shell's terminal and what the shell is doing, or null when unknown. */
  readForegroundState?: (shellPid: number) => Promise<ForegroundState | null>;
}

/**
 * The history-store surface `TerminalService` depends on. The real
 * implementation lives in `terminal-history.ts`; this structural interface keeps
 * the service testable without the filesystem and without a circular import.
 */
export interface TerminalHistoryStoreLike {
  read(workspaceId: string): Promise<string>;
  append(workspaceId: string, data: string): void;
  flush(workspaceId: string): Promise<void>;
  flushAll?(): Promise<void>;
  /**
   * Drop every workspace's scrollback, pending writes included. Used by
   * Settings → Storage, which reports the space as freed; a debounced write
   * from state that was never invalidated would silently bring it back.
   */
  clearAll?(): Promise<void>;
}

function commandBaseName(value: string): string {
  // Linux reports argv[0], which can be a path; login shells carry a leading dash.
  return path.basename(value.trim()).replace(/^-/u, "");
}

/** The foreground program's name, or null when that program is the shell itself. */
export function foregroundCommandName(processTitle: unknown, shell: string): string | null {
  if (typeof processTitle !== "string") return null;
  const name = commandBaseName(processTitle);
  if (name.length === 0 || name === commandBaseName(shell)) return null;
  return name.slice(0, MAX_COMMAND_NAME_CHARS);
}

export interface ForegroundState {
  /** The process group holding the shell's terminal. */
  group: number;
  /** The shell is on a CPU or in an uninterruptible (disk) wait, so it is not waiting at its prompt. */
  running: boolean;
  /**
   * Live processes other than the shell in the shell's own process group, as a
   * `$(...)` subshell and anything it started are, even once init adopts them.
   * The shell leads its session, so nothing else can join that group, and
   * background jobs have groups of their own and do not count.
   */
  children: number;
  /** The shell's accumulated CPU time in milliseconds, or null when unknown. */
  cpuMs: number | null;
}

/** `ps` CPU time: `[[dd-]hh:]mm:ss[.cc]`. macOS counts hundredths; Linux whole seconds. */
function parseCpuTime(value: string): number | null {
  const match = /^(?:(\d+)-)?(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)$/u.exec(value);
  if (!match) return null;
  const [, days = "0", hours = "0", minutes, seconds] = match;
  const wholeMinutes = (Number(days) * 24 + Number(hours)) * 60 + Number(minutes);
  return Math.round((wholeMinutes * 60 + Number(seconds)) * 1000);
}

/**
 * Reads `ps -A -o pid= -o pgid= -o tpgid= -o stat= -o time=` for one
 * shell. Sandboxed kernels such as gVisor report group 0, which reads as unknown.
 */
export function parseForegroundState(output: string, shellPid: number): ForegroundState | null {
  let shell: { group: number; stat: string; time: string } | undefined;
  let children = 0;
  for (const line of output.split("\n")) {
    const [pid, pgid, tpgid, stat = "", time = ""] = line.trim().split(/\s+/u);
    const id = Number.parseInt(pid ?? "", 10);
    if (id === shellPid) {
      shell = { group: Number.parseInt(tpgid ?? "", 10), stat, time };
    } else if (Number.parseInt(pgid ?? "", 10) === shellPid && !stat.startsWith("Z")) {
      children += 1;
    }
  }
  if (!shell || !(shell.group > 0)) return null;
  return {
    group: shell.group,
    // R is on a CPU; U (macOS) and D (Linux) wait on a disk. An idle prompt sleeps (S or I).
    running: /^[RUD]/u.test(shell.stat),
    children,
    cpuMs: parseCpuTime(shell.time),
  };
}

/** A process's user plus system CPU time from Linux `/proc/<pid>/stat`, in milliseconds. */
export function parseProcStatCpuMs(stat: string): number | null {
  // The name is in parentheses and may hold spaces or parentheses itself.
  const close = stat.lastIndexOf(")");
  if (close < 0) return null;
  // After the name: state, ppid, … with utime and stime at the 12th and 13th.
  const fields = stat
    .slice(close + 1)
    .trim()
    .split(/\s+/u);
  const ticks = Number(fields[11]) + Number(fields[12]);
  return Number.isFinite(ticks) ? ticks * PROC_STAT_TICK_MS : null;
}

/** What `readForegroundState` reads from the system. */
export interface ForegroundStateIo {
  platform: NodeJS.Platform;
  /** The `ps` table described at `parseForegroundState`, or null when ps failed. */
  ps: () => Promise<string | null>;
  /** Linux `/proc/<pid>/stat`; rejects with the read's errno. */
  procStat: (pid: number) => Promise<string>;
}

const systemForegroundStateIo: ForegroundStateIo = {
  platform: process.platform,
  ps: () =>
    new Promise((resolve) => {
      execFile(
        "ps",
        // Separate -o flags: a comma list with `=` headers is not portable to BSD ps.
        ["-A", "-o", "pid=", "-o", "pgid=", "-o", "tpgid=", "-o", "stat=", "-o", "time="],
        { timeout: FOREGROUND_GROUP_TIMEOUT_MS, maxBuffer: 8 * 1024 * 1024 },
        (error, stdout) => resolve(error ? null : stdout),
      );
    }),
  procStat: (pid) => fs.readFile(`/proc/${pid}/stat`, "utf8"),
};

/** Errors that mean the process itself is gone, not that its file is unreadable. */
const PROCESS_GONE_CODES = new Set(["ENOENT", "ESRCH"]);

export async function readForegroundState(
  shellPid: number,
  io: ForegroundStateIo = systemForegroundStateIo,
): Promise<ForegroundState | null> {
  const output = await io.ps();
  const state = output === null ? null : parseForegroundState(output, shellPid);
  if (!state || io.platform !== "linux") return state;
  // Linux ps counts whole seconds, too coarse for the confirm wait.
  try {
    return { ...state, cpuMs: parseProcStatCpuMs(await io.procStat(shellPid)) };
  } catch (error) {
    // The shell exited after ps ran, so that reading is stale.
    if (PROCESS_GONE_CODES.has((error as NodeJS.ErrnoException).code ?? "")) return null;
    return { ...state, cpuMs: null };
  }
}

function terminalId(): string {
  return `term-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

function daemonSessionId(instanceId: string, daemonPtyId: number): string {
  return `pty-${instanceId}:${daemonPtyId}`;
}

export function parseDaemonSessionId(
  id: string,
): { readonly instanceId: string; readonly daemonPtyId: number } | undefined {
  if (!id.startsWith("pty-")) return undefined;
  const body = id.slice("pty-".length);
  const sep = body.lastIndexOf(":");
  if (sep <= 0) return undefined;
  const instanceId = body.slice(0, sep);
  const ptyPart = body.slice(sep + 1);
  if (!/^[1-9]\d*$/u.test(ptyPart)) return undefined;
  const daemonPtyId = Number(ptyPart);
  return Number.isSafeInteger(daemonPtyId) && daemonPtyId >= 1
    ? { instanceId, daemonPtyId }
    : undefined;
}

const MAX_SCROLLBACK_OVERLAP_CHARS = 4_096;

/**
 * Merge persisted workspace scrollback ahead of a daemon VT checkpoint without
 * erasing scrollback (`CSI 3 J`) or duplicating overlapping boundary text.
 */
export function mergeRestoredScrollback(restoredHistory: string, checkpointText: string): string {
  if (!restoredHistory) return checkpointText;
  if (!checkpointText) return restoredHistory;
  const sanitizedCheckpoint = checkpointText.split("\x1b[3J").join("");
  if (!sanitizedCheckpoint) return restoredHistory;
  if (sanitizedCheckpoint.includes(restoredHistory)) return sanitizedCheckpoint;
  if (restoredHistory.endsWith(sanitizedCheckpoint)) return restoredHistory;

  const maxOverlap = Math.min(
    restoredHistory.length,
    sanitizedCheckpoint.length,
    MAX_SCROLLBACK_OVERLAP_CHARS,
  );
  let overlap = 0;
  for (let len = maxOverlap; len > 0; len -= 1) {
    if (restoredHistory.endsWith(sanitizedCheckpoint.slice(0, len))) {
      overlap = len;
      break;
    }
  }
  const merged = `${restoredHistory.slice(0, restoredHistory.length - overlap)}${sanitizedCheckpoint}`;
  return merged.length > MAX_BUFFER_CHARS ? merged.slice(-MAX_BUFFER_CHARS) : merged;
}

function isDaemonFallbackError(error: unknown): boolean {
  return (
    error instanceof OpencodePtyDaemonError &&
    (error.kind === "binary" ||
      error.kind === "spawn" ||
      error.kind === "protocol" ||
      error.kind === "connect")
  );
}

function clamp(value: unknown, min: number, max: number, fallback: number): number {
  const numeric = typeof value === "number" ? value : Number(value);
  return Number.isFinite(numeric) ? Math.min(max, Math.max(min, Math.round(numeric))) : fallback;
}

/**
 * Ordered candidate shells. `$SHELL` is honored first when it is absolute
 * (Terminal.app and friends set it to the user's default), then the macOS
 * default (`/bin/zsh`), then the POSIX fallbacks. The spawn-helper execs the
 * shell via `execvp`, so every candidate must be verified executable before
 * being handed to node-pty: a stale `$SHELL` pointing at a removed Homebrew
 * install would otherwise surface as an opaque `posix_spawnp failed.`.
 */
export function defaultShellCandidates(
  platform: NodeJS.Platform = process.platform,
  environment: NodeJS.ProcessEnv = process.env,
): string[] {
  const candidates: string[] = [];
  const shell = environment.SHELL;
  if (shell && path.isAbsolute(shell)) candidates.push(shell);
  if (platform === "darwin") candidates.push("/bin/zsh", "/bin/bash", "/bin/sh");
  else candidates.push("/bin/bash", "/bin/sh", "/bin/zsh");
  // De-duplicate while preserving order (e.g. SHELL=/bin/bash).
  return [...new Set(candidates)];
}

function isExecutable(filePath: string): boolean {
  try {
    accessSync(filePath, fsConstants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * Whether a shell spawn failure is worth retrying against the next candidate.
 * Walks the error + `cause` chain collecting messages (a wrapping layer like
 * node-pty often buries the real string on `cause`) and matches the substrings
 * that mean "this shell is missing or not launchable": `posix_spawnp failed`,
 * `ENOENT`, `not found`, `file not found`, `no such file`. Genuine errors
 * (e.g. `EINVAL`, out of fds) are NOT retryable and must surface immediately.
 *
 * Ported from t3code's `isRetryableShellSpawnError` (Manager.ts:567).
 */
function isRetryableShellSpawnError(error: unknown): boolean {
  const queue: unknown[] = [error];
  const seen = new Set<unknown>();
  const messages: string[] = [];
  while (queue.length > 0) {
    const current = queue.shift();
    if (!current || seen.has(current)) continue;
    seen.add(current);
    if (typeof current === "string") {
      messages.push(current);
    } else if (current instanceof Error) {
      messages.push(current.message);
      const cause = (current as { cause?: unknown }).cause;
      if (cause) queue.push(cause);
    } else if (typeof current === "object" && current !== null) {
      const value = current as { message?: unknown; cause?: unknown };
      if (typeof value.message === "string") messages.push(value.message);
      if (value.cause) queue.push(value.cause);
    }
  }
  const message = messages.join(" ").toLowerCase();
  return (
    message.includes("posix_spawnp failed") ||
    message.includes("enoent") ||
    message.includes("not found") ||
    message.includes("file not found") ||
    message.includes("no such file")
  );
}

interface ShellSpawnOptions {
  cwd: string;
  env: Record<string, string>;
  cols?: number;
  rows?: number;
  name?: string;
}

/**
 * Try each shell candidate in order, retrying the next on a retryable spawn
 * failure (missing binary, `posix_spawnp failed`). Returns the launched pty and
 * the shell that won. A non-retryable error rethrows immediately so it isn't
 * masked by the fallback chain. If every candidate fails to launch, throws a
 * descriptive error listing every attempted shell and the last cause.
 *
 * Ported from t3code's `trySpawn` (Manager.ts:1830).
 */
function trySpawnShell(
  candidates: string[],
  spawnPty: typeof spawn,
  options: ShellSpawnOptions,
): { pty: IPty; shell: string; preferredShellSkipped: boolean } {
  let lastError: unknown = null;
  for (let index = 0; index < candidates.length; index += 1) {
    const shell = candidates[index];
    if (!shell) continue;
    try {
      const pty = spawnPty(shell, [], {
        name: options.name ?? "xterm-256color",
        cols: options.cols ?? 120,
        rows: options.rows ?? 30,
        cwd: options.cwd,
        env: options.env,
      });
      return { pty, shell, preferredShellSkipped: index > 0 };
    } catch (error) {
      lastError = error;
      if (!isRetryableShellSpawnError(error)) throw error;
      // Retryable: try the next candidate.
    }
  }
  const attempted = candidates
    .filter(Boolean)
    .map((shell) => JSON.stringify(shell))
    .join(", ");
  const causeMessage =
    lastError instanceof Error
      ? lastError.message
      : typeof lastError === "string"
        ? lastError
        : "unknown error";
  throw new Error(
    `Could not launch any shell (tried ${attempted}). Last failure: ${causeMessage}. Set $SHELL to an installed executable shell.`,
  );
}

/**
 * Keeps each session's input in the order it arrived. Every write is checked
 * (workspace access, a managed worktree) before it reaches the shell, and
 * those checks wait on disk, so one keystroke's check can finish before the
 * one typed just ahead of it. A write takes its place here first and is
 * written only once every earlier write of the session was written or refused.
 */
export class TerminalInputOrder {
  private readonly tails = new Map<string, Promise<void>>();

  /** `previous` settles once every earlier write of the session has; call `done` once this one has. */
  enter(sessionId: string): { previous: Promise<void>; done: () => void } {
    const previous = this.tails.get(sessionId) ?? Promise.resolve();
    let done = () => {};
    const settled = new Promise<void>((resolve) => {
      done = () => resolve();
    });
    const tail = previous.then(() => settled);
    this.tails.set(sessionId, tail);
    void tail.then(() => {
      if (this.tails.get(sessionId) === tail) this.tails.delete(sessionId);
    });
    return { previous, done };
  }

  /** Settles once every write of the session that has entered so far has. */
  settled(sessionId: string): Promise<void> {
    return this.tails.get(sessionId) ?? Promise.resolve();
  }
}

const noop = (): void => {};

export class TerminalService {
  private outputObserver?: (workspaceId: string, data: string) => void;
  /**
   * The order of each session's writes. `terminal:write` takes its place here
   * when the IPC arrives, before its access check, so a close check can wait
   * for every keystroke sent ahead of it.
   */
  readonly input = new TerminalInputOrder();

  setOutputObserver(observer: (workspaceId: string, data: string) => void): void {
    this.outputObserver = observer;
  }
  private readonly sessions = new Map<string, TerminalSession>();
  private readonly pendingWorkspaceExits = new Map<string, Set<Promise<void>>>();
  private readonly workspaceSessionIds = new Map<string, Set<number>>();
  private readonly unverifiableWorkspaces = new Set<string>();
  private readonly webContentsEpochs = new Map<number, number>();
  private spawnHelperReady: Promise<void> | undefined;
  private historyStore: TerminalHistoryStoreLike | undefined;
  private daemon: OpencodePtyDaemonClient | undefined;
  private onDaemonFallback: ((error: unknown) => void) | undefined;
  private readonly fallbackDaemonInstanceId = randomUUID();
  private foregroundTimer: ReturnType<typeof setInterval> | undefined;

  constructor(private readonly options: TerminalServiceOptions = {}) {
    this.historyStore = options.historyStore;
    this.daemon = options.daemon;
    this.onDaemonFallback = options.onDaemonFallback;
  }

  /** Install the opencode-pty daemon client for persistent terminals. */
  installDaemon(daemon: OpencodePtyDaemonClient, onFallback?: (error: unknown) => void): void {
    this.daemon = daemon;
    this.onDaemonFallback = onFallback;
  }

  /** Attempt to adopt a handed-off opencode-pty daemon on startup. */
  async adoptHandoff(): Promise<boolean> {
    if (!this.daemon) return false;
    return await this.daemon.adoptHandoffIfPresent();
  }

  /** Install the production history store before any renderer can open a terminal. */
  installHistoryStore(historyStore: TerminalHistoryStoreLike): void {
    if (this.historyStore) throw new Error("Terminal history is already initialized.");
    if (this.sessions.size > 0) {
      throw new Error("Terminal history must be initialized before opening a terminal.");
    }
    this.historyStore = historyStore;
  }

  /** Settle every pending history write before application shutdown. */
  async flushHistory(): Promise<void> {
    if (!this.historyStore) return;
    if (this.historyStore.flushAll) {
      await this.historyStore.flushAll();
      return;
    }
    const workspaceIds = new Set(
      [...this.sessions.values()].map((session) => session.historyWorkspaceId),
    );
    await Promise.all(
      [...workspaceIds].map((workspaceId) => this.historyStore!.flush(workspaceId)),
    );
  }

  /**
   * Erase all terminal scrollback through the installed store, so its pending
   * writes and in-memory history are invalidated with the files. Returns false
   * when no store is installed (nothing has opened a terminal yet), in which
   * case the caller may remove files directly.
   */
  async clearAllHistory(): Promise<boolean> {
    if (!this.historyStore?.clearAll) return false;
    await this.historyStore.clearAll();
    return true;
  }

  async create(
    workspaceId: string,
    cwd: string,
    owner: RendererDocumentOwner,
    admissionSignal?: AbortSignal,
    revalidateAccess?: () => Promise<void>,
  ): Promise<TerminalSessionInfo> {
    const ownerEpoch = this.webContentsEpochs.get(owner.id) ?? 0;
    const ownerInvalidated = () =>
      admissionSignal?.aborted ||
      owner.isDestroyed() ||
      (this.webContentsEpochs.get(owner.id) ?? 0) !== ownerEpoch;
    const useDaemon = Boolean(this.daemon);
    if (!useDaemon) {
      await this.ensureSpawnHelperExecutable();
    }
    if (ownerInvalidated()) {
      throw new Error("The workspace changed before the terminal could start.");
    }
    // Finish disk I/O before launching a shell: output and exit can arrive as
    // soon as spawn returns. Revalidate access after this asynchronous work.
    const restoredHistory = await this.historyStore?.read(workspaceId);
    if (ownerInvalidated()) {
      throw new Error("The workspace changed before the terminal could start.");
    }
    await revalidateAccess?.();
    if (ownerInvalidated()) {
      throw new Error("The workspace changed before the terminal could start.");
    }
    const sessionsForOwner = [...this.sessions.values()].filter(
      (session) =>
        session.ownerWebContentsId === owner.id && session.ownerDocumentId === owner.documentId,
    );
    if (sessionsForOwner.length >= MAX_SESSIONS_PER_WEB_CONTENTS) {
      throw new Error(
        `A maximum of ${MAX_SESSIONS_PER_WEB_CONTENTS} terminal sessions can be open at once.`,
      );
    }
    const candidates = (this.options.shellCandidates ?? defaultShellCandidates)();
    // Verify each candidate exists+is executable before spawning, so the retry
    // loop below only fights launch failures (not obvious "no such file" ones).
    const shellIsExecutable = this.options.shellIsExecutable ?? isExecutable;
    const executableCandidates = candidates.filter(shellIsExecutable);
    if (executableCandidates.length === 0) {
      throw new Error(
        `No executable shell found on this system (checked ${candidates
          .map((candidate) => JSON.stringify(candidate))
          .join(", ")}). Set $SHELL to an installed executable shell.`,
      );
    }

    if (useDaemon && this.daemon) {
      try {
        return await this.createDaemonSession({
          daemon: this.daemon,
          workspaceId,
          cwd,
          owner,
          executableCandidates,
          restoredHistory: restoredHistory ?? "",
          ownerInvalidated,
        });
      } catch (error) {
        if (!isDaemonFallbackError(error)) throw error;
        this.onDaemonFallback?.(error);
        await this.ensureSpawnHelperExecutable();
        if (ownerInvalidated()) {
          throw new Error("The workspace changed before the terminal could start.");
        }
      }
    }

    const id = terminalId();
    const {
      pty,
      shell: resolvedShell,
      preferredShellSkipped,
    } = trySpawnShell(executableCandidates, this.options.spawnPty ?? spawn, {
      cwd,
      env: { ...agentCommandEnvironment(), TERM: "xterm-256color" } as Record<string, string>,
    });
    if (!Number.isSafeInteger(pty.pid) || pty.pid <= 0) {
      // There is no session identity to audit, and node-pty's kill() also
      // signals its reported PID. With 0, either signal would hit our own
      // process group. Keep a hard removal hold; a retry has no new proof.
      this.unverifiableWorkspaces.add(workspaceId);
      this.terminatePty(pty);
      throw new Error("The terminal process identity could not be verified.");
    }
    this.recordWorkspaceSessionPid(workspaceId, pty.pid);
    const invalidatedAtSpawnBoundary = ownerInvalidated();
    let settleExit!: () => void;
    const exited = new Promise<void>((resolve) => {
      settleExit = resolve;
    });
    const session: TerminalSession = {
      id,
      workspaceId,
      cwd,
      resolvedShell,
      preferredShellSkipped,
      pty,
      pid: pty.pid,
      cols: 120,
      rows: 30,
      exited,
      settleExit,
      ownerWebContentsId: owner.id,
      ownerDocumentId: owner.documentId,
      owner,
      removeOwnerInvalidation: noop,
      buffer: restoredHistory ?? "",
      sequence: restoredHistory ? 1 : 0,
      historyWorkspaceId: workspaceId,
      pendingOutput: "",
      foregroundCommand: null,
      foregroundCandidate: null,
      typed: false,
    };
    this.sessions.set(id, session);
    this.syncForegroundPolling(false);
    // Observe exit before any owner callback can synchronously terminate the
    // session. A retained pending exit must always have a way to settle.
    pty.onExit(({ exitCode, signal }) => {
      this.handleSessionExit(id, session, exitCode, signal);
    });
    pty.onData((data) => {
      this.handleSessionOutput(id, session, data);
    });

    let invalidatedDuringSubscription = false;
    const removeOwnerInvalidation = owner.onInvalidated(() => {
      invalidatedDuringSubscription = true;
      const current = this.sessions.get(id);
      if (current === session) this.terminate(id, session);
    });
    session.removeOwnerInvalidation = removeOwnerInvalidation;
    session.removeActivityListener = owner.onActivityChanged?.(() => {
      this.syncForegroundPolling(true);
    });
    if (invalidatedDuringSubscription || ownerInvalidated()) {
      if (this.sessions.get(id) === session) this.terminate(id, session);
      removeOwnerInvalidation();
      session.removeActivityListener?.();
      session.removeActivityListener = undefined;
      throw new Error(
        invalidatedAtSpawnBoundary
          ? "The workspace changed before the terminal could start."
          : "The renderer document changed before the terminal could start.",
      );
    }
    // A shell can exit while the owner subscription is being installed.
    if (this.sessions.get(id) !== session) {
      removeOwnerInvalidation();
      session.removeActivityListener?.();
      session.removeActivityListener = undefined;
    }

    reportAnalyticsEvent("terminal_opened", {});
    return { id, workspaceId, cwd, resolvedShell, preferredShellSkipped };
  }

  private recordWorkspaceSessionPid(workspaceId: string, pid: number): void {
    let sessionIds = this.workspaceSessionIds.get(workspaceId);
    if (!sessionIds) {
      sessionIds = new Set();
      this.workspaceSessionIds.set(workspaceId, sessionIds);
    }
    // forkpty makes its shell the POSIX session leader. Job-control background
    // groups retain that session ID even when the shell and PTY have exited.
    sessionIds.add(pid);
  }

  private handleSessionOutput(id: string, session: TerminalSession, data: string): void {
    const current = this.sessions.get(id);
    if (current !== session || !data) return;
    // Appending is amortized O(1); the tail is trimmed only once it doubles.
    current.buffer += data;
    if (current.buffer.length > MAX_BUFFER_CHARS * 2) {
      current.buffer = current.buffer.slice(-MAX_BUFFER_CHARS);
    }
    // Persist new output (the store sanitizes and debounces the disk write).
    this.historyStore?.append(current.historyWorkspaceId, data);
    try {
      this.outputObserver?.(current.workspaceId, data);
    } catch {
      /* Browser suggestions cannot interrupt terminal output. */
    }
    if (!current.owner) return;
    current.pendingOutput += data;
    if (current.pendingOutput.length >= OUTPUT_COALESCE_MAX_CHARS) {
      this.flushOutput(id, current);
    } else if (!current.outputTimer) {
      current.outputTimer = setTimeout(() => {
        current.outputTimer = undefined;
        if (this.sessions.get(id) === current) this.flushOutput(id, current);
      }, OUTPUT_COALESCE_MS);
      current.outputTimer.unref?.();
    }
  }

  private handleSessionExit(
    id: string,
    session: TerminalSession,
    exitCode: number | null,
    signal: number | string | null | undefined,
  ): void {
    session.settleExit();
    this.forgetEmptySession(session.workspaceId, session.pid);
    const current = this.sessions.get(id);
    if (current !== session) return;
    // Deliver the final output before the exit notification.
    this.flushOutput(id, current);
    this.sessions.delete(id);
    current.daemonAttachment?.detach();
    current.daemonAttachment = undefined;
    current.removeOwnerInvalidation();
    current.removeActivityListener?.();
    current.removeActivityListener = undefined;
    this.syncForegroundPolling(false);
    // Flush the final chunk before the session goes away.
    void this.historyStore?.flush(session.historyWorkspaceId);
    try {
      current.owner?.send("terminal:exit", { sessionId: id, exitCode, signal });
    } catch {
      // The exact renderer document already disappeared.
    }
  }

  private async createDaemonSession(params: {
    daemon: OpencodePtyDaemonClient;
    workspaceId: string;
    cwd: string;
    owner: RendererDocumentOwner;
    executableCandidates: string[];
    restoredHistory: string;
    ownerInvalidated: () => boolean;
  }): Promise<TerminalSessionInfo> {
    const {
      daemon,
      workspaceId,
      cwd,
      owner,
      executableCandidates,
      restoredHistory,
      ownerInvalidated,
    } = params;
    const env = {
      ...agentCommandEnvironment(),
      TERM: "xterm-256color",
    } as Record<string, string>;
    let created: DaemonProcessInfo | undefined;
    let resolvedShell = "";
    let preferredShellSkipped = false;
    let lastError: unknown = null;

    for (let index = 0; index < executableCandidates.length; index += 1) {
      const shell = executableCandidates[index];
      if (!shell) continue;
      try {
        created = await daemon.createPty({
          program: shell,
          args: [],
          cwd,
          env,
          groupId: workspaceId,
          title: path.basename(cwd) || "terminal",
          cols: 120,
          rows: 30,
        });
        resolvedShell = shell;
        preferredShellSkipped = index > 0;
        break;
      } catch (error) {
        lastError = error;
        if (isDaemonFallbackError(error)) throw error;
        if (!isRetryableShellSpawnError(error)) throw error;
      }
    }
    if (!created) {
      const attempted = executableCandidates.map((s) => JSON.stringify(s)).join(", ");
      const causeMessage =
        lastError instanceof Error ? lastError.message : String(lastError ?? "unknown error");
      throw new Error(
        `Could not launch any shell (tried ${attempted}). Last failure: ${causeMessage}. Set $SHELL to an installed executable shell.`,
      );
    }

    const pid = created.pid;
    if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 0) {
      this.unverifiableWorkspaces.add(workspaceId);
      await daemon.terminate(created.id).catch(noop);
      throw new Error("The terminal process identity could not be verified.");
    }
    this.recordWorkspaceSessionPid(workspaceId, pid);

    if (ownerInvalidated()) {
      await daemon.terminate(created.id).catch(noop);
      throw new Error("The workspace changed before the terminal could start.");
    }

    const id = daemonSessionId(this.resolveDaemonInstanceId(daemon), created.id);
    const attachmentId = randomUUID();
    let settleExit!: () => void;
    const exited = new Promise<void>((resolve) => {
      settleExit = resolve;
    });
    const session: TerminalSession = {
      id,
      workspaceId,
      cwd,
      resolvedShell,
      preferredShellSkipped,
      pid,
      daemonPtyId: created.id,
      attachmentId,
      cols: created.pty?.cols ?? 120,
      rows: created.pty?.rows ?? 30,
      exited,
      settleExit,
      ownerWebContentsId: owner.id,
      ownerDocumentId: owner.documentId,
      owner,
      removeOwnerInvalidation: noop,
      buffer: restoredHistory,
      sequence: restoredHistory ? 1 : 0,
      historyWorkspaceId: workspaceId,
      pendingOutput: "",
      foregroundCommand: foregroundCommandName(created.pty?.foreground_process, resolvedShell),
      foregroundCandidate: null,
      typed: false,
    };
    this.sessions.set(id, session);

    await this.bindDaemonSubscription(daemon, id, session, 0, owner);
    reportAnalyticsEvent("terminal_opened", {});
    return { id, workspaceId, cwd, resolvedShell, preferredShellSkipped };
  }

  private resolveDaemonInstanceId(daemon: OpencodePtyDaemonClient): string {
    return daemon.getInstanceId() || this.fallbackDaemonInstanceId;
  }

  private async bindDaemonSubscription(
    daemon: OpencodePtyDaemonClient,
    id: string,
    session: TerminalSession,
    cursor: number,
    owner: RendererDocumentOwner,
  ): Promise<DaemonAttachment> {
    const attachmentId = randomUUID();
    session.attachmentId = attachmentId;
    const attachment = await daemon.subscribe(session.daemonPtyId!, {
      cursor,
      attachmentId,
      role: "controller",
      takeover: true,
      onEvent: (event) => {
        if (event.type === "output") {
          this.handleSessionOutput(id, session, event.data.toString("utf8"));
        } else if (event.type === "foreground_process_changed") {
          const command = foregroundCommandName(event.process, session.resolvedShell);
          if (command !== session.foregroundCommand) {
            session.foregroundCommand = command;
            try {
              session.owner?.send("terminal:activity", {
                sessionId: id,
                command,
              });
            } catch {
              // The exact renderer document already disappeared.
            }
          }
        } else if (event.type === "resized") {
          session.cols = event.cols;
          session.rows = event.rows;
        } else if (event.type === "exited") {
          this.handleSessionExit(id, session, event.exitCode, event.signal);
        }
      },
      onEnd: () => {
        if (session.daemonAttachment === attachment) {
          session.daemonAttachment = undefined;
        }
      },
    });

    if (owner.isDestroyed()) {
      attachment.detach();
      if (this.sessions.get(id) === session) {
        this.detachSession(id, session);
      }
      throw new Error("The renderer document is no longer active.");
    }

    session.daemonAttachment = attachment;
    session.owner = owner;
    session.ownerWebContentsId = owner.id;
    session.ownerDocumentId = owner.documentId;
    session.removeOwnerInvalidation();
    session.removeActivityListener?.();
    session.removeActivityListener = undefined;

    // Daemon PTYs outlive renderer documents: invalidation detaches the
    // subscription instead of terminating the shell.
    session.removeOwnerInvalidation = owner.onInvalidated(() => {
      if (this.sessions.get(id) === session) {
        this.detachSession(id, session);
      }
    });

    // Forward any bytes emitted between createPty/snapshot and subscribe
    // strictly before activating live output streaming so ordering is exact.
    const replayText = attachment.replay.data.toString("utf8");
    if (replayText) {
      this.handleSessionOutput(id, session, replayText);
    }
    attachment.activate();
    return attachment;
  }

  /** List surviving daemon PTYs tagged with `group_id = workspaceId`. */
  async listForWorkspace(workspaceId: string): Promise<TerminalSessionInfo[]> {
    if (!this.daemon) return [];
    const processes = await this.daemon.listPtys(workspaceId);
    const instanceId = this.resolveDaemonInstanceId(this.daemon);
    const result: TerminalSessionInfo[] = [];
    for (const proc of processes) {
      if (proc.lifecycle.status !== "running") continue;
      if (typeof proc.pid === "number" && Number.isSafeInteger(proc.pid) && proc.pid > 0) {
        this.recordWorkspaceSessionPid(workspaceId, proc.pid);
      }
      result.push({
        id: daemonSessionId(instanceId, proc.id),
        workspaceId: proc.group_id,
        cwd: proc.cwd,
        resolvedShell: proc.command[0] ?? "",
        preferredShellSkipped: false,
      });
    }
    return result;
  }

  /**
   * Reattach a renderer owner to a surviving daemon PTY using persisted
   * workspace scrollback merged ahead of its authoritative `libghostty-vt`
   * checkpoint and a replay-to-live `subscribe` stream.
   */
  async attach(
    id: string,
    workspaceId: string,
    owner: RendererDocumentOwner,
  ): Promise<TerminalAttachResult> {
    if (!this.daemon) {
      throw new Error("Persistent terminal daemon is unavailable.");
    }
    const parsed = parseDaemonSessionId(id);
    if (!parsed) {
      throw new Error("Terminal session is unavailable.");
    }
    const proc = await this.daemon.getPty(parsed.daemonPtyId);
    if (
      !proc ||
      proc.group_id !== workspaceId ||
      proc.lifecycle.status !== "running" ||
      this.resolveDaemonInstanceId(this.daemon) !== parsed.instanceId
    ) {
      throw new Error("Terminal session is unavailable.");
    }
    if (owner.isDestroyed()) {
      throw new Error("The renderer document is no longer active.");
    }
    const sessionsForOwner = [...this.sessions.values()].filter(
      (s) =>
        s.id !== id && s.ownerWebContentsId === owner.id && s.ownerDocumentId === owner.documentId,
    );
    if (sessionsForOwner.length >= MAX_SESSIONS_PER_WEB_CONTENTS) {
      throw new Error(
        `A maximum of ${MAX_SESSIONS_PER_WEB_CONTENTS} terminal sessions can be open at once.`,
      );
    }

    const existing = this.sessions.get(id);
    if (existing) {
      this.detachSession(id, existing);
    }

    const [snap, restoredHistory] = await Promise.all([
      this.daemon.snapshot(parsed.daemonPtyId),
      this.historyStore?.read(workspaceId) ?? Promise.resolve(""),
    ]);
    if (owner.isDestroyed()) {
      throw new Error("The renderer document is no longer active.");
    }
    const resolvedShell = snap.process.command[0] ?? "";
    const pid = snap.process.pid ?? 0;
    if (Number.isSafeInteger(pid) && pid > 0) {
      this.recordWorkspaceSessionPid(workspaceId, pid);
    }

    let settleExit!: () => void;
    const exited = new Promise<void>((resolve) => {
      settleExit = resolve;
    });
    const initialBuffer = mergeRestoredScrollback(
      restoredHistory ?? "",
      snap.checkpoint.toString("utf8"),
    );
    const session: TerminalSession = existing ?? {
      id,
      workspaceId,
      cwd: snap.process.cwd,
      resolvedShell,
      preferredShellSkipped: false,
      pid,
      daemonPtyId: parsed.daemonPtyId,
      cols: snap.process.pty?.cols ?? 120,
      rows: snap.process.pty?.rows ?? 30,
      exited,
      settleExit,
      ownerWebContentsId: owner.id,
      ownerDocumentId: owner.documentId,
      owner,
      removeOwnerInvalidation: noop,
      buffer: initialBuffer,
      sequence: initialBuffer ? 1 : 0,
      historyWorkspaceId: workspaceId,
      pendingOutput: "",
      foregroundCommand: foregroundCommandName(snap.process.pty?.foreground_process, resolvedShell),
      foregroundCandidate: null,
      typed: true,
    };
    session.pid = pid;
    session.cwd = snap.process.cwd;
    session.cols = snap.process.pty?.cols ?? session.cols;
    session.rows = snap.process.pty?.rows ?? session.rows;
    session.buffer = initialBuffer;
    session.sequence = initialBuffer ? 1 : 0;
    session.pendingOutput = "";
    session.foregroundCommand = foregroundCommandName(
      snap.process.pty?.foreground_process,
      resolvedShell,
    );
    this.sessions.set(id, session);

    await this.bindDaemonSubscription(this.daemon, id, session, snap.process.output_tail, owner);
    // Flush any replay delta so the returned snapshot sequence covers it.
    this.flushOutput(id, session);

    const info: TerminalSessionInfo = {
      id: session.id,
      workspaceId: session.workspaceId,
      cwd: session.cwd,
      resolvedShell: session.resolvedShell,
      preferredShellSkipped: false,
    };
    return {
      session: info,
      snapshot: {
        buffer:
          session.buffer.length > MAX_BUFFER_CHARS
            ? session.buffer.slice(-MAX_BUFFER_CHARS)
            : session.buffer,
        sequence: session.sequence,
      },
    };
  }

  /**
   * Detach a renderer from one session (for example on workspace switch):
   * daemon PTYs stay alive in the background and free their session-cap slot,
   * while in-process node-pty fallback sessions are terminated because they
   * cannot be re-listed or re-attached.
   */
  detach(id: string, owner: RendererDocumentOwner): void {
    const session = this.sessions.get(id);
    if (
      !session ||
      session.ownerWebContentsId !== owner.id ||
      session.ownerDocumentId !== owner.documentId ||
      owner.isDestroyed()
    ) {
      return;
    }
    if (session.daemonPtyId !== undefined) {
      this.detachSession(id, session);
    } else {
      this.terminate(id, session);
    }
  }

  private detachSession(id: string, session: TerminalSession): void {
    if (session.outputTimer) clearTimeout(session.outputTimer);
    session.outputTimer = undefined;
    session.pendingOutput = "";
    session.daemonAttachment?.detach();
    session.daemonAttachment = undefined;
    session.removeOwnerInvalidation();
    session.removeOwnerInvalidation = noop;
    session.removeActivityListener?.();
    session.removeActivityListener = undefined;
    session.owner = null;
    session.ownerWebContentsId = null;
    session.ownerDocumentId = null;
    this.syncForegroundPolling(false);
    void this.historyStore?.flush(session.historyWorkspaceId);
    // Keep detached daemon sessions in `this.sessions`? Remove the local wrapper
    // so `attach` rebuilds cleanly from the daemon's authoritative VT checkpoint.
    if (this.sessions.get(id) === session) {
      this.sessions.delete(id);
    }
  }

  snapshot(id: string, owner: RendererDocumentOwner): TerminalSnapshot {
    const session = this.getOwned(id, owner);
    // Deliver pending output first so the snapshot's sequence covers its buffer.
    this.flushOutput(id, session);
    const buffer =
      session.buffer.length > MAX_BUFFER_CHARS
        ? session.buffer.slice(-MAX_BUFFER_CHARS)
        : session.buffer;
    return { buffer, sequence: session.sequence };
  }

  write(id: string, data: unknown, owner: RendererDocumentOwner): void | Promise<void> {
    if (typeof data !== "string" || data.length === 0 || data.length > MAX_INPUT_CHARS) {
      throw new Error("Terminal input must be a non-empty message smaller than 64 KB.");
    }
    const session = this.getOwned(id, owner);
    if (!session.typed && !isTerminalReport(data)) session.typed = true;
    if (session.daemonPtyId !== undefined && this.daemon) {
      return this.daemon.input(
        session.daemonPtyId,
        session.attachmentId ?? randomUUID(),
        session.cols,
        session.rows,
        Buffer.from(data, "utf8"),
      );
    }
    session.pty!.write(data);
    if (this.isSessionOwnerActive(session)) {
      this.syncForegroundPolling(true);
    } else {
      this.pollSessionForeground(id, session);
    }
  }

  resize(
    id: string,
    cols: unknown,
    rows: unknown,
    owner: RendererDocumentOwner,
  ): void | Promise<void> {
    const session = this.getOwned(id, owner);
    const clampedCols = clamp(cols, MIN_COLS, MAX_COLS, 120);
    const clampedRows = clamp(rows, MIN_ROWS, MAX_ROWS, 30);
    session.cols = clampedCols;
    session.rows = clampedRows;
    if (session.daemonPtyId !== undefined && this.daemon) {
      return this.daemon.resize(
        session.daemonPtyId,
        clampedCols,
        clampedRows,
        session.attachmentId,
      );
    }
    session.pty!.resize(clampedCols, clampedRows);
  }

  close(id: string, owner: RendererDocumentOwner): void {
    const session = this.getOwned(id, owner);
    this.terminate(id, session);
  }

  /** List open terminal sessions owned by `owner` for one workspace. */
  listOwnedForWorkspace(
    workspaceId: string,
    owner: RendererDocumentOwner,
  ): Array<{
    id: string;
    workspaceId: string;
    cwd: string;
    resolvedShell: string;
    foregroundCommand: string | null;
  }> {
    if (owner.isDestroyed()) return [];
    const results: Array<{
      id: string;
      workspaceId: string;
      cwd: string;
      resolvedShell: string;
      foregroundCommand: string | null;
    }> = [];
    for (const session of this.sessions.values()) {
      if (
        session.workspaceId === workspaceId &&
        session.ownerWebContentsId === owner.id &&
        session.ownerDocumentId === owner.documentId
      ) {
        results.push({
          id: session.id,
          workspaceId: session.workspaceId,
          cwd: session.cwd,
          resolvedShell: session.resolvedShell,
          foregroundCommand: session.foregroundCommand,
        });
      }
    }
    return results;
  }

  /**
   * A fresh reading for confirming a close: the program a close would stop, or
   * null when nothing would be lost. Null too when the terminal ends meanwhile.
   */
  async foregroundCommand(id: string, owner: RendererDocumentOwner): Promise<string | null> {
    const session = this.getOwned(id, owner);
    const open = () => this.sessions.get(id) === session && !owner.isDestroyed();
    // Enter and then Close: the close must see that Enter, or it would take
    // the shell for one nobody has typed in. Waiting does not hold back later
    // keystrokes, which take places of their own.
    await this.input.settled(id);
    if (!open()) return null;
    const command = await this.readForegroundCommandFresh(session);
    if (command !== null) return command;
    // A script run by the shell's own interpreter (`./deploy.sh` under bash)
    // reads as the shell by name, so its process group tells them apart: one
    // reading is proof. A loop of builtins or `$(...)` runs in the shell's
    // own group, so only watching the shell for a moment shows it.
    const shellPid = session.pid;
    const shellName = commandBaseName(session.resolvedShell);
    const read = this.options.readForegroundState ?? readForegroundState;
    const first = await read(shellPid);
    if (first === null || !open()) return null;
    if (first.group !== shellPid) return shellName;
    // Nobody has typed: whatever the shell is doing is its own startup.
    if (!session.typed) return null;
    if (!(await this.waitUnlessExited(session, FOREGROUND_CONFIRM_MS)) || !open()) return null;
    const second = await read(shellPid);
    if (second === null || !open()) return null;
    const busy =
      second.group !== shellPid ||
      second.running ||
      second.children > 0 ||
      (first.cpuMs !== null && second.cpuMs !== null && second.cpuMs > first.cpuMs);
    // A program may have taken the terminal during the wait.
    return busy ? ((await this.readForegroundCommandFresh(session)) ?? shellName) : null;
  }

  /** Resolves true after `ms`, or false as soon as the shell exits. */
  private waitUnlessExited(session: TerminalSession, ms: number): Promise<boolean> {
    return new Promise((resolve) => {
      const timer = setTimeout(() => resolve(true), ms);
      timer.unref?.();
      void session.exited.then(() => {
        clearTimeout(timer);
        resolve(false);
      });
    });
  }

  /**
   * Detach renderer subscriptions on reload, crash, or window close without
   * terminating persistent daemon PTYs. Legacy node-pty fallback sessions are
   * still terminated because they cannot outlive their renderer owner.
   */
  detachForWebContents(webContentsId: number): void {
    this.webContentsEpochs.set(webContentsId, (this.webContentsEpochs.get(webContentsId) ?? 0) + 1);
    for (const [id, session] of [...this.sessions]) {
      if (session.ownerWebContentsId !== webContentsId) continue;
      if (session.daemonPtyId !== undefined) {
        this.detachSession(id, session);
      } else {
        this.terminate(id, session);
      }
    }
  }

  closeForWebContents(webContentsId: number): void {
    this.webContentsEpochs.set(webContentsId, (this.webContentsEpochs.get(webContentsId) ?? 0) + 1);
    for (const [id, session] of [...this.sessions]) {
      if (session.ownerWebContentsId !== webContentsId) continue;
      this.terminate(id, session);
    }
  }

  /**
   * Prepare for an app restart (e.g. auto-update): flush history, detach live
   * subscriptions, and persist a 120-second daemon handoff descriptor.
   */
  async prepareRestartHandoff(): Promise<DaemonHandoffDescriptor | null> {
    await this.flushHistory();
    for (const [id, session] of [...this.sessions]) {
      if (session.daemonPtyId !== undefined) {
        this.detachSession(id, session);
      } else {
        this.terminate(id, session);
      }
    }
    if (!this.daemon) return null;
    return await this.daemon.prepareHandoff();
  }

  /**
   * Full user quit without restart: flush history, terminate any fallback
   * sessions, and shut down the opencode-pty daemon so no shells linger.
   */
  async shutdown(): Promise<void> {
    await this.flushHistory();
    for (const [id, session] of [...this.sessions]) {
      if (session.daemonPtyId !== undefined) {
        this.detachSession(id, session);
      } else {
        this.terminate(id, session);
      }
    }
    if (this.daemon) {
      await this.daemon.shutdown();
    }
  }

  /** The open terminal shells' pids: their subtrees are the person's own processes, not Aiden's (design mode 2c, D6). */
  shellPids(): number[] {
    return [...this.sessions.values()].map((session) => session.pid);
  }

  /** Whether a shell is open in this workspace, so removing it would end that shell. */
  hasOpenSession(workspaceId: string): boolean {
    return [...this.sessions.values()].some((session) => session.workspaceId === workspaceId);
  }

  closeForWorkspace(workspaceId: string): void {
    const terminatedDaemonIds = new Set<number>();
    for (const [id, session] of [...this.sessions]) {
      if (session.workspaceId !== workspaceId) continue;
      if (session.daemonPtyId !== undefined) {
        terminatedDaemonIds.add(session.daemonPtyId);
      }
      this.terminate(id, session);
    }
    if (this.daemon) {
      void this.terminateDaemonWorkspacePtys(workspaceId, terminatedDaemonIds).catch(noop);
    }
  }

  private async terminateDaemonWorkspacePtys(
    workspaceId: string,
    alreadyTerminatedIds: ReadonlySet<number>,
  ): Promise<void> {
    if (!this.daemon) return;
    const processes = await this.daemon.listPtys(workspaceId);
    for (const proc of processes) {
      if (alreadyTerminatedIds.has(proc.id)) continue;
      if (typeof proc.pid === "number" && Number.isSafeInteger(proc.pid) && proc.pid > 0) {
        this.recordWorkspaceSessionPid(workspaceId, proc.pid);
      } else {
        this.unverifiableWorkspaces.add(workspaceId);
      }
      if (proc.lifecycle.status !== "running") continue;
      await this.daemon.terminate(proc.id).catch(noop);
    }
  }

  /** Stop Aiden-owned shells and wait for their exit before removing a workspace. */
  async closeForWorkspaceAndWait(workspaceId: string, timeoutMs = 5_000): Promise<void> {
    const sessions = [...this.sessions].filter(
      ([, session]) => session.workspaceId === workspaceId,
    );
    const terminatedDaemonIds = new Set<number>();
    for (const [id, session] of sessions) {
      if (session.daemonPtyId !== undefined) {
        terminatedDaemonIds.add(session.daemonPtyId);
      }
      this.terminate(id, session);
    }
    if (this.daemon) {
      await this.terminateDaemonWorkspacePtys(workspaceId, terminatedDaemonIds);
    }
    const pending = [...(this.pendingWorkspaceExits.get(workspaceId) ?? [])];
    if (this.unverifiableWorkspaces.has(workspaceId)) {
      throw new ManagedWorktreeProcessActiveError(
        "A terminal started without a verifiable process identity. Keep this worktree for manual inspection; Aiden cannot safely remove it in this session.",
      );
    }
    let timeout: ReturnType<typeof setTimeout> | undefined;
    if (pending.length > 0) {
      try {
        await Promise.race([
          Promise.all(pending),
          new Promise<never>((_, reject) => {
            timeout = setTimeout(() => reject(new ManagedWorktreeProcessActiveError()), timeoutMs);
          }),
        ]);
      } finally {
        if (timeout) clearTimeout(timeout);
      }
    }
    const sessionIds = [...(this.workspaceSessionIds.get(workspaceId) ?? [])];
    if (sessionIds.length === 0) return;
    for (const sessionId of sessionIds) {
      let active: boolean;
      try {
        active = await (this.options.sessionHasMembers ?? managedWorktreeSessionHasMembers)(
          sessionId,
        );
      } catch {
        throw new ManagedWorktreeProcessActiveError(
          "Aiden could not verify terminal jobs. Keep this worktree and try again after checking its processes.",
        );
      }
      if (active) {
        throw new ManagedWorktreeProcessActiveError(
          "A terminal job is still running. Stop it, then retry worktree removal.",
        );
      }
    }
    const currentIds = this.workspaceSessionIds.get(workspaceId);
    // Only a new shell invalidates the audit; exits may drop verified-empty IDs.
    if (currentIds && [...currentIds].some((id) => !sessionIds.includes(id))) {
      throw new ManagedWorktreeProcessActiveError(
        "Terminal processes changed during cleanup. Retry worktree removal.",
      );
    }
    this.workspaceSessionIds.delete(workspaceId);
  }

  workspaceId(id: string, owner: RendererDocumentOwner): string {
    return this.getOwned(id, owner).workspaceId;
  }

  private getOwned(id: string, owner: RendererDocumentOwner): TerminalSession {
    const session = this.sessions.get(id);
    if (
      !session ||
      session.ownerWebContentsId !== owner.id ||
      session.ownerDocumentId !== owner.documentId ||
      owner.isDestroyed()
    ) {
      throw new Error("Terminal session is unavailable.");
    }
    return session;
  }

  private readForegroundCommand(session: TerminalSession): string | null {
    if (session.daemonPtyId !== undefined) return session.foregroundCommand;
    try {
      return foregroundCommandName(session.pty?.process, session.resolvedShell);
    } catch {
      // The PTY can close between the lookup and the read.
      return null;
    }
  }

  private async readForegroundCommandFresh(session: TerminalSession): Promise<string | null> {
    if (session.daemonPtyId !== undefined && this.daemon) {
      try {
        const proc = await this.daemon.getPty(session.daemonPtyId);
        return foregroundCommandName(proc?.pty?.foreground_process, session.resolvedShell);
      } catch {
        return null;
      }
    }
    return this.readForegroundCommand(session);
  }

  private isSessionOwnerActive(session: TerminalSession): boolean {
    return session.owner?.isActive?.() ?? Boolean(session.owner);
  }

  private hasActiveSession(): boolean {
    for (const session of this.sessions.values()) {
      if (session.daemonPtyId !== undefined) continue;
      if (this.isSessionOwnerActive(session)) return true;
    }
    return false;
  }

  private syncForegroundPolling(pollOnActivate: boolean): void {
    if (this.sessions.size === 0 || !this.hasActiveSession()) {
      if (this.foregroundTimer) {
        clearInterval(this.foregroundTimer);
        this.foregroundTimer = undefined;
      }
      return;
    }
    if (!this.foregroundTimer) {
      this.foregroundTimer = setInterval(
        () => this.pollForegroundCommands(),
        this.options.foregroundPollMs ?? FOREGROUND_POLL_MS,
      );
      this.foregroundTimer.unref?.();
      if (pollOnActivate) {
        this.pollForegroundCommands();
      }
    }
  }

  private pollSessionForeground(id: string, session: TerminalSession): void {
    const command = this.readForegroundCommand(session);
    const settled = command === null || command === session.foregroundCandidate;
    session.foregroundCandidate = command;
    if (!settled || command === session.foregroundCommand) return;
    session.foregroundCommand = command;
    try {
      session.owner?.send("terminal:activity", { sessionId: id, command });
    } catch {
      // The exact renderer document already disappeared.
    }
  }

  /**
   * node-pty reads the PTY's foreground process group, so this needs no `ps` and
   * ignores background jobs. Prompt themes run short commands in the foreground,
   * so a program must hold across two polls before the tab shows it; going back
   * to the shell reports at once.
   */
  private pollForegroundCommands(): void {
    if (this.sessions.size === 0 || !this.hasActiveSession()) {
      if (this.foregroundTimer) {
        clearInterval(this.foregroundTimer);
        this.foregroundTimer = undefined;
      }
      return;
    }
    for (const [id, session] of this.sessions) {
      if (session.daemonPtyId !== undefined) continue;
      if (this.isSessionOwnerActive(session)) {
        this.pollSessionForeground(id, session);
      }
    }
  }

  /** Send buffered pty output as one `terminal:data` message with the next sequence. */
  private flushOutput(id: string, session: TerminalSession): void {
    if (session.outputTimer) {
      clearTimeout(session.outputTimer);
      session.outputTimer = undefined;
    }
    const data = session.pendingOutput;
    if (!data || !session.owner) return;
    session.pendingOutput = "";
    session.sequence += 1;
    try {
      session.owner.send("terminal:data", {
        sessionId: id,
        sequence: session.sequence,
        data,
      });
    } catch {
      if (this.sessions.get(id) === session) {
        if (session.daemonPtyId !== undefined) this.detachSession(id, session);
        else this.terminate(id, session);
      }
    }
  }

  private terminate(id: string, session: TerminalSession): void {
    if (session.outputTimer) clearTimeout(session.outputTimer);
    session.outputTimer = undefined;
    session.pendingOutput = "";
    this.sessions.delete(id);
    session.daemonAttachment?.detach();
    session.daemonAttachment = undefined;
    session.removeOwnerInvalidation();
    session.removeActivityListener?.();
    session.removeActivityListener = undefined;
    this.syncForegroundPolling(false);
    let pending = this.pendingWorkspaceExits.get(session.workspaceId);
    if (!pending) {
      pending = new Set();
      this.pendingWorkspaceExits.set(session.workspaceId, pending);
    }
    pending.add(session.exited);
    void session.exited.then(() => {
      pending.delete(session.exited);
      if (pending.size === 0) this.pendingWorkspaceExits.delete(session.workspaceId);
    });
    if (session.daemonPtyId !== undefined && this.daemon) {
      void this.daemon
        .terminate(session.daemonPtyId)
        .catch(noop)
        .finally(() => {
          session.settleExit();
          this.forgetEmptySession(session.workspaceId, session.pid);
        });
    } else if (session.pty) {
      this.terminatePty(session.pty, session);
    } else {
      session.settleExit();
    }
    // Best-effort flush so the last output chunk is on disk before the session
    // is torn down (window close, workspace switch, quit). Never block on it.
    void this.historyStore?.flush(session.historyWorkspaceId);
    try {
      session.owner?.send("terminal:exit", {
        sessionId: id,
        exitCode: null,
        signal: "SIGHUP",
      });
    } catch {
      // The exact renderer document already disappeared.
    }
  }

  /**
   * After a shell exits, drop its session ID once the session is verifiably
   * empty, so IDs do not accumulate and a later reuse of the PID cannot block
   * worktree removal. A surviving job, or an audit that fails, keeps the ID.
   */
  private forgetEmptySession(workspaceId: string, sessionId: number): void {
    if (process.platform === "win32") return;
    void (this.options.sessionHasMembers ?? managedWorktreeSessionHasMembers)(sessionId).then(
      (active) => {
        if (active) return;
        const ids = this.workspaceSessionIds.get(workspaceId);
        if (!ids?.delete(sessionId)) return;
        if (ids.size === 0) this.workspaceSessionIds.delete(workspaceId);
      },
      () => undefined,
    );
  }

  private terminatePty(pty: IPty, session?: Pick<TerminalSession, "exited" | "settleExit">): void {
    const pid = pty.pid;
    if (!Number.isSafeInteger(pid) || pid <= 0) return;
    const signalGroup = (signal: NodeJS.Signals) => {
      if (process.platform === "win32") return;
      try {
        (this.options.signalProcess ?? process.kill)(-pid, signal);
      } catch {
        // The process may have exited between lookup and termination.
      }
    };
    // A PTY shell is normally its own process group. Signalling the group
    // cleans up ordinary foreground/background descendants as well as the
    // shell; deliberately detached processes retain normal Unix semantics.
    signalGroup("SIGHUP");
    try {
      pty.kill();
    } catch {
      // Teardown is best effort and must not block other renderer-document
      // revocation callbacks.
    }
    if (!session || process.platform === "win32") return;
    // A shell that ignores SIGHUP (`trap '' HUP`) would otherwise never exit.
    const graceMs = this.options.killGraceMs ?? PTY_KILL_GRACE_MS;
    let exited = false;
    const escalate = setTimeout(() => {
      if (exited) return;
      signalGroup("SIGKILL");
      try {
        pty.kill("SIGKILL");
      } catch {
        // Already gone.
      }
      // node-pty reports the exit; if it never does, stop retaining the
      // pending exit. Worktree removal still audits the PTY session itself.
      const release = setTimeout(() => session.settleExit(), graceMs);
      release.unref?.();
    }, graceMs);
    escalate.unref?.();
    void session.exited.then(() => {
      exited = true;
      clearTimeout(escalate);
    });
  }

  // node-pty's helper can be restored without its execute bit by a prebuilt
  // archive, and `posix_spawn` of a non-executable file is exactly
  // what surfaces to users as `posix_spawnp failed.`. Guard every helper that
  // node-pty may load: chmod if needed, then verify (never assume). A failure
  // here must be descriptive so the user can fix it, not opaque.
  private ensureSpawnHelperExecutable(): Promise<void> {
    if (this.options.prepareSpawnHelper) return this.options.prepareSpawnHelper();
    const resolveHelpers = this.options.spawnHelperPaths ?? defaultSpawnHelperPaths;
    this.spawnHelperReady ??= (async () => {
      const helpers = await resolveHelpers();
      await Promise.all(helpers.map((helper) => ensureHelperExecutable(helper)));
    })();
    return this.spawnHelperReady;
  }
}

/**
 * Resolve every `spawn-helper` node-pty may load on this machine.
 *
 * node-pty 1.1.0 loads the helper beside its native module: normally
 * `prebuilds/<platform>-<arch>` on macOS and `build/Release` after a Linux
 * node-gyp build. In a packaged Electron app the same files live under
 * `app.asar.unpacked`. Resolve both legitimate layouts from package.json.
 */
async function defaultSpawnHelperPaths(): Promise<string[]> {
  const require = createRequire(import.meta.url);
  let packageDir: string;
  try {
    packageDir = path.dirname(require.resolve("node-pty/package.json"));
  } catch {
    // Without node-pty resolvable there is no helper to fix; node-pty's own
    // spawn will surface the underlying error.
    return [];
  }
  return resolveNodePtySpawnHelperPaths(packageDir);
}

async function ensureHelperExecutable(helper: string): Promise<void> {
  let info;
  try {
    info = await fs.stat(helper);
  } catch {
    return; // This prebuild dir has no helper; node-pty picks another path.
  }
  if (!info.isFile()) return;
  if ((info.mode & 0o111) === 0) {
    try {
      await fs.chmod(helper, 0o755);
    } catch (error) {
      throw new Error(
        `Aiden could not make node-pty's spawn-helper executable (${helper}): ${
          error instanceof Error ? error.message : String(error)
        }. Run "chmod 755 ${helper}" or reinstall dependencies.`,
      );
    }
  }
  // Verify, never assume: a read-only packaged copy or a permission loss
  // would otherwise leave the terminal broken with an opaque error.
  const after = await fs.stat(helper);
  if ((after.mode & 0o111) === 0) {
    throw new Error(
      `node-pty's spawn-helper is still not executable after chmod (${helper}). Run "chmod 755 ${helper}" or reinstall dependencies.`,
    );
  }
}

export const terminalService = new TerminalService();

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("terminalService", terminalService);
