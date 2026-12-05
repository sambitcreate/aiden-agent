// Electron 43 Fuse-Safe & Node 22 `--permission`-Safe Workflow Script Process Transport
// (Track D, Slice D2).
//
// Strictly Electron-free at import time (Electron's `utilityProcess` is imported lazily
// ONLY when `transport: "electron"` is explicitly selected):
// - Desktop (`RunAsNode: false`, `OnlyLoadAppFromAsar: true`): spawns bundled
//   `build/main/workflow-script-host.cjs` (inside `app.asar` when packaged) via
//   `utilityProcess.fork(..., { env: {}, cwd: bundleDir, serviceName: "aiden-workflow-script",
//   stdio: "pipe", allowLoadingUnsignedLibraries: false })`.
// - `aiden serve` (`packages/cli`) / Node tests: spawns the exact same bundled
//   `workflow-script-host.cjs` via `child_process.fork` with Node 22
//   `--permission --allow-worker --allow-fs-read=<realBundleDir>` and `env: {}`.
// - Captures OS process identity (`ps -p <pid> -o lstart= -o command=`) for PID-reuse-safe
//   `killHard()` and `hasExited()` verification (reused by Slice D3 pre-resume checks).

import { randomUUID } from "node:crypto";
import { execFile, fork as forkChildProcess, type ChildProcess } from "node:child_process";
import { existsSync, realpathSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import type {
  WorkflowScriptHostInboundFrame,
  WorkflowScriptHostOutboundFrame,
} from "./workflow-script-worker.js";

export interface WorkflowScriptProcessHandle {
  readonly pid: number | undefined;
  readonly launchToken: string;
  isLaunchVerified(): boolean;
  postMessage(frame: WorkflowScriptHostInboundFrame): void;
  terminate(): boolean;
  killHard(): Promise<void>;
  hasExited(): Promise<boolean>;
  onMessage(listener: (frame: WorkflowScriptHostOutboundFrame) => void): () => void;
  onExit(listener: (code: number | null) => void): () => void;
  onError(listener: (error: Error) => void): () => void;
  stderrDiagnostic(): string | undefined;
}

export type WorkflowScriptProcessTransportMode = "auto" | "electron" | "node";

export interface LaunchWorkflowScriptProcessOptions {
  readonly transport?: WorkflowScriptProcessTransportMode;
  /** Optional explicit path to bundled `workflow-script-host.cjs`. */
  readonly bundlePath?: string;
  /** Startup readiness timeout in ms (default 10_000). */
  readonly readyTimeoutMs?: number;
  readonly signal?: AbortSignal;
}

export type LaunchWorkflowScriptProcess = (
  options?: LaunchWorkflowScriptProcessOptions,
) => Promise<WorkflowScriptProcessHandle>;

type OwnedProcessIdentityResult =
  | { readonly kind: "found"; readonly identity: string }
  | { readonly kind: "missing" }
  | { readonly kind: "indeterminate" };

const MAX_STDERR_CHARS = 2_048;

function readProcessTable(pid: number): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      "ps",
      ["-p", String(pid), "-o", "lstart=", "-o", "command="],
      { encoding: "utf8", timeout: 1_000, maxBuffer: 16 * 1024 },
      (error, stdout) => (error ? reject(error) : resolve(stdout)),
    );
  });
}

async function readOwnedProcessIdentity(
  pid: number | undefined,
): Promise<OwnedProcessIdentityResult> {
  if (typeof pid !== "number" || !Number.isSafeInteger(pid) || pid <= 1) {
    return { kind: "indeterminate" };
  }
  try {
    process.kill(pid, 0);
  } catch (error) {
    if (
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      (error as { code?: unknown }).code === "ESRCH"
    ) {
      return { kind: "missing" };
    }
  }
  if (process.platform !== "darwin" && process.platform !== "linux") {
    return { kind: "indeterminate" };
  }
  try {
    const identity = (await readProcessTable(pid)).trim();
    return identity ? { kind: "found", identity } : { kind: "indeterminate" };
  } catch {
    return { kind: "indeterminate" };
  }
}

/**
 * Locate the bundled `workflow-script-host.cjs` across Desktop dev/asar (`build/main/`),
 * CLI bundle (`dist/app/`), and local repository builds.
 */
