import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import test from "node:test";
import {
  attachBoundedSubagentStdio,
  createOwnedProcessLifecycle,
  readOwnedProcessIdentity,
  type OwnedProcessIdentityResult,
} from "./subagent-owned-process.js";
import { createWorkflowScriptProcessHandle } from "./workflow-script-process.js";

function errnoError(code: string): NodeJS.ErrnoException {
  const error = new Error(code) as NodeJS.ErrnoException;
  error.code = code;
  return error;
}

test("readOwnedProcessIdentity returns tri-state outcomes for invalid PIDs, missing processes, platforms, and ps output", async () => {
  assert.deepEqual(await readOwnedProcessIdentity(undefined), { kind: "indeterminate" });
  assert.deepEqual(await readOwnedProcessIdentity(0), { kind: "indeterminate" });
  assert.deepEqual(await readOwnedProcessIdentity(1), { kind: "indeterminate" });
  assert.deepEqual(await readOwnedProcessIdentity(1.5), { kind: "indeterminate" });

  assert.deepEqual(
    await readOwnedProcessIdentity(4242, {
      platform: "linux",
      checkAlive: () => {
        throw errnoError("ESRCH");
      },
      readProcessTable: async () => {
        throw new Error("should not call ps when ESRCH");
      },
    }),
    { kind: "missing" },
  );

  // Non-ESRCH errors (e.g. EPERM) still proceed to ps.
  assert.deepEqual(
    await readOwnedProcessIdentity(4242, {
      platform: "darwin",
      checkAlive: () => {
        throw errnoError("EPERM");
      },
      readProcessTable: async () => "  Mon Jan 01 00:00:00 2026 node worker.js \n",
    }),
    { kind: "found", identity: "Mon Jan 01 00:00:00 2026 node worker.js" },
  );

  assert.deepEqual(
    await readOwnedProcessIdentity(4242, {
      platform: "win32",
      checkAlive: () => {},
      readProcessTable: async () => "ignored",
    }),
    { kind: "indeterminate" },
  );

  assert.deepEqual(
    await readOwnedProcessIdentity(4242, {
      platform: "linux",
      checkAlive: () => {},
      readProcessTable: async () => "   \n",
    }),
    { kind: "indeterminate" },
  );

  assert.deepEqual(
    await readOwnedProcessIdentity(4242, {
      platform: "linux",
      checkAlive: () => {},
      readProcessTable: async () => {
        throw new Error("ps timeout");
      },
    }),
    { kind: "indeterminate" },
  );

  if (process.platform === "linux" || process.platform === "darwin") {
    const selfIdentity = await readOwnedProcessIdentity(process.pid);
    assert.equal(selfIdentity.kind, "found");
    assert.ok(selfIdentity.identity.length > 0);
  }
});

test("createOwnedProcessLifecycle deduplicates in-flight captureLaunchIdentity probes and caches found identity", async () => {
  let probeCalls = 0;
  let resolveProbe!: (result: OwnedProcessIdentityResult) => void;
  const lifecycle = createOwnedProcessLifecycle({
    getPid: () => 5000,
    onMissingIdentityKillHard: { mode: "throw", errorMessage: "missing identity" },
    onMissingIdentityHasExited: { mode: "throw", errorMessage: "missing identity" },
    indeterminateKillHardErrorMessage: "indeterminate kill",
    indeterminateHasExitedErrorMessage: "indeterminate exit",
    readIdentity: () => {
      probeCalls += 1;
      return new Promise<OwnedProcessIdentityResult>((resolve) => {
        resolveProbe = resolve;
      });
    },
  });

  const first = lifecycle.captureLaunchIdentity();
  const second = lifecycle.captureLaunchIdentity();
  assert.equal(probeCalls, 1);

  resolveProbe({ kind: "indeterminate" });
  assert.deepEqual(await Promise.all([first, second]), [false, false]);
  assert.equal(lifecycle.hasLaunchIdentity(), false);

  // Subsequent call after an indeterminate probe retries and deduplicates again.
  const third = lifecycle.captureLaunchIdentity();
  const fourth = lifecycle.captureLaunchIdentity();
  assert.equal(probeCalls, 2);

  resolveProbe({ kind: "found", identity: "launch-identity-5000" });
  assert.deepEqual(await Promise.all([third, fourth]), [true, true]);
  assert.equal(lifecycle.hasLaunchIdentity(), true);

  // Cached identity avoids further probes.
  assert.equal(await lifecycle.captureLaunchIdentity(), true);
  assert.equal(probeCalls, 2);
});

