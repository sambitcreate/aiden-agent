import { spawn } from "node:child_process";
import { constants } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { isPathInside } from "../shared/path-containment.js";
import {
  createProcessGroupTerminator,
  decodeCappedUtf8,
  waitForChildExit,
  type ProcessGroupProbe,
} from "../shared/process-group.js";
import { agentShellCommandEnvironment } from "./agent-command-environment.js";
import { AIDEN_DIR_NAME, aidenConfigDir } from "./aiden-config-dir.js";
import { validateScriptName } from "./schedule-store-core.js";
import {
  normalizeScheduledScriptBinding,
  SCRIPT_REVIEW_REQUIRED,
  type ScheduledScriptBinding,
  type ScheduledScriptIdentity,
} from "./schedule-script-policy.js";

const SCRIPT_TIMEOUT_MS = 60_000;
const SCRIPT_OUTPUT_LIMIT = 1024 * 1024;
const KILL_GRACE_MS = 1_000;
// How long the output pipes may stay open after the script exits (a background
// job inherited them) before the group is stopped.
const PIPE_DRAIN_MS = 1_000;

/**
 * Script roots, workspace first. An explicitly injected home wins over
 * AIDEN_CONFIG_DIR so tests stay hermetic; the default path honours the override
 * so redirecting the config directory moves scripts along with it.
 */
function scriptRoots(input: { workspaceRoot?: string; homeDirectory?: string }): string[] {
  const globalRoot =
    input.homeDirectory === undefined
      ? aidenConfigDir()
      : path.join(input.homeDirectory, AIDEN_DIR_NAME);
  return [
    input.workspaceRoot ? path.join(input.workspaceRoot, AIDEN_DIR_NAME, "scripts") : undefined,
    path.join(globalRoot, "scripts"),
  ].filter((value): value is string => Boolean(value));
}

export interface ScriptProcessResult {
  stdout: string;
  stderr: string;
  exitCode: number | null;
  signal: NodeJS.Signals | null;
  timedOut: boolean;
  outputLimitExceeded: boolean;
  aborted: boolean;
  /**
   * True when the script exited but something it started still held its output
   * a second later, so that process group was stopped.
   */
  backgroundStopped: boolean;
}