export function resolveWorkflowScriptHostBundlePath(explicitPath?: string): string {
  if (explicitPath) {
    if (!existsSync(explicitPath)) {
      throw new Error(`Workflow script host bundle not found at ${explicitPath}.`);
    }
    return explicitPath;
  }
  const moduleDir = path.dirname(fileURLToPath(import.meta.url));
  const candidates = [
    // Packaged Electron (app.asar/build/main) or dev Electron (build/main) or CLI dist/app
    path.join(moduleDir, "workflow-script-host.cjs"),
    path.resolve(moduleDir, "..", "workflow-script-host.cjs"),
    // Running from TypeScript source in unit tests / dev tools
    path.resolve(moduleDir, "..", "..", "..", "build", "main", "workflow-script-host.cjs"),
    path.resolve(
      moduleDir,
      "..",
      "..",
      "..",
      "packages",
      "cli",
      "dist",
      "app",
      "workflow-script-host.cjs",
    ),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate)) return candidate;
  }
  throw new Error(
    "Workflow script host bundle (workflow-script-host.cjs) is missing. Build Electron (`npm run build:electron`) or CLI (`npm run cli:build`) first.",
  );
}

export function captureWorkflowStderr(
  stream: NodeJS.ReadableStream | null | undefined,
): () => string | undefined {
  let buf = "";
  stream?.on("data", (chunk: Buffer | string) => {
    if (buf.length >= MAX_STDERR_CHARS) return;
    const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
    buf += text.slice(0, MAX_STDERR_CHARS - buf.length);
  });
  return () => (buf.trim().length > 0 ? buf.trim() : undefined);
}

