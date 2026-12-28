import { spawn, type ChildProcessByStdio } from "node:child_process";
import { randomUUID } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import type { Readable, Writable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import {
  createProcessGroupTerminator,
  decodeCappedUtf8,
  processGroupExists,
  waitForChildExit,
  type ProcessGroupProbe,
} from "../shared/process-group.js";

export const DEFAULT_SHELL_HEAD_LINES = 40;
export const DEFAULT_SHELL_TAIL_LINES = 160;
export const DEFAULT_MAX_SPILL_BYTES = 2 * 1024 * 1024;
const SPILL_OPEN_MAX_ATTEMPTS = 3;

export interface SmartShellOutputOptions {
  /** Maximum characters in the returned string (including the truncation banner). */
  readonly maxChars: number;
  /** Leading lines to keep before omitting the middle (default 40). */
  readonly headLines?: number;
  /** Trailing lines to keep after omitting the middle (default 160). */
  readonly tailLines?: number;
  /** Builds the middle omission banner given the exact number of omitted UTF-16 chars. */
  readonly marker: (omittedChars: number) => string;
}

const isHighSurrogate = (text: string, index: number): boolean =>
  index >= 0 && index < text.length && (text.charCodeAt(index) & 0xfc00) === 0xd800;

const isLowSurrogate = (text: string, index: number): boolean =>
  index >= 0 && index < text.length && (text.charCodeAt(index) & 0xfc00) === 0xdc00;

/**
 * Line-aware head+tail truncation for shell command output: keeps up to
 * `headLines` (~25% char budget) from the start and `tailLines` (remaining ~75%
 * char budget) from the end so compiler errors, tracebacks, and test summaries
 * survive cleanly on line boundaries. Falls back safely on single-line output
 * without splitting UTF-16 surrogate pairs, and preserves exact omitted-char math.
 */
export function formatHeadTailShellOutput(text: string, options: SmartShellOutputOptions): string {
  const { maxChars, marker } = options;
  if (maxChars <= 0) return "";
  if (text.length <= maxChars) return text;
  const maxHeadLines = Math.max(1, options.headLines ?? DEFAULT_SHELL_HEAD_LINES);
  const maxTailLines = Math.max(1, options.tailLines ?? DEFAULT_SHELL_TAIL_LINES);
  const worstMarker = marker(text.length);
  const budget = Math.max(0, maxChars - worstMarker.length);
  if (budget === 0) {
    let end = Math.min(maxChars, worstMarker.length);
    if (end > 0 && isHighSurrogate(worstMarker, end - 1)) end -= 1;
    return worstMarker.slice(0, end);
  }

  const headCharBudget = Math.floor(budget * 0.25);

  // Advance head up to maxHeadLines within headCharBudget, snapping on line breaks.
  let headEnd = 0;
  let headLineCount = 0;
  while (headLineCount < maxHeadLines && headEnd < headCharBudget) {
    const nl = text.indexOf("\n", headEnd);
    if (nl === -1 || nl + 1 > headCharBudget) break;
    headEnd = nl + 1;
    headLineCount += 1;
  }
  if ((headEnd === 0 || text.slice(0, headEnd).trim().length === 0) && headCharBudget > 0) {
    headEnd = Math.min(headCharBudget, text.length);
  }
  if (headEnd > 0 && isHighSurrogate(text, headEnd - 1)) headEnd -= 1;

  // Walk backward from the end up to maxTailLines within the remaining budget.
  const tailCharBudget = Math.max(0, budget - headEnd);
  const tailFloor = Math.max(headEnd, text.length - tailCharBudget);
  let tailStart = text.length;
  let tailLineCount = 0;
  let cursor = text.length;
  if (cursor > tailFloor && text[cursor - 1] === "\n") {
    cursor -= 1;
  }
  while (tailLineCount < maxTailLines && cursor > tailFloor) {
    const prevNl = text.lastIndexOf("\n", cursor - 1);
    const lineStart = prevNl === -1 ? 0 : prevNl + 1;
    if (lineStart < tailFloor) break;
    tailStart = lineStart;
    tailLineCount += 1;
    if (prevNl === -1) break;
    cursor = prevNl;
  }
  if (
    (tailStart === text.length || text.slice(tailStart).trim().length === 0) &&
    tailCharBudget > 0
  ) {
    tailStart = tailFloor;
  }
  if (tailStart < text.length && isLowSurrogate(text, tailStart)) tailStart += 1;
  if (tailStart < headEnd) tailStart = headEnd;

  const omitted = text.length - headEnd - (text.length - tailStart);
  if (omitted <= 0) return text;
  const head = text.slice(0, headEnd);
  const tail = tailStart < text.length ? text.slice(tailStart) : "";
  return `${head}${marker(omitted)}${tail}`;
}

export interface SpillShellOutputOptions {
  /** Maximum UTF-8 bytes written to the spilled temp file (default 2 MiB). */
  readonly maxSpillBytes?: number;
}

/**
 * Atomically writes command output (capped at `maxSpillBytes`, default 2 MiB) to
 * a `0o600` temp file under `os.tmpdir()` using `O_WRONLY | O_CREAT | O_EXCL`
 * with up to 3 retries on `EEXIST` so symlink attacks cannot redirect it.
 */
export async function spillShellOutputToTempFile(
  text: string,
  options: SpillShellOutputOptions = {},
): Promise<string> {
  const maxBytes = Math.max(0, Math.floor(options.maxSpillBytes ?? DEFAULT_MAX_SPILL_BYTES));
  const rawBuffer = Buffer.from(text, "utf8");
  let payload: string | Buffer = rawBuffer;
  if (rawBuffer.length > maxBytes) {
    const decoder = new StringDecoder("utf8");
    const clipped = decoder.write(rawBuffer.subarray(0, maxBytes));
    payload = `${clipped}\n[Spilled output truncated at ${maxBytes} bytes]`;
  }

  for (let attempt = 0; attempt < SPILL_OPEN_MAX_ATTEMPTS; attempt += 1) {
    const filePath = path.join(os.tmpdir(), `aiden-cmd-output-${randomUUID()}.log`);
    let handle: fs.FileHandle;
    try {
      handle = await fs.open(
        filePath,
        fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_EXCL,
        0o600,
      );
    } catch (error) {
      if (
        (error as NodeJS.ErrnoException).code === "EEXIST" &&
        attempt + 1 < SPILL_OPEN_MAX_ATTEMPTS
      ) {
        continue;
      }
      throw error;
    }
    try {
      await handle.writeFile(payload);
    } catch (error) {
      await handle.close().catch(() => undefined);
      await fs.unlink(filePath).catch(() => undefined);
      throw error;
    }
    await handle.close();
    return filePath;
  }
  throw new Error("Failed to allocate a unique command output spill file.");
}

/** Best-effort removal for a temp file created by `spillShellOutputToTempFile`. */
export async function cleanupSpilledShellOutput(filePath: string): Promise<void> {
  await fs.unlink(filePath).catch(() => undefined);
}

export interface BoundedShellCommandChunk {
  stream: "stdout" | "stderr";
  text: string;
}

export type BoundedShellOutputChunk = BoundedShellCommandChunk;

export interface BoundedShellCommandOptions {
  command: string;
  cwd: string;
  env: NodeJS.ProcessEnv;
  timeoutMs: number;
  /** Combined stdout and stderr bytes kept; more stops the command. */
  maxOutputBytes: number;
  signal?: AbortSignal;
  /** Written to the command's stdin, which is then closed. Without it stdin is ignored. */
  input?: string;
  /**
   * Optional live output callback invoked with UTF-8 decoded stdout and stderr
   * chunks as data arrives from the child process.
   */
  onOutput?: (chunk: BoundedShellOutputChunk) => void;
  /**
   * Optional streaming callback invoked with UTF-8 decoded stdout/stderr chunks
   * as data arrives, before process exit.
   */
  onChunk?: (chunk: BoundedShellCommandChunk) => void;
  /**
   * When the shell has exited but processes it started still hold its output
   * open (`npm run dev &`), return this long after the exit with
   * `leftoverProcessGroup` and the open streams, and leave them running for the
   * caller to take over. Without it they are stopped after a short drain
   * (`backgroundStopped`).
   */
  releaseLeftoversAfterMs?: number;
  /** Hold a check behind stdin until its group is durably recorded. On completion
   * terminate leftovers and release the record after group cleanup. */
  recordGroup?: (pid: number) => Promise<() => Promise<void>>;
  groupProbe?: ProcessGroupProbe;
  /** Kill the command's group if this process exits while the command still runs. */
  killOnExit?: boolean;
}

export interface BoundedShellCommandResult {
  stdout: string;
  stderr: string;
  exitCode: number | null;
  timedOut: boolean;
  outputLimitExceeded: boolean;
  aborted: boolean;
  /**
   * True when the shell exited but something it started still held the output
   * pipe after the drain window, so that process group was stopped.
   */
  backgroundStopped: boolean;
  /**
   * The shell exited on its own but processes it started are still in its
   * process group (a server started with a trailing `&`). Nothing stops them;
   * the caller decides whether to track them.
   */
  leftoverProcessGroup?: number;
  /**
   * With `releaseLeftoversAfterMs`: the output the leftovers still write to.
   * Both are paused so nothing is lost before the caller attaches; it must
   * read and resume both (or just resume them), or the leftovers block.
   */
  leftoverOutput?: { stdout: Readable; stderr: Readable };
}

// SIGTERM first; anything still in the group a second later gets SIGKILL.
const KILL_GRACE_MS = 1_000;
// A background job that inherited stdout keeps the pipe open after the shell
// exits. Give remaining output this long to arrive, then stop the group.
const PIPE_DRAIN_MS = 1_000;

const groupsKilledOnExit = new Set<number>();
function killGroupsOnExit(): void {
  for (const group of groupsKilledOnExit) {
    try {
      process.kill(-group, "SIGKILL");
    } catch {
      // The group is already gone.
    }
  }
}

/** Ties a group to this process's exit. Returns how to let go of it. */
function killOnExit(group: number): () => void {
  if (groupsKilledOnExit.size === 0) process.on("exit", killGroupsOnExit);
  groupsKilledOnExit.add(group);
  return () => {
    groupsKilledOnExit.delete(group);
    if (groupsKilledOnExit.size === 0) process.removeListener("exit", killGroupsOnExit);
  };
}

/**
 * Runs one shell command in its own process group with a deadline and an
 * output cap. A timeout, the cap or an abort stops the whole group: SIGTERM
 * first, SIGKILL a second later for anything still running. The result waits
 * for that cleanup. When the shell exits but a background job still holds its
 * output pipe, the command settles after a short drain and the group is
 * stopped, instead of waiting for the job or the timeout, unless
 * `releaseLeftoversAfterMs` hands the job to the caller. Used by
 * `run_command`, hooks, and workspace artifact sources and buttons.
 */
export async function runBoundedShellCommand(
  options: BoundedShellCommandOptions,
): Promise<BoundedShellCommandResult> {
  const { signal } = options;
  if (signal?.aborted) {
    // Cancelled before it started: nothing runs.
    return {
      stdout: "",
      stderr: "",
      exitCode: null,
      timedOut: false,
      outputLimitExceeded: false,
      aborted: true,
      backgroundStopped: false,
    };
  }
  const { recordGroup } = options;
  const spawnOptions = {
    cwd: options.cwd,
    detached: process.platform !== "win32",
    env: options.env,
  };
  // On a host crash the pipe closes. An unrecorded shell then exits without
  // evaluating the person's command. Pass the command as an argument verbatim.
  const child = (
    recordGroup
      ? spawn(
          "/bin/sh",
          [
            "-c",
            'IFS= read -r ready && exec /bin/sh -c "$1" </dev/null',
            "aiden-check",
            options.command,
          ],
          { ...spawnOptions, stdio: ["pipe", "pipe", "pipe"] },
        )
      : // stdout and stderr are always pipes; stdin is a pipe only when there is input.
        spawn(options.command, {
          ...spawnOptions,
          shell: true,
          stdio: [options.input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
        })
  ) as ChildProcessByStdio<Writable | null, Readable, Readable>;
  if (options.input !== undefined && !recordGroup && child.stdin) {
    // A command may exit without reading its input; a broken pipe is not an error.
    child.stdin.on("error", () => undefined);
    child.stdin.end(options.input);
  }
  const terminator = createProcessGroupTerminator(child, {
    killGraceMs: KILL_GRACE_MS,
    probe: options.groupProbe,
  });
  const releaseFromExit =
    options.killOnExit && child.pid && process.platform !== "win32"
      ? killOnExit(child.pid)
      : undefined;
  const stdout: Buffer[] = [];
  const stderr: Buffer[] = [];
  const onChunk = options.onChunk;
  const onOutput = options.onOutput;
  const hasOutputListener = Boolean(onChunk || onOutput);
  const stdoutDecoder = hasOutputListener ? new StringDecoder("utf8") : null;
  const stderrDecoder = hasOutputListener ? new StringDecoder("utf8") : null;
  let stdoutFlushed = false;
  let stderrFlushed = false;
  let bytes = 0;
  let timedOut = false;
  let outputLimitExceeded = false;
  let aborted = false;

  const emitChunk = (stream: "stdout" | "stderr", text: string) => {
    if (!hasOutputListener || !text) return;
    if (onChunk) {
      try {
        onChunk({ stream, text });
      } catch {
        // Streaming observer failures must never break command execution or cleanup.
      }
    }
    if (onOutput) {
      try {
        onOutput({ stream, text });
      } catch {
        // Streaming observer failures must never break command execution or cleanup.
      }
    }
  };

  const flushStream = (stream: "stdout" | "stderr") => {
    if (!hasOutputListener || outputLimitExceeded) return;
    if (stream === "stdout") {
      if (stdoutFlushed || !stdoutDecoder) return;
      stdoutFlushed = true;
      const tail = stdoutDecoder.end();
      if (tail) emitChunk("stdout", tail);
      return;
    }
    if (stderrFlushed || !stderrDecoder) return;
    stderrFlushed = true;
    const tail = stderrDecoder.end();
    if (tail) emitChunk("stderr", tail);
  };

  const flushDecoders = () => {
    flushStream("stdout");
    flushStream("stderr");
  };

  const capture =
    (target: Buffer[], stream: "stdout" | "stderr", decoder: StringDecoder | null) =>
    (chunk: Buffer | string) => {
      const value = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      const remaining = Math.max(0, options.maxOutputBytes - bytes);
      if (remaining > 0) {
        const kept = value.subarray(0, remaining);
        target.push(kept);
        if (decoder) {
          const decoded = decoder.write(kept);
          if (decoded) emitChunk(stream, decoded);
        }
      }
      bytes += value.length;
      if (bytes > options.maxOutputBytes && !outputLimitExceeded) {
        outputLimitExceeded = true;
        terminator.terminate();
      }
    };
  const captureStdout = capture(stdout, "stdout", stdoutDecoder);
  const captureStderr = capture(stderr, "stderr", stderrDecoder);
  const onStdoutEnd = () => flushStream("stdout");
  const onStderrEnd = () => flushStream("stderr");
  child.stdout.on("data", captureStdout);
  child.stderr.on("data", captureStderr);
  child.stdout.once("end", onStdoutEnd);
  child.stderr.once("end", onStderrEnd);
  const abort = () => {
    aborted = true;
    terminator.terminate();
  };
  signal?.addEventListener("abort", abort, { once: true });
  const timeout = setTimeout(() => {
    timedOut = true;
    terminator.terminate();
  }, options.timeoutMs);
  timeout.unref?.();
  const stopWatching = () => {
    clearTimeout(timeout);
    signal?.removeEventListener("abort", abort);
  };

  const result = (
    exitCode: number | null,
    extra: Partial<BoundedShellCommandResult>,
  ): BoundedShellCommandResult => {
    if (!extra.leftoverOutput) {
      flushDecoders();
    }
    return {
      stdout: decodeCappedUtf8(Buffer.concat(stdout), outputLimitExceeded),
      stderr: decodeCappedUtf8(Buffer.concat(stderr), outputLimitExceeded),
      exitCode,
      timedOut,
      outputLimitExceeded,
      aborted,
      backgroundStopped: false,
      ...extra,
    };
  };

  let releaseRecord: (() => Promise<void>) | undefined;
  let admissionError: unknown;
  child.stdin?.on("error", () => {
    /* The check was stopped before admission. */
  });
  const admission =
    recordGroup && child.pid
      ? recordGroup(child.pid)
          .then((release) => {
            releaseRecord = release;
            child.stdin?.end(terminator.requested ? undefined : "run\n");
          })
          .catch((error: unknown) => {
            admissionError = error;
            child.stdin?.end();
          })
      : undefined;
  try {
    const releaseAfter =
      recordGroup || process.platform === "win32" ? undefined : options.releaseLeftoversAfterMs;
    if (releaseAfter !== undefined) {
      const released = await waitOrRelease(
        child,
        releaseAfter,
        () => !terminator.requested && processGroupExists(child.pid),
      );
      if (released.kind === "released") {
        child.stdout.off("data", captureStdout);
        child.stderr.off("data", captureStderr);
        child.stdout.off("end", onStdoutEnd);
        child.stderr.off("end", onStderrEnd);
        // Held until whoever takes the leftovers reads or drains them.
        child.stdout.pause();
        child.stderr.pause();
        return result(released.code, {
          leftoverProcessGroup: child.pid,
          leftoverOutput: { stdout: child.stdout, stderr: child.stderr },
        });
      }
      if (released.kind === "closed")
        return result(released.code, leftovers(child.pid, terminator.requested));
      // Nothing left in the group to hand over (or a timeout, the cap or an
      // abort is already stopping it): stop it as without a caller.
      terminator.terminate();
      child.stdout.destroy();
      child.stderr.destroy();
      // The run is over. Waiting for cleanup must not rewrite how it ended.
      stopWatching();
      const stopConfirmed = (await terminator.finished()) !== "cleanup_unconfirmed";
      return result(released.code, {
        backgroundStopped: stopConfirmed && !timedOut && !outputLimitExceeded && !aborted,
      });
    }
    const { code, pipesHeld } = await waitForChildExit(child, {
      drainMs: PIPE_DRAIN_MS,
      onPipesHeld: () => terminator.terminate(),
    });
    if (recordGroup) {
      await admission;
      if (admissionError) throw admissionError;
      if (processGroupExists(child.pid)) terminator.terminate();
    }
    stopWatching();
    const stopConfirmed = (await terminator.finished()) !== "cleanup_unconfirmed";
    return result(code, {
      ...(pipesHeld ? {} : leftovers(child.pid, terminator.requested)),
      // Only a group stopped because of the drain counts; a timeout, the cap or
      // an abort already explains itself.
      backgroundStopped:
        pipesHeld && stopConfirmed && !timedOut && !outputLimitExceeded && !aborted,
    });
  } finally {
    stopWatching();
    // The shell can close before its descendants leave the process group.
    await terminator.finished();
    releaseFromExit?.();
    await admission;
    await releaseRecord?.();
  }
}

/** Processes still in the group after the shell closed its output on its own. */
function leftovers(
  pid: number | undefined,
  terminationRequested: boolean,
): Partial<BoundedShellCommandResult> {
  return !terminationRequested && pid && processGroupExists(pid)
    ? { leftoverProcessGroup: pid }
    : {};
}

type ReleaseOutcome = { kind: "closed" | "held" | "released"; code: number | null };

/**
 * Like `waitForChildExit`, but when the pipes are still held `releaseAfterMs`
 * after the shell exits and `canRelease()` agrees, settles as "released" and
 * leaves the pipes open for the caller.
 */
function waitOrRelease(
  child: ReturnType<typeof spawn>,
  releaseAfterMs: number,
  canRelease: () => boolean,
): Promise<ReleaseOutcome> {
  return new Promise<ReleaseOutcome>((resolve, reject) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const settle = (finish: () => void) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      finish();
    };
    child.once("error", (error) => settle(() => reject(error)));
    child.once("exit", (code) => {
      timer = setTimeout(
        () => settle(() => resolve({ kind: canRelease() ? "released" : "held", code })),
        releaseAfterMs,
      );
    });
    child.once("close", (code) => settle(() => resolve({ kind: "closed", code })));
  });
}
