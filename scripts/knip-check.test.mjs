import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { computeKnipFingerprint, runKnipCheck } from "./knip-check.mjs";

function cleanGitEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_")) delete env[key];
  }
  env.GIT_CONFIG_GLOBAL = "/dev/null";
  env.GIT_CONFIG_SYSTEM = "/dev/null";
  env.GIT_AUTHOR_NAME = "Test";
  env.GIT_AUTHOR_EMAIL = "test@example.com";
  env.GIT_COMMITTER_NAME = "Test";
  env.GIT_COMMITTER_EMAIL = "test@example.com";
  return env;
}

test("knip-check caches passing runs, invalidates on file edits, and never caches failures", async () => {
  const tempRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-knip-check-"));
  const tempDir = path.join(tempRoot, "repo");
  const cachePath = path.join(tempRoot, "cache/knip.json");
  const env = cleanGitEnv();
  try {
    execFileSync("git", ["init", "-q", tempDir], { env });
    await writeFile(path.join(tempDir, "knip.jsonc"), "{}\n", "utf8");
    await writeFile(path.join(tempDir, "index.ts"), "export const a = 1;\n", "utf8");
    execFileSync("git", ["add", "."], { cwd: tempDir, env });
    execFileSync("git", ["commit", "-q", "-m", "init"], { cwd: tempDir, env });

    let invocations = 0;
    const first = runKnipCheck({
      cwd: tempDir,
      cachePath,
      stdout: () => undefined,
      runKnip: () => {
        invocations += 1;
        return 0;
      },
    });
    assert.equal(first.exitCode, 0);
    assert.equal(first.cached, false);
    assert.equal(invocations, 1);

    const second = runKnipCheck({
      cwd: tempDir,
      cachePath,
      stdout: () => undefined,
      runKnip: () => {
        invocations += 1;
        return 0;
      },
    });
    assert.equal(second.exitCode, 0);
    assert.equal(second.cached, true);
    assert.equal(invocations, 1);

    // Modifying a file invalidates the fingerprint.
    const beforeFp = computeKnipFingerprint(tempDir);
    await writeFile(path.join(tempDir, "index.ts"), "export const a = 2;\n", "utf8");
    const afterFp = computeKnipFingerprint(tempDir);
    assert.notEqual(beforeFp, afterFp);

    // Failures are never cached.
    const failed = runKnipCheck({
      cwd: tempDir,
      cachePath,
      stdout: () => undefined,
      runKnip: () => {
        invocations += 1;
        return 1;
      },
    });
    assert.equal(failed.exitCode, 1);
    assert.equal(failed.cached, false);
    assert.equal(invocations, 2);

    const retried = runKnipCheck({
      cwd: tempDir,
      cachePath,
      stdout: () => undefined,
      runKnip: () => {
        invocations += 1;
        return 0;
      },
    });
    assert.equal(retried.exitCode, 0);
    assert.equal(retried.cached, false);
    assert.equal(invocations, 3);
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});
