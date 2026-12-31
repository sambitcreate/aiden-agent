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
import { fork as forkChildProcess, type ChildProcess } from "node:child_process";
import { existsSync, realpathSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import {
  attachBoundedSubagentStdio,
  createOwnedProcessLifecycle,
  readOwnedProcessIdentity,
} from "./subagent-owned-process.js";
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
  readonly onReady?: () => void;
}): WorkflowScriptProcessHandle & { readonly captureLaunchIdentity: () => Promise<void> } {
  let launchVerified = false;
  const messageListeners = new Set<(frame: WorkflowScriptHostOutboundFrame) => void>();
  const exitListeners = new Set<(code: number | null) => void>();
  const errorListeners = new Set<(error: Error) => void>();

  const lifecycle = createOwnedProcessLifecycle({
    getPid: input.getPid,
    initialLaunchIdentity: input.initialLaunchIdentity,
    onMissingIdentityKillHard: {
      mode: "soft-kill",
      softKill: input.softKill,
    },
    onMissingIdentityHasExited: {
      mode: "return-false",
    },
    indeterminateKillHardErrorMessage:
      "Could not verify workflow script process identity before SIGKILL.",
    indeterminateHasExitedErrorMessage: "Could not verify workflow script process termination.",
  });

  const captureLaunchIdentity = async (): Promise<void> => {
    await lifecycle.captureLaunchIdentity();
  };

  input.onRawExit((code) => {
    lifecycle.markExited();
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
      input.onReady?.();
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
      if (lifecycle.isExited()) return;
      input.post(frame);
    },
    terminate() {
      if (lifecycle.isExited()) return true;
      return input.softKill();
    },
    killHard() {
      return lifecycle.killHard();
    },
    hasExited() {
      return lifecycle.hasExited();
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
  const stdio = attachBoundedSubagentStdio(child);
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
    getStderr: () => stdio.text(),
    onReady: () => stdio.stop(),
  });
  const ready = await waitForWorkflowScriptHostReady(
    handle,
    options.readyTimeoutMs ?? 10_000,
    options.signal,
  );
  stdio.stop();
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
