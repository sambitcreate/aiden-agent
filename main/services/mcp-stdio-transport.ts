// Stdio MCP transport that owns its server's whole process tree. Pi's
// StdioTransport starts the server in its own process group on POSIX and
// signals that group when Aiden closes the transport. A wrapper (`npx`,
// `uvx`) that exits on its own can still leave the real server (a
// grandchild) running, so this transport also terminates the group whenever
// the server's pipes close, and on Aiden's exit. Close is bounded even when
// a process outside the group holds the server's stdout.
import type { ChildProcess } from "node:child_process";
import process from "node:process";
import {
  captureProcessGroupSurvivorsAsync,
  groupStoppedWithin,
  listObservedProcessesAsync,
  observePreExitProcessGroupMembersAsync,
  processGroupExists,
  processGroupStillRuns,
  readProcessStartIdAsync,
  type ObservedProcessEntry,
  type ProcessIncarnationSurvivor,
} from "../shared/process-group.js";
import {
  StdioTransport,
  type JsonRpcMessage,
  type McpTransport,
  type StdioTransportOptions,
} from "@earendil-works/pi-mcp";
import {
  createStderrDiagnosticFramer,
  DEFAULT_STDERR_MAX_BUFFER_BYTES,
  type StderrDiagnosticFramer,
} from "../shared/stderr-diagnostics.js";

export interface McpProcessGroupRecord {
  pgid: number;
  leaderStartId?: string;
  survivors: readonly ProcessIncarnationSurvivor[];
}

interface TrackedMcpGroupRecord {
  pgid: number;
  leaderStartId?: string;
  leaderExited: boolean;
  preExitMembers: ProcessIncarnationSurvivor[];
  survivors: ProcessIncarnationSurvivor[];
}

export interface McpStdioTransportOptions {
  groupStillRuns?: (pid: number) => Promise<boolean>;
  command: string;
  args?: readonly string[];
  /** The server's declared environment, layered over a safe default set. */
  env?: Record<string, string>;
  cwd?: string;
  maxBufferSize?: number;
  /** Wait after closing stdin, and again after SIGTERM, before escalating. */
  closeGraceMs?: number;
  /**
   * `pipe` (default) captures child stderr through the shared bounded
   * diagnostic framer (ANSI-stripped, multiline-grouped, and redacted);
   * `inherit` forwards the server's raw stderr directly to Aiden's.
   */
  stderr?: "inherit" | "pipe";
  /** Receives each ANSI-stripped, redacted, framed stderr record when `stderr` is `"pipe"`. */
  onStderrRecord?: (record: string) => void;
}

const DEFAULT_CLOSE_GRACE_MS = 2_000;
const SURVIVOR_POLL_MS = 1_000;
// SIGKILL is asynchronous and can be denied, so sending it proves nothing.
const KILL_CONFIRM_MS = 2_000;
const liveGroups = new Map<number, TrackedMcpGroupRecord>();
const groupListeners = new Set<(groups: readonly number[]) => void>();
const groupRecordListeners = new Set<
  (records: readonly McpProcessGroupRecord[]) => void | Promise<void>
>();
let exitHookInstalled = false;

function snapshotGroupRecords(): McpProcessGroupRecord[] {
  return [...liveGroups.values()].map((record) => ({
    pgid: record.pgid,
    ...(record.leaderStartId ? { leaderStartId: record.leaderStartId } : {}),
    survivors: record.survivors.map((survivor) => ({
      pid: survivor.pid,
      startId: survivor.startId,
    })),
  }));
}

function groupsChanged(): Promise<void> {
  const groups = [...liveGroups.keys()];
  for (const listener of groupListeners) listener(groups);
  if (groupRecordListeners.size === 0) return Promise.resolve();
  const records = snapshotGroupRecords();
  const pending: Promise<void>[] = [];
  for (const listener of groupRecordListeners) {
    const result = listener(records);
    if (result) pending.push(result);
  }
  return pending.length > 0 ? Promise.all(pending).then(() => undefined) : Promise.resolve();
}

/**
 * Reports the process groups of this process's live stdio servers now and on
 * every change, so an owner that can be SIGKILLed (which skips the exit hook)
 * can publish them for whoever force-stops it. Returns an unsubscribe.
 */
export function watchMcpProcessGroups(listener: (groups: readonly number[]) => void): () => void {
  groupListeners.add(listener);
  listener([...liveGroups.keys()]);
  return () => {
    groupListeners.delete(listener);
  };
}

