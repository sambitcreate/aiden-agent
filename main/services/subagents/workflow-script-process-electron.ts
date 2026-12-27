// Electron 43 Fuse-Safe `utilityProcess.fork` Launcher for Workflow Scripts
// (Track D, Slice D2, Desktop-only adapter).
//
// Kept separate from Electron-free `workflow-script-process.ts` so `packages/cli`
// (`aiden serve` & durable Bots) never pulls `"electron"` into its import graph.

import { randomUUID } from "node:crypto";
import { utilityProcess } from "electron";
import { attachBoundedSubagentStdio } from "./subagent-owned-process.js";
import {
  createWorkflowScriptProcessHandle,
  resolveRealWorkflowSpawnCwd,
  resolveWorkflowScriptHostBundlePath,
  waitForWorkflowScriptHostReady,
  type LaunchWorkflowScriptProcessOptions,
  type WorkflowScriptProcessHandle,
} from "./workflow-script-process.js";

/**
 * Launch the bundled `workflow-script-host.cjs` via Electron 43's `utilityProcess.fork`
 * (compatible with `RunAsNode: false` and `OnlyLoadAppFromAsar: true`).
 */
export async function launchElectronWorkflowScriptProcess(
  options: LaunchWorkflowScriptProcessOptions = {},
): Promise<WorkflowScriptProcessHandle> {
  const entry = resolveWorkflowScriptHostBundlePath(options.bundlePath);
  const spawnCwd = resolveRealWorkflowSpawnCwd(entry);
  const launchToken = randomUUID();
  const child = utilityProcess.fork(entry, [`--aiden-workflow-launch=${launchToken}`], {
    env: {},
    cwd: spawnCwd,
    serviceName: "aiden-workflow-script",
    stdio: "pipe",
    allowLoadingUnsignedLibraries: false,
  });
  const stdio = attachBoundedSubagentStdio(child);
  const handle = createWorkflowScriptProcessHandle({
    getPid: () => child.pid,
    launchToken,
    post: (frame) => child.postMessage(frame),
    softKill: () => child.kill(),
    onRawMessage: (cb) => {
      child.on("message", cb);
      return () => child.off("message", cb);
    },
    onRawExit: (cb) => {
      child.on("exit", cb);
      return () => child.off("exit", cb);
    },
    onRawError: (cb) => {
      const handler = (type: string, location: string) =>
        cb(new Error(`Workflow script UtilityProcess ${type} at ${location}.`));
      child.on("error", handler);
      return () => child.off("error", handler);
    },
    getStderr: () => stdio.text(),
    onReady: () => stdio.stop(),
  });
  child.once("spawn", () => {
    void handle.captureLaunchIdentity();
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