test("createOwnedProcessLifecycle fences SIGKILL on PID reuse and reports exited", async () => {
  let currentIdentity: OwnedProcessIdentityResult = { kind: "found", identity: "worker-a" };
  const killedPids: number[] = [];

  const lifecycle = createOwnedProcessLifecycle({
    getPid: () => 6001,
    initialLaunchIdentity: "worker-a",
    onMissingIdentityKillHard: { mode: "throw", errorMessage: "missing" },
    onMissingIdentityHasExited: { mode: "throw", errorMessage: "missing" },
    indeterminateKillHardErrorMessage: "indeterminate kill",
    indeterminateHasExitedErrorMessage: "indeterminate exit",
    readIdentity: async () => currentIdentity,
    sendSigkill: (pid) => {
      killedPids.push(pid);
    },
  });

  assert.equal(await lifecycle.hasExited(), false);

  // Matching identity allows SIGKILL.
  await lifecycle.killHard();
  assert.deepEqual(killedPids, [6001]);

  // Recycled PID skips SIGKILL and proves exit.
  currentIdentity = { kind: "found", identity: "unrelated-process-b" };
  await lifecycle.killHard();
  assert.deepEqual(killedPids, [6001]);
  assert.equal(await lifecycle.hasExited(), true);

  // Missing process skips SIGKILL and proves exit.
  currentIdentity = { kind: "missing" };
  await lifecycle.killHard();
  assert.deepEqual(killedPids, [6001]);
  assert.equal(await lifecycle.hasExited(), true);
});

test("createOwnedProcessLifecycle ignores ESRCH races on SIGKILL and rethrows other signal errors", async () => {
  let signalError: Error | undefined = errnoError("ESRCH");
  const lifecycle = createOwnedProcessLifecycle({
    getPid: () => 7001,
    initialLaunchIdentity: "worker-7001",
    onMissingIdentityKillHard: { mode: "throw", errorMessage: "missing" },
    onMissingIdentityHasExited: { mode: "throw", errorMessage: "missing" },
    indeterminateKillHardErrorMessage: "indeterminate kill",
    indeterminateHasExitedErrorMessage: "indeterminate exit",
    readIdentity: async () => ({ kind: "found", identity: "worker-7001" }),
    sendSigkill: () => {
      if (signalError) throw signalError;
    },
  });

  await assert.doesNotReject(() => lifecycle.killHard());

  signalError = errnoError("EPERM");
  await assert.rejects(() => lifecycle.killHard(), { code: "EPERM" });
});

