import { Buffer } from "node:buffer";
import { spawn, spawnSync } from "node:child_process";
import console from "node:console";
import { readdirSync, readFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import path from "node:path";
import process from "node:process";
import { clearTimeout, setTimeout } from "node:timers";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

export const STATIC_VERIFICATION_GATES = [
  "test:ci-policy",
  "format:check",
  "type-check",
  "type-check:e2e",
  "type-check:cli",
  "check:rust",
  "lint",
  "check:aiden-rules",
  "check:frozen-migrations",
  "check:knip",
];

// Schedule the slowest independent gates first so they overlap with shorter checks.
const DEFAULT_SCHEDULE_PRIORITY = new Map([
  ["type-check", 0],
  ["lint", 1],
  ["type-check:e2e", 2],
  ["type-check:cli", 3],
  ["check:rust", 4],
  ["check:knip", 5],
  ["test:ci-policy", 6],
  ["check:aiden-rules", 7],
  ["check:frozen-migrations", 8],
  ["format:check", 9],
]);

export function resolveConcurrency({
  gateCount,
  env = process.env,
  cpuCount = availableParallelism(),
} = {}) {
  const maxGates = Math.max(1, gateCount ?? STATIC_VERIFICATION_GATES.length);
  const rawOverride = String(env.AIDEN_VERIFY_STATIC_CONCURRENCY ?? "").trim();
  if (/^[1-9]\d*$/u.test(rawOverride)) {
    return Math.min(maxGates, Number.parseInt(rawOverride, 10));
  }
  return Math.max(1, Math.min(3, cpuCount, maxGates));
}

function scheduleGates(gates) {
  return [...gates].sort((a, b) => {
    const rankA = DEFAULT_SCHEDULE_PRIORITY.get(a) ?? Number.MAX_SAFE_INTEGER;
    const rankB = DEFAULT_SCHEDULE_PRIORITY.get(b) ?? Number.MAX_SAFE_INTEGER;
    return rankA - rankB;
  });
}

const DEFAULT_KILL_GRACE_MS = 5_000;

function terminateProcessGroup(pgid, signal) {
  if (!Number.isSafeInteger(pgid) || pgid <= 0) {
    return;
  }
  try {
    process.kill(-pgid, signal);
  } catch {
    // Ignore already-exited process groups.
  }
}

function hasLiveProcessGroupMember(pgid) {
  if (process.platform === "win32" || !Number.isSafeInteger(pgid) || pgid <= 0) {
    return false;
  }
  try {
    process.kill(-pgid, 0);
  } catch (error) {
    if (error?.code === "ESRCH") {
      return false;
    }
  }
  if (process.platform === "linux") {
    let entries;
    try {
      entries = readdirSync("/proc");
    } catch {
      return true;
    }
    for (const entry of entries) {
      if (!/^\d+$/u.test(entry)) continue;
      try {
        const stat = readFileSync(`/proc/${entry}/stat`, "utf8");
        const closeParen = stat.lastIndexOf(")");
        if (closeParen < 0) continue;
        const fields = stat
          .slice(closeParen + 2)
          .trim()
          .split(" ");
        const state = fields[0] ?? "";
        const entryPgid = Number(fields[2]);
        if (entryPgid === pgid && state !== "Z" && state !== "X" && state !== "x") {
          return true;
        }
      } catch {
        // Ignore processes that exited while scanning /proc.
      }
    }
    return false;
  }
  try {
    const out = spawnSync("ps", ["-A", "-o", "pgid=,stat="], {
      encoding: "utf8",
      env: { ...process.env, LC_ALL: "C" },
      timeout: 2_000,
      maxBuffer: 4 * 1024 * 1024,
    });
    if (out.status !== 0) {
      return true;
    }
    for (const line of out.stdout.split("\n")) {
      const match = line.trim().match(/^(\d+)\s+(\S+)/u);
      if (!match) continue;
      const entryPgid = Number(match[1]);
      const stat = match[2] ?? "";
      if (entryPgid === pgid && !stat.startsWith("Z")) {
        return true;
      }
    }
    return false;
  } catch {
    return true;
  }
}

function terminateChildTree(child, signal) {
  const pid = child.pid;
  if (!pid) {
    return;
  }
  if (process.platform === "win32") {
    const killer = spawn("taskkill", ["/PID", String(pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.unref();
    try {
      child.kill(signal);
    } catch {
      // Ignore already-exited children.
    }
    return;
  }
  try {
    process.kill(-pid, signal);
  } catch (error) {
    if (error?.code === "ESRCH") {
      return;
    }
    try {
      child.kill(signal);
    } catch {
      // Ignore already-exited children.
    }
  }
}

function exitCodeForSignal(signal) {
  if (signal === "SIGINT") return 130;
  if (signal === "SIGTERM") return 143;
  return 1;
}

export async function runVerifyStatic({
  gates = STATIC_VERIFICATION_GATES,
  cwd = process.cwd(),
  env = process.env,
  concurrency,
  killGraceMs = DEFAULT_KILL_GRACE_MS,
  stdout = (line) => console.log(line),
  stderr = (line) => console.error(line),
} = {}) {
  const orderedGates = scheduleGates(gates);
  const workerCount =
    typeof concurrency === "number" && Number.isInteger(concurrency) && concurrency >= 1
      ? Math.min(concurrency, orderedGates.length)
      : resolveConcurrency({ gateCount: orderedGates.length, env });

  const npmCommand = process.platform === "win32" ? "npm.cmd" : "npm";
  const detachChildren = process.platform !== "win32";
  const startedAt = Date.now();
  const activeChildren = new Set();
  const canceledPgids = new Set();
  const results = [];
  let nextIndex = 0;
  let canceledSignal = null;
  let cancelDeadline = 0;
  let forceKillTimer = null;

  const cancelRun = (signal) => {
    const firstCancel = canceledSignal === null;
    if (firstCancel) {
      canceledSignal = signal;
      const grace = Number.isFinite(killGraceMs) && killGraceMs > 0 ? killGraceMs : 0;
      cancelDeadline = Date.now() + grace;
    }
    for (const child of activeChildren) {
      if (detachChildren && Number.isSafeInteger(child.pid) && child.pid > 0) {
        canceledPgids.add(child.pid);
      }
      terminateChildTree(child, signal);
    }
    if (
      firstCancel &&
      (activeChildren.size > 0 || canceledPgids.size > 0) &&
      Number.isFinite(killGraceMs) &&
      killGraceMs > 0
    ) {
      forceKillTimer = setTimeout(() => {
        for (const pgid of canceledPgids) {
          terminateProcessGroup(pgid, "SIGKILL");
        }
        for (const child of activeChildren) {
          terminateChildTree(child, "SIGKILL");
        }
      }, killGraceMs);
      forceKillTimer.unref();
    }
  };
  const onSigInt = () => cancelRun("SIGINT");
  const onSigTerm = () => cancelRun("SIGTERM");
  process.on("SIGINT", onSigInt);
  process.on("SIGTERM", onSigTerm);

  const runGate = (gate) =>
    new Promise((resolve) => {
      if (canceledSignal) {
        resolve(null);
        return;
      }
      const gateStartedAt = Date.now();
      const stdoutChunks = [];
      const stderrChunks = [];
      const child = spawn(npmCommand, ["run", gate], {
        cwd,
        env,
        detached: detachChildren,
        stdio: ["ignore", "pipe", "pipe"],
      });
      activeChildren.add(child);
      if (canceledSignal) {
        if (detachChildren && Number.isSafeInteger(child.pid) && child.pid > 0) {
          canceledPgids.add(child.pid);
        }
        terminateChildTree(child, canceledSignal);
      }

      child.stdout?.on("data", (chunk) => stdoutChunks.push(chunk));
      child.stderr?.on("data", (chunk) => stderrChunks.push(chunk));

      let settled = false;
      const finish = (code, signal, error) => {
        if (settled) return;
        settled = true;
        activeChildren.delete(child);
        const durationMs = Date.now() - gateStartedAt;
        const durationSeconds = (durationMs / 1000).toFixed(2);
        const outText = Buffer.concat(stdoutChunks).toString("utf8").trimEnd();
        const errText = Buffer.concat(stderrChunks).toString("utf8").trimEnd();
        const exitCode = error ? 1 : (code ?? (signal ? exitCodeForSignal(signal) : 0));

        if (exitCode === 0) {
          stdout(`[verify:static] ok   ${gate} (${durationSeconds}s)`);
        } else {
          const reason = error ? error.message : signal ? `signal ${signal}` : `exit ${exitCode}`;
          stderr(`[verify:static] FAIL ${gate} (${reason}, ${durationSeconds}s)`);
          if (outText) stderr(outText);
          if (errText) stderr(errText);
        }

        resolve({
          gate,
          exitCode,
          durationMs,
          stdout: outText,
          stderr: errText,
        });
      };

      child.once("error", (error) => finish(1, null, error));
      child.once("close", (code, signal) => finish(code, signal, null));
    });

  try {
    const workers = Array.from({ length: workerCount }, async () => {
      while (!canceledSignal && nextIndex < orderedGates.length) {
        const gate = orderedGates[nextIndex++];
        const result = await runGate(gate);
        if (result) {
          results.push(result);
        }
      }
    });
    await Promise.all(workers);
    if (canceledSignal && detachChildren && canceledPgids.size > 0) {
      while (Date.now() < cancelDeadline) {
        if (![...canceledPgids].some((pgid) => hasLiveProcessGroupMember(pgid))) {
          break;
        }
        await delay(Math.min(20, Math.max(1, cancelDeadline - Date.now())));
      }
      const stubbornPgids = [...canceledPgids].filter((pgid) => hasLiveProcessGroupMember(pgid));
      if (stubbornPgids.length > 0) {
        for (const pgid of stubbornPgids) {
          terminateProcessGroup(pgid, "SIGKILL");
        }
        const confirmDeadline = Date.now() + 1_000;
        while (Date.now() < confirmDeadline) {
          if (!stubbornPgids.some((pgid) => hasLiveProcessGroupMember(pgid))) {
            break;
          }
          await delay(20);
        }
      }
    }
  } finally {
    if (forceKillTimer) {
      clearTimeout(forceKillTimer);
      forceKillTimer = null;
    }
    process.off("SIGINT", onSigInt);
    process.off("SIGTERM", onSigTerm);
  }

  const totalSeconds = ((Date.now() - startedAt) / 1000).toFixed(2);
  if (canceledSignal) {
    const exitCode = exitCodeForSignal(canceledSignal);
    stderr(
      `[verify:static] canceled by ${canceledSignal} after ${totalSeconds}s (${results.length} of ${orderedGates.length} gate(s) started)`,
    );
    return { exitCode, signal: canceledSignal, canceled: true, results };
  }

  const failed = results.filter((entry) => entry.exitCode !== 0);
  if (failed.length > 0) {
    stderr(
      `[verify:static] ${failed.length} of ${results.length} gate(s) failed in ${totalSeconds}s: ${failed.map((entry) => entry.gate).join(", ")}`,
    );
    return { exitCode: 1, results };
  }

  stdout(`[verify:static] all ${results.length} gates passed in ${totalSeconds}s`);
  return { exitCode: 0, results };
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  const { exitCode } = await runVerifyStatic();
  if (exitCode !== 0) {
    process.exit(exitCode);
  }
}