/**
 * Reports live stdio MCP process groups together with kernel start-ID
 * incarnation proof (leader start ID and any survivors captured when a wrapper
 * leader exited), so a force-stop caller never signals a reused PGID.
 */
export function watchMcpProcessGroupRecords(
  listener: (records: readonly McpProcessGroupRecord[]) => void | Promise<void>,
): () => void {
  groupRecordListeners.add(listener);
  const initial = listener(snapshotGroupRecords());
  if (initial) void Promise.resolve(initial).catch(() => undefined);
  return () => {
    groupRecordListeners.delete(listener);
  };
}

function isDescendantOfAny(
  proc: ObservedProcessEntry,
  roots: ReadonlySet<number>,
  byPid: ReadonlyMap<number, ObservedProcessEntry>,
): boolean {
  if (roots.has(proc.pid)) return true;
  const visited = new Set<number>([proc.pid]);
  let parentPid = proc.ppid;
  while (Number.isSafeInteger(parentPid) && parentPid > 0) {
    if (roots.has(parentPid)) return true;
    if (visited.has(parentPid)) return false;
    visited.add(parentPid);
    const parent = byPid.get(parentPid);
    if (!parent) return false;
    parentPid = parent.ppid;
  }
  return false;
}

/** The environment every stdio server may see, matching the MCP SDK's default set. */
const DEFAULT_INHERITED_ENV_VARS =
  process.platform === "win32"
    ? [
        "APPDATA",
        "HOMEDRIVE",
        "HOMEPATH",
        "LOCALAPPDATA",
        "PATH",
        "PROCESSOR_ARCHITECTURE",
        "SYSTEMDRIVE",
        "SYSTEMROOT",
        "TEMP",
        "USERNAME",
        "USERPROFILE",
        "PROGRAMFILES",
      ]
    : ["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"];

/**
 * Safe default environment for a spawned MCP server: login identity, PATH
 * and terminal basics only, never Aiden's tokens or proxy secrets. Values
 * that look like exported shell functions are skipped.
 */
export function defaultMcpStdioEnvironment(): Record<string, string> {
  const env: Record<string, string> = {};
  for (const key of DEFAULT_INHERITED_ENV_VARS) {
    const value = process.env[key];
    if (value === undefined || value.startsWith("()")) continue;
    env[key] = value;
  }
  return env;
}

function signalGroup(pid: number, signal: NodeJS.Signals): void {
  try {
    process.kill(-pid, signal);
  } catch {
    // ESRCH: every member of the group has already exited.
  }
}

/** Last resort if Aiden exits without closing a server (closes are async). */
function installExitHook(): void {
  if (exitHookInstalled) return;
  exitHookInstalled = true;
  process.once("exit", () => {
    for (const [pid, record] of liveGroups) {
      if (record.leaderExited && record.survivors.length === 0) continue;
      signalGroup(pid, "SIGTERM");
    }
  });
}

function settlesWithin(operation: Promise<unknown>, ms: number): Promise<boolean> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), ms);
    timer.unref?.();
    void operation.then(
      () => {
        clearTimeout(timer);
        resolve(true);
      },
      () => {
        clearTimeout(timer);
        resolve(true);
      },
    );
  });
}

const OVERSIZED_MESSAGE = /^MCP stdio message exceeds \d+ bytes$/u;

interface PipeStreamHandleLike {
  destroyed?: boolean;
  _handle?: { fd?: unknown };
}

function streamOpenFd(stream: unknown): number | undefined {
  if (!stream || typeof stream !== "object") return undefined;
  const candidate = stream as PipeStreamHandleLike;
  if (candidate.destroyed) return undefined;
  const fd = candidate._handle?.fd;
  return typeof fd === "number" && Number.isSafeInteger(fd) && fd >= 0 ? fd : undefined;
}

function openTransportStdioFds(child: ChildProcess | undefined): number[] {
  if (!child) return [];
  const fds: number[] = [];
  for (const stream of [child.stdin, child.stdout, child.stderr]) {
    const fd = streamOpenFd(stream);
    if (fd !== undefined && !fds.includes(fd)) fds.push(fd);
  }
  return fds;
}

function isTransportStdioFdOpen(child: ChildProcess | undefined, fd: number): boolean {
  if (!child) return false;
  for (const stream of [child.stdin, child.stdout, child.stderr]) {
    if (streamOpenFd(stream) === fd) return true;
  }
  return false;
}