export function resolveRealWorkflowSpawnCwd(entryPath: string): string {
  let current = path.dirname(entryPath);
  for (let i = 0; i < 12; i += 1) {
    if (!current.includes(".asar")) {
      try {
        if (statSync(current).isDirectory()) return current;
      } catch {
        // Keep walking up.
      }
    }
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return tmpdir();
}

export function createWorkflowScriptProcessHandle(input: {
  readonly getPid: () => number | undefined;
  readonly launchToken: string;
  readonly initialLaunchIdentity?: string;
  readonly post: (frame: WorkflowScriptHostInboundFrame) => void;
  readonly softKill: () => boolean;
  readonly onRawMessage: (cb: (raw: unknown) => void) => () => void;
  readonly onRawExit: (cb: (code: number | null) => void) => () => void;
  readonly onRawError: (cb: (err: Error) => void) => () => void;
  readonly getStderr: () => string | undefined;
}): WorkflowScriptProcessHandle & { readonly captureLaunchIdentity: () => Promise<void> } {
  let exited = false;
  let launchVerified = false;
  let launchIdentity = input.initialLaunchIdentity;
  const messageListeners = new Set<(frame: WorkflowScriptHostOutboundFrame) => void>();
  const exitListeners = new Set<(code: number | null) => void>();
  const errorListeners = new Set<(error: Error) => void>();

  const captureLaunchIdentity = async (): Promise<void> => {
    if (launchIdentity || exited) return;
    const pid = input.getPid();
    if (typeof pid !== "number") return;
    const res = await readOwnedProcessIdentity(pid);
    if (res.kind === "found" && !launchIdentity) {
      launchIdentity = res.identity;
    }
  };

  input.onRawExit((code) => {
    exited = true;
    for (const listener of exitListeners) listener(code);
  });

  input.onRawError((err) => {
    for (const listener of errorListeners) listener(err);
  });

  input.onRawMessage((raw) => {
    if (!raw || typeof raw !== "object") return;
    const frame = raw as WorkflowScriptHostOutboundFrame;
    if (frame.type === "ready" && frame.launchToken === input.launchToken) {
      launchVerified = true;
      void captureLaunchIdentity();
    }
    for (const listener of messageListeners) listener(frame);
  });

  return {
    get pid() {
      return input.getPid();
    },
    launchToken: input.launchToken,
    captureLaunchIdentity,
    isLaunchVerified: () => launchVerified,
    postMessage(frame) {
      if (exited) return;
      input.post(frame);
    },
    terminate() {
      if (exited) return true;
      return input.softKill();
    },
    async killHard() {
      if (exited) return;
      const pid = input.getPid();
      if (!launchIdentity || typeof pid !== "number") {
        input.softKill();
        return;
      }
      const current = await readOwnedProcessIdentity(pid);
      if (exited || current.kind === "missing") return;
      if (current.kind === "found" && current.identity !== launchIdentity) {
        return; // PID recycled by OS; never SIGKILL a foreign process.
      }
      if (current.kind === "indeterminate") {
        throw new Error("Could not verify workflow script process identity before SIGKILL.");
      }
      try {
        process.kill(pid, "SIGKILL");
      } catch (error) {
        if (
          !(
            typeof error === "object" &&
            error !== null &&
            "code" in error &&
            (error as { code?: unknown }).code === "ESRCH"
          )
        ) {
          throw error;
        }
      }
    },
    async hasExited() {
      if (exited) return true;
      const current = await readOwnedProcessIdentity(input.getPid());
      if (exited || current.kind === "missing") return true;
      if (current.kind === "indeterminate") {
        throw new Error("Could not verify workflow script process termination.");
      }
      if (!launchIdentity) {
        return false;
      }
      return current.identity !== launchIdentity;
    },
    onMessage(listener) {
      messageListeners.add(listener);
      return () => messageListeners.delete(listener);
    },
    onExit(listener) {
      exitListeners.add(listener);
      return () => exitListeners.delete(listener);
    },
    onError(listener) {
      errorListeners.add(listener);
      return () => errorListeners.delete(listener);
    },
    stderrDiagnostic: input.getStderr,
  };
}

export async function waitForWorkflowScriptHostReady(
  handle: WorkflowScriptProcessHandle,
  readyTimeoutMs: number,
  signal?: AbortSignal,
): Promise<WorkflowScriptProcessHandle> {
  if (handle.isLaunchVerified()) return handle;
  return new Promise<WorkflowScriptProcessHandle>((resolve, reject) => {
    let settled = false;
    const cleanup = () => {
      clearTimeout(timer);
      offMessage();
      offExit();
      offError();
      signal?.removeEventListener("abort", onAbort);
    };
    const fail = (error: Error) => {
      if (settled) return;
      settled = true;
      cleanup();
      void handle.killHard().catch(() => {
        handle.terminate();
      });
      reject(error);
    };
    const onAbort = () =>
      fail(
        signal?.reason instanceof Error
          ? signal.reason
          : new Error("Workflow script launch cancelled."),
      );
    if (signal?.aborted) {
      onAbort();
      return;
    }
    signal?.addEventListener("abort", onAbort, { once: true });

    const offMessage = handle.onMessage((frame) => {
      if (frame.type === "ready" && frame.launchToken === handle.launchToken) {
        if (settled) return;
        settled = true;
        cleanup();
        resolve(handle);
      }
    });
    const offExit = handle.onExit((code) => {
      const diag = handle.stderrDiagnostic();
      fail(
        new Error(
          `Workflow script host exited before ready (code ${code ?? "null"})${diag ? `: ${diag}` : ""}.`,
        ),
      );
    });
    const offError = handle.onError((err) => fail(err));
    const timer = setTimeout(() => {
      fail(new Error(`Workflow script host did not become ready within ${readyTimeoutMs}ms.`));
    }, readyTimeoutMs);
    timer.unref?.();
  });
}

/**
 * Launch the workflow script host via Node 22 `child_process.fork` with
 * `--permission --allow-worker --allow-fs-read=<realBundleDir>` and `env: {}`.
 */
export async function launchNodeWorkflowScriptProcess(
  options: LaunchWorkflowScriptProcessOptions = {},
): Promise<WorkflowScriptProcessHandle> {
  const entry = resolveWorkflowScriptHostBundlePath(options.bundlePath);
  const realEntry = realpathSync(entry);
  const realBundleDir = path.dirname(realEntry);
  const launchToken = randomUUID();
  const child: ChildProcess = forkChildProcess(
    realEntry,
    [`--aiden-workflow-launch=${launchToken}`],
    {
      env: {},
      cwd: realBundleDir,
      stdio: ["ignore", "pipe", "pipe", "ipc"],
      execArgv: ["--permission", "--allow-worker", `--allow-fs-read=${realBundleDir}`],
    },
  );
  const getStderr = captureWorkflowStderr(child.stderr);
  const identityRes = await readOwnedProcessIdentity(child.pid);
  const launchIdentity = identityRes.kind === "found" ? identityRes.identity : undefined;
  const handle = createWorkflowScriptProcessHandle({
    getPid: () => child.pid,
    launchToken,
    initialLaunchIdentity: launchIdentity,
    post: (frame) => {
      if (child.connected) child.send(frame);
    },
    softKill: () => child.kill("SIGTERM"),
    onRawMessage: (cb) => {
      child.on("message", cb);
      return () => child.off("message", cb);
    },
    onRawExit: (cb) => {
      child.on("exit", cb);
      return () => child.off("exit", cb);
    },
    onRawError: (cb) => {
      child.on("error", cb);
      return () => child.off("error", cb);
    },
    getStderr,
  });
  const ready = await waitForWorkflowScriptHostReady(
    handle,
    options.readyTimeoutMs ?? 10_000,
    options.signal,
  );
  await handle.captureLaunchIdentity();
  return ready;
}

/**
 * Default Electron-free launcher (Node 22 `--permission` fork).
 * Desktop passes `launchElectronWorkflowScriptProcess` from
 * `workflow-script-process-electron.ts` via `SubagentSupervisorInput`.
 */
export async function launchWorkflowScriptProcess(
  options: LaunchWorkflowScriptProcessOptions = {},
): Promise<WorkflowScriptProcessHandle> {
  return launchNodeWorkflowScriptProcess(options);
}
