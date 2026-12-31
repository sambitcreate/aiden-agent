// Live wiring for Linux dictation paste: Electron's clipboard, a PATH probe on
// the real filesystem, and child processes started without a shell.

import { spawn } from "node:child_process";
import { constants as fsConstants, promises as fs } from "node:fs";
import { clipboard, logger } from "../platform.js";
import {
  createLinuxPaster,
  createWaylandClipboardWriter,
  type LinuxPaster,
  type LinuxRunOptions,
  type LinuxRunResult,
} from "./dictation-paste-linux-core.js";

const OUTPUT_LIMIT = 16 * 1024;

export function runLinuxTool(
  file: string,
  args: string[],
  options: LinuxRunOptions,
): Promise<LinuxRunResult> {
  return new Promise((resolve) => {
    let settled = false;
    const timerRef: { current?: ReturnType<typeof setTimeout> } = {};
    const finish = (result: LinuxRunResult) => {
      if (settled) return;
      settled = true;
      if (timerRef.current) clearTimeout(timerRef.current);
      resolve(result);
    };
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(file, args, {
        shell: false,
        env: { ...process.env, ...options.env },
        stdio: ["pipe", "pipe", "pipe"],
      });
    } catch (error) {
      finish({ kind: "spawn-error", error });
      return;
    }
    let stdout = "";
    let stderr = "";
    child.stdout?.on("data", (chunk: Buffer) => {
      if (stdout.length < OUTPUT_LIMIT) stdout += chunk.toString("utf8");
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      if (stderr.length < OUTPUT_LIMIT) stderr += chunk.toString("utf8");
    });
    child.on("error", (error) => finish({ kind: "spawn-error", error }));
    child.on("close", (code) => finish({ kind: "exit", code, stdout, stderr }));
    timerRef.current = setTimeout(() => {
      child.kill("SIGKILL");
      finish({ kind: "timeout" });
    }, options.timeoutMs);
    // A tool that exits early closes the pipe; that shows in its exit status.
    child.stdin?.on("error", () => {});
    child.stdin?.end(options.stdin ?? "");
  });
}

async function isExecutableFile(filePath: string): Promise<boolean> {
  try {
    const stat = await fs.stat(filePath);
    if (!stat.isFile()) return false;
    await fs.access(filePath, fsConstants.X_OK);
    return true;
  } catch {
    return false;
  }
}

async function socketOwner(socketPath: string): Promise<number | null> {
  try {
    const stat = await fs.stat(socketPath);
    return stat.isSocket() ? stat.uid : null;
  } catch {
    return null;
  }
}

/**
 * Run `wl-copy` without hanging on its forked clipboard-serving child:
 * `stdio: ["pipe", "ignore", "ignore"]` avoids inherited stdout/stderr pipes
 * and listening on `exit` (not `close`) resolves as soon as the parent exits.
 * Transcript text is piped only via stdin, never passed in argv.
 */
export function runWlCopy(
  file: string,
  args: string[],
  options: LinuxRunOptions,
): Promise<LinuxRunResult> {
  return new Promise((resolve) => {
    let settled = false;
    const timerRef: { current?: ReturnType<typeof setTimeout> } = {};
    const finish = (result: LinuxRunResult) => {
      if (settled) return;
      settled = true;
      if (timerRef.current) clearTimeout(timerRef.current);
      resolve(result);
    };
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(file, args, {
        shell: false,
        env: { ...process.env, ...options.env },
        stdio: ["pipe", "ignore", "ignore"],
      });
    } catch (error) {
      finish({ kind: "spawn-error", error });
      return;
    }
    child.on("error", (error) => finish({ kind: "spawn-error", error }));
    child.on("exit", (code) => finish({ kind: "exit", code, stdout: "", stderr: "" }));
    timerRef.current = setTimeout(() => {
      child.kill("SIGKILL");
      finish({ kind: "timeout" });
    }, options.timeoutMs);
    child.stdin?.on("error", () => {});
    child.stdin?.end(options.stdin ?? "");
  });
}

let paster: LinuxPaster | null = null;

export function linuxPaster(): LinuxPaster {
  paster ??= createLinuxPaster({
    env: () => process.env,
    isExecutableFile,
    run: runLinuxTool,
    readClipboard: (kind) => clipboard.readText(kind),
    writeClipboard: createWaylandClipboardWriter({
      env: () => process.env,
      isExecutableFile,
      runWlCopy,
      fallbackWrite: (text, kind) => clipboard.writeText(text, kind),
      log: (message, detail) => logger.warn("dictation", message, detail),
    }),
    socketOwner,
    uid: () => process.getuid?.() ?? -1,
    now: () => Date.now(),
    sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
    setTimer: (callback, ms) => setTimeout(callback, ms),
    clearTimer: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>),
    log: (message, detail) => logger.warn("dictation", message, detail),
  });
  return paster;
}
