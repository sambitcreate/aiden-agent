/* global process, URL */

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import {
  lookupGithubReleaseWithRetry,
  mainPushReleaseSelection,
  writeReleaseSelectionGithubOutput,
} from "./prepare-ci-release.mjs";

const execFileAsync = promisify(execFile);
const scriptPath = fileURLToPath(new URL("./prepare-ci-release.mjs", import.meta.url));
const packageJsonPath = fileURLToPath(new URL("../package.json", import.meta.url));

test("an unpublished declared version is selected exactly", () => {
  assert.deepEqual(mainPushReleaseSelection("0.35.0", false), {
    version: "0.35.0",
    tag: "v0.35.0",
    publish: true,
  });
  assert.deepEqual(mainPushReleaseSelection("0.35.0", false, { status: "missing" }), {
    version: "0.35.0",
    tag: "v0.35.0",
    publish: true,
  });
});

test("an existing declared tag makes release publication a green no-op", () => {
  assert.deepEqual(mainPushReleaseSelection("0.35.0", true), {
    version: "0.35.0",
    tag: "v0.35.0",
    publish: false,
  });
});

test("an owned same-commit draft allows publication while foreign drafts and published releases fail", () => {
  assert.deepEqual(
    mainPushReleaseSelection("0.35.0", false, {
      status: "found",
      expectedSha: "abc123",
      release: {
        tagName: "v0.35.0",
        targetCommitish: "abc123",
        isDraft: true,
      },
    }),
    {
      version: "0.35.0",
      tag: "v0.35.0",
      publish: true,
    },
  );

  assert.throws(
    () =>
      mainPushReleaseSelection("0.35.0", false, {
        status: "found",
        expectedSha: "abc123",
        release: {
          tagName: "v0.35.0",
          targetCommitish: "other-sha",
          isDraft: true,
        },
      }),
    /Draft release v0\.35\.0 targets other-sha instead of abc123/u,
  );

  assert.throws(
    () =>
      mainPushReleaseSelection("0.35.0", false, {
        status: "found",
        expectedSha: "abc123",
        release: {
          tagName: "v0.35.0",
          targetCommitish: "abc123",
          isDraft: false,
        },
      }),
    /already exists as a published GitHub release/u,
  );
});

test("declared release selection rejects ambiguous inputs", () => {
  assert.throws(() => mainPushReleaseSelection("1.0", false), /Invalid declared release version/u);
  assert.throws(
    () => mainPushReleaseSelection("1.0.0", undefined),
    /Declared tag existence must be a boolean/u,
  );
});

test("lookupGithubReleaseWithRetry handles 404, retries transient errors, and fails closed on exhaustion", async () => {
  let missingCalls = 0;
  const missingResult = await lookupGithubReleaseWithRetry({
    tag: "v0.35.0",
    repository: "owner/repo",
    retryAttempts: 3,
    retryBaseMs: 0,
    execFileFn: async () => {
      missingCalls += 1;
      const err = new Error("Command failed");
      err.stderr = "release not found";
      throw err;
    },
    sleepFn: async () => {},
  });
  assert.deepEqual(missingResult, { status: "missing" });
  assert.equal(missingCalls, 1);

  let retryCalls = 0;
  const recoveredResult = await lookupGithubReleaseWithRetry({
    tag: "v0.35.0",
    repository: "owner/repo",
    retryAttempts: 3,
    retryBaseMs: 0,
    execFileFn: async () => {
      retryCalls += 1;
      if (retryCalls === 1) {
        const err = new Error("Command failed");
        err.stderr = "gh: service unavailable (HTTP 503)";
        throw err;
      }
      return {
        stdout: JSON.stringify({
          tagName: "v0.35.0",
          targetCommitish: "abc123",
          isDraft: true,
        }),
      };
    },
    sleepFn: async () => {},
  });
  assert.equal(retryCalls, 2);
  assert.deepEqual(recoveredResult, {
    status: "found",
    release: {
      tagName: "v0.35.0",
      targetCommitish: "abc123",
      isDraft: true,
    },
  });

  let exhaustedCalls = 0;
  await assert.rejects(
    lookupGithubReleaseWithRetry({
      tag: "v0.35.0",
      repository: "owner/repo",
      retryAttempts: 2,
      retryBaseMs: 0,
      execFileFn: async () => {
        exhaustedCalls += 1;
        const err = new Error("Command failed");
        err.stderr = "gh: service unavailable (HTTP 503)";
        throw err;
      },
      sleepFn: async () => {},
    }),
    /did not settle after 2 attempts/u,
  );
  assert.equal(exhaustedCalls, 2);
});