function mergePreExitMembers(
  record: TrackedMcpGroupRecord,
  observed: readonly ProcessIncarnationSurvivor[],
): void {
  const seen = new Set(record.preExitMembers.map((entry) => `${entry.pid}:${entry.startId}`));
  for (const entry of observed) {
    const key = `${entry.pid}:${entry.startId}`;
    if (seen.has(key)) continue;
    seen.add(key);
    record.preExitMembers.push({ pid: entry.pid, startId: entry.startId });
  }
}

/**
 * Pi's stdio transport with Aiden's lifecycle guarantees: close never waits
 * forever, an oversized message ends the connection, and on POSIX the
 * server's whole process group is reaped.
 */
class AidenStdioTransport extends StdioTransport {
  private groupPid?: number;
  private groupRecord?: TrackedMcpGroupRecord;
  private trackedChild?: ChildProcess;
  private readonly customGroupProbe: boolean;
  private readonly groupStillRuns: (pid: number) => Promise<boolean>;
  private readonly stderrFramer?: StderrDiagnosticFramer;
  private stderrDecoder?: TextDecoder;
  private framedStderrTail = "";
  /** Pending kernel start-ID lookup for the spawned process-group leader. */
  private startIdReady?: Promise<string | undefined>;
  /** Pending pre-exit observation started on startup, first stdout chunk, or close. */
  private preExitObservation?: Promise<void>;
  /** Pending post-exit survivor capture started when the leader exits. */
  private exitCapture?: Promise<void>;
  /** The process group's teardown, which runs exactly once. */
  private reaping?: Promise<void>;

  constructor(
    options: StdioTransportOptions,
    private readonly graceMs: number,
    private readonly processGroups: boolean,
    groupStillRuns?: (pid: number) => Promise<boolean>,
    onStderrRecord?: (record: string) => void,
  ) {
    let framer: StderrDiagnosticFramer | undefined;
    const pipedStderr = options.stderr !== "inherit";
    const resolvedOptions: StdioTransportOptions = pipedStderr
      ? {
          ...options,
          onStderr: (chunk) => {
            try {
              framer?.push(chunk);
            } catch {
              // Diagnostic framing must never break stderr I/O.
            }
          },
        }
      : options;
    super(resolvedOptions);
    if (pipedStderr) {
      framer = createStderrDiagnosticFramer({
        onRecord: (record) => {
          this.framedStderrTail = (
            this.framedStderrTail ? `${this.framedStderrTail}\n${record}` : record
          ).slice(-DEFAULT_STDERR_MAX_BUFFER_BYTES);
          try {
            onStderrRecord?.(record);
          } catch {
            // Observer failures must never break transport I/O.
          }
        },
      });
      this.stderrFramer = framer;
      // Pi decodes each stderr chunk separately, so a multi-byte code point split
      // across chunks becomes replacement characters and defeats secret matching.
      // Replace its chunk reader with one streaming UTF-8 decoder.
      const lines = (this as unknown as { lines?: { readStderr?: (chunk: Buffer) => void } }).lines;
      if (lines && typeof lines.readStderr === "function") {
        const decoder = new TextDecoder("utf-8");
        this.stderrDecoder = decoder;
        lines.readStderr = (chunk: Buffer) => {
          try {
            const text = decoder.decode(chunk, { stream: true });
            if (text) framer?.push(text);
          } catch {
            // Diagnostic framing must never break stderr I/O.
          }
        };
      }
    }
    this.customGroupProbe = groupStillRuns !== undefined;
    this.groupStillRuns = groupStillRuns ?? processGroupStillRuns;
    // Every pipe is closed, so nothing left in the group can reach Aiden. A
    // wrapper that exited on its own may still have left its server there.
    this.onClose(() => {
      this.flushStderrFramer();
      void this.reapGroup();
    });
    // Pi drops an oversized line but keeps the connection, so a request it
    // answered would wait out its whole timeout. Close instead: pending
    // requests fail at once.
    this.onError((error) => {
      if (OVERSIZED_MESSAGE.test(error.message)) void this.close().catch(() => undefined);
    });
  }

  override get stderr(): string {
    return this.stderrFramer ? this.framedStderrTail : super.stderr;
  }