test("createOwnedProcessLifecycle enforces throw and fallback missing-identity policies and throws on indeterminate probes", async () => {
  let probeResult: OwnedProcessIdentityResult = { kind: "found", identity: "still-running" };
  let softKills = 0;

  const failClosed = createOwnedProcessLifecycle({
    getPid: () => 8001,
    onMissingIdentityKillHard: {
      mode: "throw",
      errorMessage: "The isolated inference process launch identity is unavailable.",
    },
    onMissingIdentityHasExited: {
      mode: "throw",
      errorMessage: "The isolated inference process launch identity is unavailable.",
    },
    indeterminateKillHardErrorMessage:
      "Could not verify the isolated inference process identity before SIGKILL.",
    indeterminateHasExitedErrorMessage: "Could not verify isolated inference process termination.",
    readIdentity: async () => probeResult,
  });

  await assert.rejects(() => failClosed.killHard(), {
    message: "The isolated inference process launch identity is unavailable.",
  });
  await assert.rejects(() => failClosed.hasExited(), {
    message: "The isolated inference process launch identity is unavailable.",
  });

  const softFallback = createOwnedProcessLifecycle({
    getPid: () => 8002,
    onMissingIdentityKillHard: {
      mode: "soft-kill",
      softKill: () => {
        softKills += 1;
      },
    },
    onMissingIdentityHasExited: {
      mode: "return-false",
    },
    indeterminateKillHardErrorMessage:
      "Could not verify workflow script process identity before SIGKILL.",
    indeterminateHasExitedErrorMessage: "Could not verify workflow script process termination.",
    readIdentity: async () => probeResult,
    sendSigkill: () => {
      throw new Error("should not SIGKILL without identity");
    },
  });

  await softFallback.killHard();
  assert.equal(softKills, 1);
  assert.equal(await softFallback.hasExited(), false);

  // Indeterminate probes throw for both policies.
  probeResult = { kind: "indeterminate" };
  await assert.rejects(() => softFallback.hasExited(), {
    message: "Could not verify workflow script process termination.",
  });

  const withIdentityIndeterminate = createOwnedProcessLifecycle({
    getPid: () => 8003,
    initialLaunchIdentity: "worker-8003",
    onMissingIdentityKillHard: { mode: "throw", errorMessage: "missing" },
    onMissingIdentityHasExited: { mode: "throw", errorMessage: "missing" },
    indeterminateKillHardErrorMessage: "indeterminate kill error",
    indeterminateHasExitedErrorMessage: "indeterminate exit error",
    readIdentity: async () => ({ kind: "indeterminate" }),
  });

  await assert.rejects(() => withIdentityIndeterminate.killHard(), {
    message: "indeterminate kill error",
  });
  await assert.rejects(() => withIdentityIndeterminate.hasExited(), {
    message: "indeterminate exit error",
  });
});

test("attachBoundedSubagentStdio drains stdout, redacts stderr secrets, and stops retaining after ready", () => {
  const stdout = new PassThrough();
  const stderr = new PassThrough();
  const stdio = attachBoundedSubagentStdio({ stdout, stderr });

  // stdout is actively drained without blocking or leaking into diagnostics.
  assert.equal(stdout.listenerCount("data"), 1);
  stdout.write("stdout noise should be drained\n");
  assert.equal(stdio.text(), undefined);

  stderr.write("boot failed Bearer secret-startup-token at /Users/alice/worker.js\n");
  const preReady = stdio.text();
  assert.ok(preReady);
  assert.doesNotMatch(preReady, /secret-startup-token|alice/u);
  assert.match(preReady, /boot failed/u);
  assert.match(preReady, /REDACTED/u);

  // Wire into workflow handle so verified ready frame stops stderr retention.
  let emitMessage!: (raw: unknown) => void;
  const handle = createWorkflowScriptProcessHandle({
    getPid: () => undefined,
    launchToken: "expected-token",
    post: () => {},
    softKill: () => true,
    onRawMessage: (cb) => {
      emitMessage = cb;
      return () => {};
    },
    onRawExit: () => () => {},
    onRawError: () => () => {},
    getStderr: () => stdio.text(),
    onReady: () => stdio.stop(),
  });

  // Wrong token must not stop capture or mark ready.
  emitMessage({ type: "ready", launchToken: "wrong-token" });
  assert.equal(handle.isLaunchVerified(), false);

  // Valid ready frame stops retention of subsequent stderr output.
  emitMessage({ type: "ready", launchToken: "expected-token" });
  assert.equal(handle.isLaunchVerified(), true);

  stderr.write("post-ready-secret-payload-should-not-be-captured\n");
  const postReady = handle.stderrDiagnostic();
  assert.equal(postReady, preReady);
  assert.doesNotMatch(postReady ?? "", /post-ready-secret-payload/u);
});
