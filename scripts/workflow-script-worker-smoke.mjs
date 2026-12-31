#!/usr/bin/env node
// Standalone smoke check for the bundled `workflow-script-host.cjs` under Node 22
// `--permission --allow-worker --allow-fs-read=<bundleDir>` (Slice D2).

import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { existsSync, realpathSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { clearTimeout, setTimeout } from "node:timers";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const bundleCandidates = [
  process.argv[2],
  path.join(repoRoot, "build", "main", "workflow-script-host.cjs"),
  path.join(repoRoot, "packages", "cli", "dist", "app", "workflow-script-host.cjs"),
].filter((candidate) => typeof candidate === "string" && candidate.length > 0);

const bundlePath = bundleCandidates.find((candidate) => existsSync(candidate));
if (!bundlePath) {
  process.stderr.write(
    "workflow-script-host.cjs not found. Run `npm run build:electron` or `npm run cli:build` first.\n",
  );
  process.exit(1);
}

const realBundle = realpathSync(bundlePath);
const realDir = path.dirname(realBundle);

function runHostScenario(startFrame) {
  return new Promise((resolve, reject) => {
    const launchToken = "smoke-token-1";
    const child = fork(realBundle, [`--aiden-workflow-launch=${launchToken}`], {
      env: {},
      cwd: realDir,
      stdio: ["ignore", "pipe", "pipe", "ipc"],
      execArgv: ["--permission", "--allow-worker", `--allow-fs-read=${realDir}`],
    });
    let stderr = "";
    child.stderr?.on("data", (chunk) => {
      stderr += String(chunk);
    });
    let resultFrame = null;
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`Smoke scenario timed out. stderr=${stderr}`));
    }, 10_000);
    child.on("message", (frame) => {
      if (frame?.type === "ready") {
        assert.equal(frame.launchToken, launchToken);
        child.send(startFrame);
        return;
      }
      if (frame?.type === "complete" || frame?.type === "error") {
        resultFrame = frame;
      }
    });
    child.on("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.on("exit", (code) => {
      clearTimeout(timer);
      resolve({ code, frame: resultFrame, stderr });
    });
  });
}

// 1. Happy-path pure JS + frozen args computation inside dual-realm VM + Worker + --permission.
const ok = await runHostScenario({
  type: "start",
  script: "return { sum: args.a + args.b, frozen: Object.isFrozen(args) };",
  args: { a: 20, b: 22 },
  allowHost: false,
});
assert.equal(ok.code, 0, `Unexpected exit code ${ok.code}: ${ok.stderr}`);
assert.equal(ok.frame?.type, "complete");
assert.deepEqual(ok.frame?.value, { sum: 42, frozen: true });

// 2. Infinite loop `while (true) {}` breaks cleanly via VM CPU timeout & exits.
const loop = await runHostScenario({
  type: "start",
  script: "while (true) {}",
  args: {},
  allowHost: false,
  cpuTimeoutMs: 150,
});
assert.equal(loop.frame?.type, "error");
assert.equal(loop.frame?.errorCode, "WORKFLOW_SCRIPT_CPU_TIMEOUT");

// 3. `runs.host` is rejected inside ad-hoc scripts (`allowHost: false`).
const hostBlocked = await runHostScenario({
  type: "start",
  script: 'await runs.host("h1", { command: "echo hi" }); return "bad";',
  args: {},
  allowHost: false,
});
assert.equal(hostBlocked.frame?.type, "error");
assert.equal(hostBlocked.frame?.errorCode, "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT");

process.stdout.write(`workflow-script-worker smoke passed (${realBundle})\n`);