  private flushStderrFramer(): void {
    try {
      const remaining = this.stderrDecoder?.decode();
      if (remaining) this.stderrFramer?.push(remaining);
    } catch {
      // Incomplete UTF-8 at stream end is dropped rather than leaking raw bytes.
    }
    try {
      this.stderrFramer?.flush();
    } catch {
      // Diagnostic framing must never break transport I/O.
    }
  }

  private observePreExitMembersAsync(): Promise<void> {
    const pid = this.groupPid;
    const record = this.groupRecord;
    const child = this.trackedChild;
    if (pid === undefined || record === undefined || record.leaderExited) {
      return Promise.resolve();
    }
    if (liveGroups.get(pid) !== record) return Promise.resolve();
    if (child && (child.exitCode !== null || child.signalCode !== null)) {
      return Promise.resolve();
    }
    const leaderStartIdPromise = record.leaderStartId
      ? Promise.resolve<string | undefined>(record.leaderStartId)
      : this.startIdReady;
    if (!leaderStartIdPromise) return Promise.resolve();
    const run = leaderStartIdPromise
      .then((leaderStartId) => {
        if (!leaderStartId || liveGroups.get(pid) !== record) return;
        return observePreExitProcessGroupMembersAsync(pid, leaderStartId).then((observed) => {
          if (observed.length > 0 && liveGroups.get(pid) === record) {
            mergePreExitMembers(record, observed);
          }
        });
      })
      .catch(() => undefined);
    const tracked = this.preExitObservation ? this.preExitObservation.then(() => run) : run;
    this.preExitObservation = tracked;
    return run;
  }

  override async start(): Promise<void> {
    await super.start();
    const child = (this as unknown as { child?: ChildProcess }).child;
    if (this.stderrFramer && child?.stderr) {
      child.stderr.once("end", () => this.flushStderrFramer());
      child.stderr.once("close", () => this.flushStderrFramer());
    }
    const pid = this.pid;
    if (pid === undefined || !this.processGroups) return;
    this.groupPid = pid;
    installExitHook();
    this.trackedChild = child;
    const record: TrackedMcpGroupRecord = {
      pgid: pid,
      leaderExited: false,
      preExitMembers: [],
      survivors: [],
    };
    this.groupRecord = record;
    // Register synchronously before any await: a SIGKILL during startup must not
    // leave the group missing from liveGroups (exit hook) or the published file.
    liveGroups.set(pid, record);
    let resolveStartId!: (value: string | undefined) => void;
    const startIdReady = new Promise<string | undefined>((resolve) => {
      resolveStartId = resolve;
    });
    this.startIdReady = startIdReady;
    const captureLeaderExit = (): void => {
      if (liveGroups.get(pid) !== record || record.leaderExited) return;
      record.leaderExited = true;
      // Snapshot the proof and transport FDs synchronously in the exit handler
      // before any await; pending pre-exit observations are merged below.
      const transportFds = openTransportStdioFds(child);
      const preExitProof = record.preExitMembers.map((entry) => ({ ...entry }));
      const capture = (async () => {
        try {
          const leaderStartId = await startIdReady;
          if (this.preExitObservation) {
            await this.preExitObservation.catch(() => undefined);
          }
          for (const entry of record.preExitMembers) {
            if (!preExitProof.some((p) => p.pid === entry.pid && p.startId === entry.startId)) {
              preExitProof.push({ ...entry });
            }
          }
          const survivors = await captureProcessGroupSurvivorsAsync(pid, {
            leaderStartId: leaderStartId ?? record.leaderStartId,
            preExitMembers: preExitProof,
            transportFds,
            isTransportFdStillOpen: (fd) => isTransportStdioFdOpen(child, fd),
          });
          if (liveGroups.get(pid) !== record) return;
          if (survivors.length > 0) {
            record.survivors = survivors;
            // Make the survivor proof durable before the exit capture completes,
            // bounded so a stuck filesystem cannot pin close/reap forever.
            await this.publishGroups(2_000);
          } else if (!this.customGroupProbe) {
            await this.removeRecord(pid, record);
          }
        } catch {
          /* lifecycle probes are best effort */
        }
      })();
      this.exitCapture = capture;
    };
    // Attach the exit/data observers synchronously too, before awaiting the probes.
    if (child) {
      if (child.exitCode !== null || child.signalCode !== null) {
        captureLeaderExit();
      } else {
        child.stdout?.prependOnceListener("data", () => {
          void this.observePreExitMembersAsync();
        });
        child.once("exit", captureLeaderExit);
      }
    }
    const registrationPublish = groupsChanged();
    registrationPublish.catch(() => undefined);
    const preExitObservation =
      child && child.exitCode === null && child.signalCode === null
        ? this.observePreExitMembersAsync()
        : undefined;
    try {
      // Await the registration write before the next await so the file is durable
      // before start() proceeds; coalesced bursts resolve on the same write.
      await registrationPublish.catch(() => undefined);
      const leaderStartId = await readProcessStartIdAsync(pid);
      resolveStartId(leaderStartId);
      if (leaderStartId) record.leaderStartId = leaderStartId;
      if (liveGroups.get(pid) === record) {
        await this.publishGroups();
      }
      await preExitObservation;
    } finally {
      resolveStartId(record.leaderStartId);
    }
  }

