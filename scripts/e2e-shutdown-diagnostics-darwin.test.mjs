import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { describeStuckShutdown } from "./e2e-shutdown-diagnostics.mjs";

const record = (scope, message, at = "2026-11-17T14:28:37.838Z", level = "info") =>
  JSON.stringify({
    version: 1,
    at,
    level,
    area: "diagnostics",
    event: "legacy-log",
    fields: { legacyScope: scope, message },
  });

test(
  "a live darwin process is described with a main thread sample and its worker threads",
  { skip: process.platform !== "darwin" },
  async (t) => {
    const dir = await mkdtemp(path.join(os.tmpdir(), "aiden-shutdown-diagnostics-"));
    t.after(() => rm(dir, { recursive: true, force: true }));
    const devLogPath = path.join(dir, "aiden-dev.log");
    await writeFile(
      devLogPath,
      `${record("electron-lifecycle", 'Application quit was not started {"reason":"lifecycle-check-in-flight"}')}\n`,
    );
    const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
      stdio: "ignore",
    });
    t.after(() => child.kill("SIGKILL"));
    const report = await describeStuckShutdown({ pid: child.pid, devLogPath });
    assert.match(report, /Quit and shutdown records:\n.*lifecycle-check-in-flight/u);
    assert.match(report, /Main thread \(sample\):\n {4}\d+ Thread_/u);
    // A Node process always has worker threads beside its main one.
    assert.match(report, /Other threads, innermost frame first \(sample\):\n {2}Thread_\d+.*: \S/u);
  },
);
