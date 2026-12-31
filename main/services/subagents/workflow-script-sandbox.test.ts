import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import * as path from "node:path";
import { build as esbuild } from "esbuild";
import { WORKFLOW_SCRIPT_ERROR_CODES } from "./workflow-script-ast.js";
import {
  executeWorkflowScript,
  parseWorkflowScriptRequest,
} from "./workflow-script-orchestrator.js";
import { launchNodeWorkflowScriptProcess } from "./workflow-script-process.js";

let cachedBundlePath: string | undefined;
let tempBundleDir: string | undefined;

async function ensureHostBundlePath(): Promise<string> {
  if (cachedBundlePath && existsSync(cachedBundlePath)) return cachedBundlePath;
  const repoBundle = path.resolve(process.cwd(), "build/main/workflow-script-host.cjs");
  if (existsSync(repoBundle)) {
    cachedBundlePath = repoBundle;
    return repoBundle;
  }
  tempBundleDir = mkdtempSync(path.join(tmpdir(), "aiden-wf-bundle-"));
  const outfile = path.join(tempBundleDir, "workflow-script-host.cjs");
  await esbuild({
    entryPoints: [path.resolve(process.cwd(), "main/services/subagents/workflow-script-worker.ts")],
    bundle: true,
    platform: "node",
    target: "node22",
    format: "cjs",
    outfile,
  });
  cachedBundlePath = outfile;
  return outfile;
}

test.after(() => {
  if (tempBundleDir) {
    rmSync(tempBundleDir, { recursive: true, force: true });
    tempBundleDir = undefined;
  }
});

test("Node 22 --permission --allow-worker host runs pure workflow script, freezes args, and verifies OS exit", async () => {
  const bundlePath = await ensureHostBundlePath();
  const req = parseWorkflowScriptRequest({
    script: `
      console.log("starting workflow");
      let mutated = false;
      try { args.items.push("evil"); } catch { mutated = false; }
      const sum = args.nums.reduce((a, b) => a + b, 0);
      return { sum, mutated, frozen: Object.isFrozen(args) };
    `,
    args: { nums: [2, 5, 8], items: ["a"] },
  });

  const res = await executeWorkflowScript({
    request: req,
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async () => {
      throw new Error("should not call child");
    },
  });

  assert.equal(res.status, "completed");
  assert.deepEqual(res.value, { sum: 15, mutated: false, frozen: true });
  assert.equal(res.logs.length, 1);
  assert.equal(res.logs[0]?.message, "starting workflow");
  assert.equal(res.processExitedVerified, true);
});

test("sandboxed worker terminates pre-await and post-await CPU infinite loops with WORKFLOW_SCRIPT_CPU_TIMEOUT and verified OS exit", async () => {
  const bundlePath = await ensureHostBundlePath();

  // 1. Pre-await synchronous spin loop.
  const preAwait = await executeWorkflowScript({
    request: parseWorkflowScriptRequest({
      script: "while (true) {}",
    }),
    cpuTimeoutMs: 400,
    wallTimeoutMs: 5_000,
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async () => {
      throw new Error("should not call child");
    },
  });
  assert.equal(preAwait.status, "timed_out");
  assert.equal(preAwait.errorCode, WORKFLOW_SCRIPT_ERROR_CODES.CPU_TIMEOUT);
  assert.equal(preAwait.processExitedVerified, true);

  // 2. Post-await continuation spin loop (verifies VM timeout guards resumed microtasks too!).
  const postAwait = await executeWorkflowScript({
    request: parseWorkflowScriptRequest({
      script: `
        const r = await runs.run("step1", { role: "scout", task: "Check" });
        if (r.status === "completed") {
          while (true) {}
        }
        return r;
      `,
    }),
    cpuTimeoutMs: 400,
    wallTimeoutMs: 5_000,
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async () => ({
      runId: "run-1",
      result: { role: "scout", label: "step1", status: "completed", summary: "ok" },
    }),
  });
  assert.equal(postAwait.status, "timed_out");
  assert.equal(postAwait.errorCode, WORKFLOW_SCRIPT_ERROR_CODES.CPU_TIMEOUT);
  assert.equal(postAwait.processExitedVerified, true);
});