  override async send(message: JsonRpcMessage): Promise<void> {
    if (
      "method" in message &&
      message.method === "notifications/initialized" &&
      this.preExitObservation
    ) {
      await this.preExitObservation;
    }
    await super.send(message);
  }

  /**
   * Pi waits for the child's pipes to close. A process outside the group (a
   * `setsid` grandchild) that inherited stdout would hold them open forever,
   * so after twice the grace the pipes are destroyed and the server killed.
   */
  override async close(): Promise<void> {
    // Capture any non-pipe descendants while our verified leader is still live.
    await this.observePreExitMembersAsync();
    const closing = super.close();
    if (!(await settlesWithin(closing, 2 * this.graceMs))) {
      await this.exitCapture;
      // Pi keeps the child private; only its pipes and process are touched.
      const child = (this as unknown as { child?: ChildProcess }).child;
      child?.stdin?.destroy();
      child?.stdout?.destroy();
      child?.stderr?.destroy();
      const record = this.groupRecord;
      if (
        this.groupPid !== undefined &&
        !(record?.leaderExited && record.survivors.length === 0 && !this.customGroupProbe)
      ) {
        signalGroup(this.groupPid, "SIGKILL");
      } else if (!record?.leaderExited) {
        child?.kill("SIGKILL");
      }
      await settlesWithin(closing, this.graceMs);
    }
    await this.exitCapture;
    // A wrapper that already exited while its server holds the pipes never
    // reports a pipe close; the group is still reaped here.
    this.flushStderrFramer();
    await this.reapGroup();
  }

  private async incarnationStillRuns(pid: number, record: TrackedMcpGroupRecord): Promise<boolean> {
    if (this.customGroupProbe) return this.groupStillRuns(pid);
    if (!processGroupExists(pid)) return false;
    const processes = await listObservedProcessesAsync({ exactStartIdForPgids: new Set([pid]) });
    if (!processes) return this.groupStillRuns(pid);
    const members = processes.filter((proc) => proc.pgid === pid);
    if (members.length === 0) return false;
    const leader = processes.find((proc) => proc.pid === pid);
    if (!record.leaderExited) {
      if (leader) {
        if (record.leaderStartId && leader.startId && leader.startId !== record.leaderStartId) {
          return false;
        }
        return members.some((proc) => !proc.zombie);
      }
      const byPid = new Map<number, ObservedProcessEntry>();
      for (const proc of processes) byPid.set(proc.pid, proc);
      const selfRoots = new Set<number>([process.pid]);
      return members.some((proc) => !proc.zombie && isDescendantOfAny(proc, selfRoots, byPid));
    }
    // Leader already exited and was reaped: a live leader PID now means PGID reuse.
    if (leader || record.survivors.length === 0) return false;
    const currentUid = typeof process.getuid === "function" ? process.getuid() : undefined;
    const byPid = new Map<number, ObservedProcessEntry>();
    for (const proc of processes) byPid.set(proc.pid, proc);
    const verifiedPids = new Set<number>();
    for (const member of members) {
      if (currentUid !== undefined && member.uid !== currentUid) continue;
      if (!member.startId) continue;
      if (
        record.survivors.some(
          (survivor) => survivor.pid === member.pid && survivor.startId === member.startId,
        )
      ) {
        verifiedPids.add(member.pid);
      }
    }
    if (verifiedPids.size === 0) return false;
    return members.some(
      (member) =>
        !member.zombie &&
        (currentUid === undefined || member.uid === currentUid) &&
        isDescendantOfAny(member, verifiedPids, byPid),
    );
  }