async function existingScriptInRoot(root: string, script: string): Promise<string | null> {
  const candidate = path.join(root, script);
  try {
    const [realRoot, realCandidate] = await Promise.all([
      fs.realpath(root),
      fs.realpath(candidate),
    ]);
    if (!isPathInside(realRoot, realCandidate)) {
      throw new Error(`Script "${script}" resolves outside ${root}.`);
    }
    const stat = await fs.stat(realCandidate);
    if (!stat.isFile()) throw new Error(`Script "${script}" is not a regular file.`);
    return realCandidate;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
}

export async function resolveScheduledScript(input: {
  script: string;
  workspaceRoot?: string;
  homeDirectory?: string;
}): Promise<string> {
  const script = validateScriptName(input.script);
  const roots = scriptRoots(input);
  for (const root of roots) {
    const resolved = await existingScriptInRoot(root, script);
    if (resolved) return resolved;
  }
  throw new Error(
    `Script "${script}" was not found in ${roots.map((root) => path.join(root, script)).join(" or ")}.`,
  );
}

async function captureIdentity(
  value: string,
  directory: boolean,
): Promise<ScheduledScriptIdentity> {
  let canonical: string;
  let stat: Awaited<ReturnType<typeof fs.stat>> & { dev: bigint; ino: bigint };
  try {
    canonical = await fs.realpath(value);
    stat = await fs.stat(canonical, { bigint: true });
  } catch {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  if (directory ? !stat.isDirectory() : !stat.isFile()) throw new Error(SCRIPT_REVIEW_REQUIRED);
  return { path: canonical, device: stat.dev.toString(), inode: stat.ino.toString() };
}

async function assertIdentity(
  expected: ScheduledScriptIdentity,
  directory: boolean,
): Promise<void> {
  const current = await captureIdentity(expected.path, directory);
  if (
    current.path !== expected.path ||
    current.device !== expected.device ||
    current.inode !== expected.inode
  ) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
}

/** Capture before displaying consent. Never resolve the basename again after consent. */
export async function bindScheduledScript(input: {
  script: string;
  workspaceRoot?: string;
  homeDirectory?: string;
}): Promise<ScheduledScriptBinding> {
  const name = validateScriptName(input.script);
  const roots = scriptRoots(input);
  for (let index = 0; index < roots.length; index++) {
    const selected = await existingScriptInRoot(roots[index]!, name);
    if (!selected) continue;
    const binding: ScheduledScriptBinding = {
      version: 1,
      environment: "agent-shell-v1",
      location: input.workspaceRoot && index === 0 ? "workspace" : "global",
      selection: path.resolve(roots[index]!, name),
      root: await captureIdentity(roots[index]!, true),
      file: await captureIdentity(selected, false),
      ...(input.workspaceRoot
        ? { workspace: await captureIdentity(input.workspaceRoot, true) }
        : {}),
    };
    await assertScheduledScriptBinding(binding, input.workspaceRoot ?? null, name);
    return binding;
  }
  throw new Error(`Script "${name}" was not found in an allowed .aiden/scripts folder.`);
}

export async function assertScheduledScriptBinding(
  value: ScheduledScriptBinding | undefined,
  workspaceRoot?: string | null,
  expectedScript?: string,
): Promise<void> {
  const binding = normalizeScheduledScriptBinding(value);
  if (!binding) throw new Error(SCRIPT_REVIEW_REQUIRED);
  if (expectedScript !== undefined && path.basename(binding.selection) !== expectedScript) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  if (workspaceRoot === null && binding.workspace !== undefined) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  if (typeof workspaceRoot === "string") {
    const realWorkspace = await fs.realpath(workspaceRoot).catch(() => undefined);
    if (!binding.workspace || realWorkspace !== binding.workspace.path) {
      throw new Error(SCRIPT_REVIEW_REQUIRED);
    }
  }
  const realSelectionDir = await fs
    .realpath(path.dirname(binding.selection))
    .catch(() => undefined);
  const realSelection = await fs.realpath(binding.selection).catch(() => undefined);
  if (realSelectionDir !== binding.root.path || realSelection !== binding.file.path) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  await assertIdentity(binding.root, true);
  if (binding.workspace) await assertIdentity(binding.workspace, true);
  await assertIdentity(binding.file, false);
  const realFile = await fs.realpath(binding.file.path).catch(() => undefined);
  if (!realFile || !isPathInside(binding.root.path, realFile)) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
}

/**
 * Copy only the opened entry into a private run directory. Sibling symlinks
 * retain ordinary relative imports without reopening the selected entry.
 * Dependencies remain mutable. The entry's filename identifies the run copy.
 */
async function snapshotEntry(
  binding: ScheduledScriptBinding,
): Promise<{ file: string; cleanup(): Promise<void> }> {
  await assertScheduledScriptBinding(binding);
  let handle: fs.FileHandle;
  try {
    handle = await fs.open(
      binding.file.path,
      constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK,
    );
  } catch {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  let temporary: string | undefined;
  try {
    const stat = await handle.stat({ bigint: true });
    if (
      !stat.isFile() ||
      stat.dev.toString() !== binding.file.device ||
      stat.ino.toString() !== binding.file.inode
    ) {
      throw new Error(SCRIPT_REVIEW_REQUIRED);
    }
    await assertScheduledScriptBinding(binding);
    const limit = 2 * 1024 * 1024;
    const bytes = Buffer.alloc(limit + 1);
    let length = 0;
    while (length < bytes.length) {
      const read = await handle.read(bytes, length, bytes.length - length, length);
      if (!read.bytesRead) break;
      length += read.bytesRead;
    }
    if (length > limit) throw new Error("Scheduled scripts must be at most 2 MB.");
    temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-script-run-"));
    await fs.chmod(temporary, 0o700);
    const mirror = path.join(temporary, "root");
    await fs.mkdir(mirror, { mode: 0o700 });
    const directory = path.dirname(binding.file.path);
    // Keep the mirror within the approved workspace or global config tree.
    // Enumerating system ancestors such as /tmp is both unnecessary and unbounded.
    const anchor =
      binding.workspace && isPathInside(binding.workspace.path, binding.file.path)
        ? binding.workspace.path
        : path.dirname(binding.root.path);
    const parts = path.relative(anchor, directory).split(path.sep).filter(Boolean);
    if (parts.length > 64) throw new Error("The script path exceeds the safe run-directory depth.");
    let source = anchor;
    let target = mirror;
    let entries = 0;
    for (let depth = 0; depth <= parts.length; depth++) {
      const child = depth < parts.length ? parts[depth]! : path.basename(binding.file.path);
      const listing = await fs.opendir(source);
      for await (const entry of listing) {
        if (++entries > 8192) {
          throw new Error(
            "The script's relative-import layout exceeds the safe run-directory budget.",
          );
        }
        if (entry.name !== child) {
          await fs.symlink(path.join(source, entry.name), path.join(target, entry.name));
        }
      }
      if (depth < parts.length) {
        source = path.join(source, child);
        target = path.join(target, child);
        await fs.mkdir(target, { mode: 0o700 });
      }
    }
    const file = path.join(target, path.basename(binding.file.path));
    await fs.writeFile(file, bytes.subarray(0, length), { flag: "wx", mode: 0o700 });
    const runDirectory = temporary;
    return { file, cleanup: () => fs.rm(runDirectory, { recursive: true, force: true }) };
  } catch (error) {
    if (temporary) await fs.rm(temporary, { recursive: true, force: true });
    throw error;
  } finally {
    await handle.close();
  }
}

export interface BoundScriptRunOptions {
  cwd: string;
  timeoutMs?: number;
  outputLimit?: number;
  signal?: AbortSignal;
  groupProbe?: ProcessGroupProbe;
  /** Extra variables on top of the agent environment (a watch's AIDEN_CHECK_STATE). */
  env?: Readonly<Record<string, string>>;
}

export async function runBoundScheduledScript(
  binding: ScheduledScriptBinding | undefined,
  options: BoundScriptRunOptions,
  /** Deterministic handoff seam: changes to the original cannot change the copied entry. */
  beforeSpawn?: () => void | Promise<void>,
): Promise<ScriptProcessResult> {
  if (!binding) throw new Error(SCRIPT_REVIEW_REQUIRED);
  if (options.signal?.aborted) {
    return {
      stdout: "",
      stderr: "",
      exitCode: null,
      signal: null,
      timedOut: false,
      outputLimitExceeded: false,
      aborted: true,
      backgroundStopped: false,
    };
  }
  const snapshot = await snapshotEntry(binding);
  try {
    await assertScheduledScriptBinding(binding);
    await beforeSpawn?.();
    return await runScheduledScript(snapshot.file, options);
  } finally {
    await snapshot.cleanup();
  }
}

export async function listScheduledScripts(input: {
  workspaceRoot?: string;
  homeDirectory?: string;
}): Promise<string[]> {
  const roots = scriptRoots(input);
  const names = new Set<string>();
  for (const root of roots) {
    try {
      const entries = await fs.readdir(root, { withFileTypes: true, encoding: "utf-8" });
      for (const entry of entries) {
        if (names.has(entry.name)) continue;
        try {
          validateScriptName(entry.name);
          if (await existingScriptInRoot(root, entry.name)) names.add(entry.name);
        } catch {
          // Do not expose symlink escapes or other invalid entries in the picker.
        }
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
  }
  return [...names].sort((left, right) => left.localeCompare(right));
}

function scriptCommand(scriptPath: string): { command: string; args: string[] } {
  switch (path.extname(scriptPath).toLowerCase()) {
    case ".sh":
    case ".bash":
      return { command: "/bin/bash", args: [scriptPath] };
    case ".js":
    case ".mjs":
    case ".cjs":
      return { command: "node", args: [scriptPath] };
    case ".py":
      return { command: "python3", args: [scriptPath] };
    default:
      return { command: scriptPath, args: [] };
  }
}

/**
 * Runs a schedule's script in its own process group with a deadline and an
 * output cap. A timeout, the cap or an abort stops the whole group (SIGTERM,
 * then SIGKILL), and the result waits for that cleanup. The script gets the
 * same environment as `run_command`: the agent PATH, without Aiden's own
 * credentials.
 */
export async function runScheduledScript(
  scriptPath: string,
  options: {
    cwd: string;
    timeoutMs?: number;
    outputLimit?: number;
    signal?: AbortSignal;
    groupProbe?: ProcessGroupProbe;
    /** Extra variables on top of the agent environment (a watch's AIDEN_CHECK_STATE). */
    env?: Readonly<Record<string, string>>;
  },
): Promise<ScriptProcessResult> {
  const { command, args } = scriptCommand(scriptPath);
  const timeoutMs = options.timeoutMs ?? SCRIPT_TIMEOUT_MS;
  const outputLimit = options.outputLimit ?? SCRIPT_OUTPUT_LIMIT;
  if (options.signal?.aborted) {
    return {
      stdout: "",
      stderr: "",
      exitCode: null,
      signal: null,
      timedOut: false,
      outputLimitExceeded: false,
      aborted: true,
      backgroundStopped: false,
    };
  }
  const child = spawn(command, args, {
    cwd: options.cwd,
    detached: process.platform !== "win32",
    env: options.env
      ? { ...agentShellCommandEnvironment(), ...options.env }
      : agentShellCommandEnvironment(),
    shell: false,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const terminator = createProcessGroupTerminator(child, {
    killGraceMs: KILL_GRACE_MS,
    probe: options.groupProbe,
  });
  const stdout: Buffer[] = [];
  const stderr: Buffer[] = [];
  let bytes = 0;
  let timedOut = false;
  let outputLimitExceeded = false;
  let aborted = false;

  const capture = (target: Buffer[]) => (chunk: Buffer | string) => {
    const value = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    const remaining = Math.max(0, outputLimit - bytes);
    if (remaining > 0) target.push(value.subarray(0, remaining));
    bytes += value.length;
    if (bytes > outputLimit && !outputLimitExceeded) {
      outputLimitExceeded = true;
      terminator.terminate();
    }
  };
  child.stdout.on("data", capture(stdout));
  child.stderr.on("data", capture(stderr));
  const abort = () => {
    aborted = true;
    terminator.terminate();
  };
  options.signal?.addEventListener("abort", abort, { once: true });
  const timeout = setTimeout(() => {
    timedOut = true;
    terminator.terminate();
  }, timeoutMs);
  timeout.unref?.();
  const stopWatching = () => {
    clearTimeout(timeout);
    options.signal?.removeEventListener("abort", abort);
  };

  try {
    const { code, signal, pipesHeld } = await waitForChildExit(child, {
      drainMs: PIPE_DRAIN_MS,
      onPipesHeld: () => terminator.terminate(),
    });
    // The run is over. Waiting for cleanup must not rewrite how it ended.
    stopWatching();
    const stopConfirmed = (await terminator.finished()) !== "cleanup_unconfirmed";
    return {
      stdout: decodeCappedUtf8(Buffer.concat(stdout), outputLimitExceeded),
      stderr: decodeCappedUtf8(Buffer.concat(stderr), outputLimitExceeded),
      exitCode: code,
      signal,
      timedOut,
      outputLimitExceeded,
      aborted,
      backgroundStopped:
        pipesHeld && stopConfirmed && !timedOut && !outputLimitExceeded && !aborted,
    };
  } finally {
    stopWatching();
    await terminator.finished();
  }
}