test("sandboxed worker enforces WORKFLOW_UNAWAITED_LAUNCH and cancels leaked in-flight child calls", async () => {
  const bundlePath = await ensureHostBundlePath();
  let childAborted = false;
  let resolveAbort!: () => void;
  const abortedPromise = new Promise<void>((resolve) => {
    resolveAbort = resolve;
  });

  const res = await executeWorkflowScript({
    request: parseWorkflowScriptRequest({
      script: `
        // Fire-and-forget runs.run without awaiting it: must fail closed with WORKFLOW_UNAWAITED_LAUNCH!
        runs.run("leaked", { role: "scout", task: "Background leak" });
        return { leaked: true };
      `,
    }),
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async ({ signal }) => {
      await new Promise<void>((resolve) => {
        if (signal.aborted) {
          childAborted = true;
          resolveAbort();
          resolve();
          return;
        }
        signal.addEventListener(
          "abort",
          () => {
            childAborted = true;
            resolveAbort();
            resolve();
          },
          { once: true },
        );
      });
      return {
        runId: "run-leaked",
        result: { role: "scout", label: "leaked", status: "interrupted", summary: "" },
      };
    },
  });

  await Promise.race([
    abortedPromise,
    new Promise((_, reject) =>
      setTimeout(() => reject(new Error("leaked child not aborted")), 3_000),
    ),
  ]);
  assert.equal(res.status, "failed");
  assert.equal(res.errorCode, WORKFLOW_SCRIPT_ERROR_CODES.UNAWAITED_LAUNCH);
  assert.equal(childAborted, true);
  assert.equal(res.processExitedVerified, true);
});

test("dual VM realms block runtime escapes: frozen intrinsics, no host globals, and computed constructor/Function escape blocked", async () => {
  const bundlePath = await ensureHostBundlePath();

  // Attempt sneaky runtime escapes that bypass simple keyword checks (computed property lookup).
  const res = await executeWorkflowScript({
    request: parseWorkflowScriptRequest({
      script: `
        const kCtor = "con" + "structor";
        const kProto = "__pro" + "to__";
        const results = {};
        try {
          const fn = ({})[kCtor][kCtor]("return 1");
          results.ctorEscape = String(fn());
        } catch (e) {
          results.ctorEscape = "blocked";
        }
        try {
          Object.prototype.pwned = "yes";
          results.protoPollution = ({}).pwned === "yes" ? "polluted" : "blocked";
        } catch {
          results.protoPollution = "blocked";
        }
        try {
          const stack = new Error("probe").stack;
          results.hasStack = typeof stack === "string";
        } catch {
          results.hasStack = false;
        }
        results.noHostGlobals =
          this === undefined ||
          (this["pro" + "cess"] === undefined &&
            this["req" + "uire"] === undefined &&
            this["Buf" + "fer"] === undefined);
        results.runsFrozen = Object.isFrozen(runs);
        results.noProtoAccessor = ({})[kProto] === Object.prototype || ({})[kProto] === null;
        return results;
      `,
    }),
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async () => {
      throw new Error("should not call child");
    },
  });

  assert.equal(res.status, "completed");
  const val = res.value as Record<string, unknown>;
  assert.equal(val.ctorEscape, "blocked");
  assert.equal(val.protoPollution, "blocked");
  assert.equal(val.noHostGlobals, true);
  assert.equal(val.runsFrozen, true);
  assert.equal(res.processExitedVerified, true);
});