test("--github-output fails when GITHUB_OUTPUT is unset and writes expected outputs when set", async (t) => {
  const { version } = JSON.parse(await readFile(packageJsonPath, "utf8"));
  await assert.rejects(
    writeReleaseSelectionGithubOutput(mainPushReleaseSelection(version, false), ""),
    /GITHUB_OUTPUT must be set/u,
  );

  const envWithoutOutput = { ...process.env };
  delete envWithoutOutput.GITHUB_OUTPUT;
  await assert.rejects(
    execFileAsync(process.execPath, [scriptPath, "false", "--github-output"], {
      env: envWithoutOutput,
    }),
    /GITHUB_OUTPUT must be set/u,
  );

  const tempDir = await mkdtemp(path.join(os.tmpdir(), "aiden-prepare-ci-release-"));
  t.after(() => rm(tempDir, { recursive: true, force: true }));
  const outputPath = path.join(tempDir, "github-output.txt");

  const { stdout } = await execFileAsync(
    process.execPath,
    [scriptPath, "true", "--github-output", "--announce-existing"],
    { env: { ...process.env, GITHUB_OUTPUT: outputPath } },
  );
  assert.equal(
    stdout.trim(),
    `v${version} already exists; skipping release without changing its version.`,
  );
  assert.equal(
    await readFile(outputPath, "utf8"),
    `version=${version}\ntag=v${version}\npublish=false\n`,
  );
});

test("--check-github-release validates drafts via gh release view and keeps existing tags as no-ops", async (t) => {
  const { version } = JSON.parse(await readFile(packageJsonPath, "utf8"));
  const tempDir = await mkdtemp(path.join(os.tmpdir(), "aiden-prepare-ci-release-gh-"));
  t.after(() => rm(tempDir, { recursive: true, force: true }));
  const binDir = path.join(tempDir, "bin");
  await mkdir(binDir);
  const ghPath = path.join(binDir, "gh");
  await writeFile(
    ghPath,
    `#!/usr/bin/env node
const mode = process.env.FAKE_GH_MODE;
if (mode === "missing") {
  process.stderr.write("release not found\\n");
  process.exit(1);
}
if (mode === "owned-draft") {
  process.stdout.write(JSON.stringify({
    tagName: "v${version}",
    targetCommitish: process.env.GITHUB_SHA,
    isDraft: true,
  }));
  process.exit(0);
}
if (mode === "foreign-draft") {
  process.stdout.write(JSON.stringify({
    tagName: "v${version}",
    targetCommitish: "foreign-sha",
    isDraft: true,
  }));
  process.exit(0);
}
process.stderr.write("gh: service unavailable (HTTP 503)\\n");
process.exit(1);
`,
    "utf8",
  );
  await chmod(ghPath, 0o755);

  const baseEnv = {
    ...process.env,
    PATH: `${binDir}:${process.env.PATH ?? ""}`,
    GH_TOKEN: "test-token",
    GITHUB_REPOSITORY: "owner/repo",
    GITHUB_SHA: "0123456789abcdef",
    AIDEN_RELEASE_RETRY_ATTEMPTS: "2",
    AIDEN_RELEASE_RETRY_BASE_SECONDS: "0",
  };

  // Existing Git tag stays a no-op without calling gh.
  const existingTag = await execFileAsync(
    process.execPath,
    [scriptPath, "true", "--check-github-release"],
    { env: { ...baseEnv, FAKE_GH_MODE: "error" } },
  );
  assert.deepEqual(JSON.parse(existingTag.stdout), {
    version,
    tag: `v${version}`,
    publish: false,
  });

  // Owned draft allows publish.
  const ownedDraft = await execFileAsync(
    process.execPath,
    [scriptPath, "false", "--check-github-release"],
    { env: { ...baseEnv, FAKE_GH_MODE: "owned-draft" } },
  );
  assert.deepEqual(JSON.parse(ownedDraft.stdout), {
    version,
    tag: `v${version}`,
    publish: true,
  });

  // Foreign draft fails fast.
  await assert.rejects(
    execFileAsync(process.execPath, [scriptPath, "false", "--check-github-release"], {
      env: { ...baseEnv, FAKE_GH_MODE: "foreign-draft" },
    }),
    /targets foreign-sha instead of 0123456789abcdef/u,
  );

  // Lookup failure fails closed.
  await assert.rejects(
    execFileAsync(process.execPath, [scriptPath, "false", "--check-github-release"], {
      env: { ...baseEnv, FAKE_GH_MODE: "error" },
    }),
    /did not settle after 2 attempts/u,
  );
});