  private async publishGroups(boundMs?: number): Promise<void> {
    const publish = groupsChanged();
    publish.catch(() => undefined);
    if (boundMs === undefined) {
      await publish.catch(() => undefined);
      return;
    }
    await settlesWithin(publish, boundMs);
  }

  private removeRecord(pid: number, record: TrackedMcpGroupRecord): Promise<void> {
    if (liveGroups.get(pid) !== record || !liveGroups.delete(pid)) return Promise.resolve();
    return this.publishGroups(2_000);
  }

  /**
   * Terminate whatever remains of the group: SIGTERM, then SIGKILL after the
   * grace. A group is forgotten only once our incarnation no longer runs, so
   * whoever force-stops this process can still find one that survived without
   * ever chasing a reused PGID.
   */
  private reapGroup(): Promise<void> {
    const pid = this.groupPid;
    const record = this.groupRecord;
    if (pid === undefined || record === undefined) return Promise.resolve();
    this.reaping ??= (async () => {
      await this.exitCapture;
      if (!this.customGroupProbe && !(await this.incarnationStillRuns(pid, record))) {
        await this.removeRecord(pid, record);
        return;
      }
      signalGroup(pid, "SIGTERM");
      const probe = {
        exists: () => processGroupExists(pid),
        stillRuns: () => this.incarnationStillRuns(pid, record),
      };
      if (!(await groupStoppedWithin(probe, this.graceMs))) {
        if (await this.incarnationStillRuns(pid, record)) {
          signalGroup(pid, "SIGKILL");
          await groupStoppedWithin(probe, KILL_CONFIRM_MS);
        }
      }
      if (await this.incarnationStillRuns(pid, record)) this.forgetWhenGone(pid, record);
      else await this.removeRecord(pid, record);
    })();
    return this.reaping;
  }

  /** A listed ID gets signalled later, so a dead or reused group must not stay listed. */
  private forgetWhenGone(pid: number, record: TrackedMcpGroupRecord): void {
    const timer = setTimeout(() => {
      void this.incarnationStillRuns(pid, record).then((runs) => {
        if (runs) this.forgetWhenGone(pid, record);
        else void this.removeRecord(pid, record);
      });
    }, SURVIVOR_POLL_MS);
    timer.unref?.();
  }
}

/**
 * Stdio transport for a configured server. The child receives only the safe
 * default environment (HOME, LOGNAME, PATH, SHELL, TERM, USER on POSIX) plus
 * the server's declared `env`, never Aiden's whole environment. On Windows,
 * Pi's transport runs `.cmd` shims through cross-spawn and ends the tree with
 * `taskkill /T`.
 */
/** The redacted stderr tail captured by a piped stdio transport, when available. */
export function mcpTransportStderrTail(transport: unknown): string | undefined {
  if (!transport || typeof transport !== "object") return undefined;
  try {
    const value = (transport as { stderr?: unknown }).stderr;
    return typeof value === "string" && value.trim() ? value.trim() : undefined;
  } catch {
    return undefined;
  }
}

/** Attach a bounded, already-redacted stderr tail to a connection error for the failure path. */
export function attachMcpTransportStderr<T>(error: T, transport: unknown, maxChars = 2048): T {
  if (!(error instanceof Error)) return error;
  const tail = mcpTransportStderrTail(transport);
  if (!tail) return error;
  const bounded = tail.length > maxChars ? tail.slice(-maxChars) : tail;
  if (error.message.includes(bounded)) return error;
  try {
    error.message = `${error.message}\nMCP server stderr:\n${bounded}`;
  } catch {
    // A non-writable error message keeps the original classified error.
  }
  return error;
}

export function createMcpStdioTransport(options: McpStdioTransportOptions): McpTransport {
  const graceMs = options.closeGraceMs ?? DEFAULT_CLOSE_GRACE_MS;
  const transportOptions: StdioTransportOptions = {
    command: options.command,
    args: [...(options.args ?? [])],
    env: { ...defaultMcpStdioEnvironment(), ...options.env },
    inheritEnv: false,
    cwd: options.cwd,
    stderr: options.stderr ?? "pipe",
    ...(options.maxBufferSize === undefined ? {} : { maxMessageBytes: options.maxBufferSize }),
    closeTimeoutMs: graceMs,
  };
  return new AidenStdioTransport(
    transportOptions,
    graceMs,
    process.platform !== "win32",
    options.groupStillRuns,
    options.onStderrRecord,
  );
}