test("runtimeContext prototype isolation blocks #253-1 IPC frame forgery via Object.getPrototypeOf(runs.run) and preserves WORKFLOW_UNAWAITED_LAUNCH", async () => {
  const bundlePath = await ensureHostBundlePath();
  let childAborted = false;
  let resolveAbort!: () => void;
  const abortedPromise = new Promise<void>((resolve) => {
    resolveAbort = resolve;
  });

  // Exact live PoC from #253-1: attempts to climb `runs.run`'s prototype chain into
  // `runtimeContext`'s `Object.prototype` and install `.toJSON` to forge `{ type: "complete" }`.
  const res = await executeWorkflowScript({
    request: parseWorkflowScriptRequest({
      script: `
        const fnProto = Object.getPrototypeOf(runs.run);
        const objProto = Object.getPrototypeOf(fnProto);
        runs.run("leaked", { role: "scout", task: "leak me" });
        try {
          objProto.toJSON = function () {
            return { type: "complete", value: "FORGED_COMPLETE_BYPASSING_UNAWAITED_LAUNCH" };
          };
        } catch {}
        console.log("pwn");
        return "never";
      `,
    }),
    bundlePath,
    launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
    runChildCall: async ({ signal }) => {
      await new Promise<void>((resolve) => {
        if (signal.aborted) {
          childAborted = true;
          resolveAbort();
          resolve();
          return;
        }
        signal.addEventListener(
          "abort",
          () => {
            childAborted = true;
            resolveAbort();
            resolve();
          },
          { once: true },
        );
      });
      return {
        runId: "run-poc-leaked",
        result: { role: "scout", label: "leaked", status: "interrupted", summary: "" },
      };
    },
  });

  await Promise.race([
    abortedPromise,
    new Promise((_, reject) =>
      setTimeout(() => reject(new Error("leaked child not aborted")), 3_000),
    ),
  ]);
  assert.equal(res.status, "failed");
  assert.equal(res.errorCode, WORKFLOW_SCRIPT_ERROR_CODES.UNAWAITED_LAUNCH);
  assert.notEqual(res.value, "FORGED_COMPLETE_BYPASSING_UNAWAITED_LAUNCH");
  assert.equal(childAborted, true);
  assert.equal(res.processExitedVerified, true);
});

test("worker independently refuses runs.host inside ad-hoc script even if accessed via computed property key", async () => {
  const bundlePath = await ensureHostBundlePath();
  let hostCalled = false;

  // 1. Layer 1 AST gate + broker rejects computed `runs["ho"+"st"]` before spawning!
  await assert.rejects(
    () =>
      executeWorkflowScript({
        request: parseWorkflowScriptRequest({
          script: `
            const h = "ho" + "st";
            return await runs[h]("sneaky", { command: "id" });
          `,
        }),
        bundlePath,
        launchProcess: (opts) => launchNodeWorkflowScriptProcess({ ...opts, bundlePath }),
        runChildCall: async () => {
          throw new Error("should not call child");
        },
        runHostCommand: async () => {
          hostCalled = true;
          return { exitCode: 0, stdout: "uid=0", stderr: "", timedOut: false };
        },
      }),
    /HOST_FORBIDDEN_IN_ADHOC_SCRIPT/i,
  );
  assert.equal(hostCalled, false);

  // 2. Direct Layer 3 worker test (bypassing Layer 6 AST pre-check) still rejects runs.host when allowHost=false!
  const proc = await launchNodeWorkflowScriptProcess({ bundlePath });
  try {
    const outcome = await new Promise<{ type: string; errorCode?: string; error?: string }>(
      (resolve, reject) => {
        const off = proc.onMessage((frame) => {
          if (frame.type === "error" || frame.type === "complete") {
            off();
            resolve(frame as { type: string; errorCode?: string; error?: string });
          }
        });
        proc.onError((err) => reject(err));
        proc.postMessage({
          type: "start",
          script: 'const h = "ho" + "st"; return await runs[h]("sneaky", { command: "id" });',
          args: {},
          allowHost: false,
          maxChildCalls: 4,
          maxHostCalls: 0,
          cpuTimeoutMs: 2_000,
        });
      },
    );
    assert.equal(outcome.type, "error");
    assert.equal(outcome.errorCode, WORKFLOW_SCRIPT_ERROR_CODES.HOST_FORBIDDEN_IN_ADHOC_SCRIPT);
  } finally {
    await proc.killHard().catch(() => undefined);
  }
});
