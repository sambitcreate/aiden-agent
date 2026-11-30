import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test, { type TestContext } from "node:test";
import type { Usage } from "@earendil-works/pi-ai";
import type { ImageGenerationPreflight, ImageGenerationRequest, ImageGenerationResult } from "../../../renderer/shared/images/port.js";
import type { OutputRef, RunScope } from "../../../renderer/shared/images/run-types.js";
import type { WorkflowDocV1, WorkflowEdge, WorkflowNode } from "../../../renderer/shared/images/schema.js";
import { ImageGenerationRuntime } from "../image-generation/runtime.js";
import { createImageGenerationSettingsStore } from "../image-generation/settings-store.js";
import { fakeFetch, json, MemoryCredentialStore } from "../image-generation/test-support.js";
import { createPiImageGenerationPort } from "./image-port.js";
import { StudioAssetError } from "../studio-assets/contract.js";
import { StudioAssetStore } from "../studio-assets/store.js";
import { fakeThumbnailer, pngBytes } from "../studio-assets/test-fixture.js";
import { executeRun, type RunExecutorDependencies } from "./run-executor.js";
import { ImageRunLedger } from "./run-ledger.js";
import { planRun } from "./scheduler-core.js";

const MODEL = { provider: "openrouter", id: "google/gemini-3.1-flash-image" };
const at = { x: 0, y: 0 };
const usage = (total: number): Usage => ({
  input: 10, output: 1290, cacheRead: 0, cacheWrite: 0, totalTokens: 1300,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total },
});
const generated = (seed: number, count = 1): ImageGenerationResult => ({
  kind: "images",
  truncated: false,
  usage: usage(0.039),
  images: Array.from({ length: count }, (_, index) => ({ mimeType: "image/png", bytes: pngBytes(16, 16, seed * 10 + index), width: 16, height: 16 })),
});

async function fixture(t: TestContext) {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-image-executor-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const assets = new StudioAssetStore({ root: () => path.join(root, "assets"), thumbnailer: fakeThumbnailer().thumbnailer });
  await assets.initialize();
  t.after(() => assets.close());
  const ledger = ImageRunLedger.open({ directory: path.join(root, "runs") });
  t.after(() => ledger.close());
  return { assets, ledger, root };
}

function workflow(nodes: WorkflowNode[], edges: WorkflowEdge[]): WorkflowDocV1 {
  return { schemaVersion: 1, id: "wf", title: "T", revision: 1, createdAt: 0, updatedAt: 0, nodes, edges, settings: { concurrency: 1 } };
}
const prompt = (id: string): WorkflowNode => ({ id, type: "prompt", position: at, data: { text: `prompt ${id}` } });
const gen = (id: string): WorkflowNode => ({ id, type: "generate-image", position: at, data: { model: MODEL, count: 1 } });
const out = (id: string): WorkflowNode => ({ id, type: "output", position: at, data: {} });
const link = (source: string, sourcePort: string, target: string, targetPort: string): WorkflowEdge =>
  ({ id: `${source}-${target}-${targetPort}`, source, sourcePort, target, targetPort });

async function start(
  env: Awaited<ReturnType<typeof fixture>>,
  doc: WorkflowDocV1,
  reply: (request: ImageGenerationRequest, index: number) => Promise<ImageGenerationResult> | ImageGenerationResult,
  options: {
    requestLimit?: number;
    controller?: AbortController;
    concurrency?: number;
    runId?: string;
    scope?: RunScope;
    priorOutputs?: Readonly<Record<string, readonly OutputRef[]>>;
    ledger?: RunExecutorDependencies["ledger"];
    deps?: Partial<RunExecutorDependencies>;
    /** A local port refusal (preflight), returned instead of a ready request. */
    refuse?: (request: ImageGenerationRequest) => ImageGenerationPreflight | undefined;
  } = {},
) {
  const scope = options.scope ?? { kind: "all" };
  const runId = options.runId ?? "run-1";
  const planned = planRun(doc, scope, {
    priorOutputs: options.priorOutputs ?? {},
    asset: (assetId) => {
      const record = env.assets.get(assetId);
      return record && { assetId, width: record.width, height: record.height, mediaType: record.mediaType };
    },
    maxRequests: 4,
  });
  assert.ok(planned.ok, planned.ok ? "" : JSON.stringify(planned.issues));
  const calls: ImageGenerationRequest[] = [];
  env.ledger.createRun({
    runId,
    workflowId: doc.id,
    workflowRevision: doc.revision,
    scope,
    requestLimit: options.requestLimit ?? planned.plan.requests.length,
    attempts: planned.plan.steps.map((step) => ({ nodeId: step.nodeId, variant: step.variant, ...(step.provider ? { provider: step.provider.provider, model: step.provider.model } : {}) })),
  });
  const controller = options.controller ?? new AbortController();
  const done = executeRun(
    {
      ledger: options.ledger ?? env.ledger,
      assets: env.assets,
      onChange: () => undefined,
      port: {
        preflight: async (request) =>
          options.refuse?.(request) ?? { kind: "ready", send: async (claim) => {
            if (claim && !claim()) return { kind: "failed", code: "request-limit", message: "No claim." };
            calls.push(request);
            return reply(request, calls.length - 1);
          } },
      },
      ...options.deps,
    },
    { runId, plan: planned.plan, concurrency: options.concurrency ?? 1, signal: controller.signal },
  );
  return { calls, done, controller };
}

const attempts = (env: Awaited<ReturnType<typeof fixture>>, runId = "run-1") =>
  new Map(env.ledger.snapshot(runId)!.attempts.map((attempt) => [attempt.nodeId, attempt]));

test("a Generate step stores validated outputs held by the run, and Output shows them", async (t) => {
  const env = await fixture(t);
  const run = await start(env, workflow([prompt("p"), gen("g"), out("o")], [link("p", "text", "g", "prompt"), link("g", "images", "o", "images")]), () => generated(1));
  assert.equal(await run.done, "succeeded");
  assert.deepEqual(run.calls.map((call) => [call.provider, call.model, call.prompt, call.references.length]), [["openrouter", MODEL.id, "prompt p", 0]]);
  const byNode = attempts(env);
  const output = byNode.get("g")!.output;
  assert.equal(output.length, 1);
  assert.deepEqual(byNode.get("o")!.output, output);
  assert.deepEqual([byNode.get("g")!.costUsd, byNode.get("g")!.costStatus], [0.039, "reported"]);
  assert.deepEqual(env.assets.holders(output[0]!.assetId), [{ kind: "images-run", id: "run-1" }]);
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 1);
});

test("a node-only run sends exactly one provider request and records only its own steps", async (t) => {
  const env = await fixture(t);
  const doc = workflow(
    [prompt("p"), gen("a"), gen("b"), out("o")],
    [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt"), link("a", "images", "b", "references"), link("b", "images", "o", "images")],
  );
  const first = await start(env, doc, () => generated(6));
  assert.equal(await first.done, "succeeded");
  assert.equal(first.calls.length, 2);
  const before = attempts(env);

  const second = await start(env, doc, () => generated(7), {
    runId: "run-2",
    scope: { kind: "node-only", nodeId: "b" },
    priorOutputs: { a: before.get("a")!.output },
  });
  assert.equal(await second.done, "succeeded");
  assert.equal(second.calls.length, 1);
  assert.equal(second.calls[0]?.references.length, 1, "a's previous image is reused as b's reference");
  const redo = attempts(env, "run-2");
  assert.deepEqual([...redo.keys()], ["p", "b"]);
  assert.equal(redo.get("b")!.state, "succeeded");
  const summary = env.ledger.snapshot("run-2")!.run;
  assert.deepEqual([summary.requestsSent, summary.requestLimit, summary.scope], [1, 1, { kind: "node-only", nodeId: "b" }]);
  // Nothing downstream was touched: o still holds the image from the first run.
  assert.deepEqual(env.ledger.latestOutputs("wf").o, before.get("o")!.output);
  assert.notDeepEqual(env.ledger.latestOutputs("wf").b, before.get("b")!.output);
});

test("Image Input references reach the provider as the stored bytes", async (t) => {
  const env = await fixture(t);
  const bytes = pngBytes(12, 12, 3);
  const asset = await env.assets.put({ bytes });
  const doc = workflow(
    [prompt("p"), { id: "i", type: "image-input", position: at, data: { assetId: asset.assetId } }, gen("g")],
    [link("p", "text", "g", "prompt"), link("i", "image", "g", "references")],
  );
  const run = await start(env, doc, () => generated(2));
  await run.done;
  assert.equal(run.calls[0]?.references[0]?.mimeType, "image/png");
  assert.deepEqual([...run.calls[0]!.references[0]!.bytes], [...bytes]);
});

test("the run's request counter refuses a provider call beyond its limit", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const run = await start(env, doc, () => generated(3), { requestLimit: 1 });
  assert.equal(await run.done, "partial");
  assert.equal(run.calls.length, 1);
  const refused = attempts(env).get("b")!;
  assert.deepEqual([refused.state, refused.errorCode, refused.mayHaveBeenBilled], ["failed", "request-limit", false]);
});

test("cancel aborts the in-flight request, never starts queued ones and records may-have-been-billed", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const run = await start(env, doc, (request) =>
    new Promise((resolve) => request.signal.addEventListener("abort", () => resolve({ kind: "failed", code: "aborted", message: "Cancelled." }))),
  );
  while (run.calls.length === 0) await new Promise((resolve) => setImmediate(resolve));
  run.controller.abort("user-cancel");
  assert.equal(await run.done, "cancelled");
  assert.equal(run.calls.length, 1);
  const byNode = attempts(env);
  assert.deepEqual([byNode.get("a")!.state, byNode.get("a")!.mayHaveBeenBilled], ["cancelled", true]);
  assert.deepEqual([byNode.get("b")!.state, byNode.get("b")!.mayHaveBeenBilled], ["cancelled", false]);
  assert.equal(env.ledger.snapshot("run-1")!.run.endReason, "user-cancel");
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 1, "the queued request was never claimed");
});

test("a result that settles before the abort is observed is kept and marked cancel-requested", async (t) => {
  const env = await fixture(t);
  let finish!: (result: ImageGenerationResult) => void;
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => new Promise((resolve) => (finish = resolve)));
  while (run.calls.length === 0) await new Promise((resolve) => setImmediate(resolve));
  env.ledger.requestCancel("run-1");
  run.controller.abort("user-cancel");
  finish(generated(4));
  await run.done;
  const kept = attempts(env).get("g")!;
  assert.deepEqual([kept.state, kept.cancelRequested, kept.output.length], ["succeeded", true, 1]);
});

test("a local port refusal is recorded unsent: no claim, no submitted time, never may-have-been-billed", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const run = await start(env, doc, () => generated(5), {
    requestLimit: 2,
    refuse: () => ({ kind: "failed", code: "references-unsupported", message: "This image model does not accept reference images." }),
  });
  assert.equal(await run.done, "failed");
  assert.equal(run.calls.length, 0);
  for (const attempt of [attempts(env).get("a")!, attempts(env).get("b")!]) {
    assert.deepEqual(
      [attempt.state, attempt.errorCode, attempt.submittedAt, attempt.mayHaveBeenBilled],
      ["failed", "references-unsupported", undefined, false],
    );
  }
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 0);
});

test("a run with no room left in image storage refuses before claiming, so nothing is paid for", async (t) => {
  const env = await fixture(t);
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(17), {
    deps: {
      assets: {
        read: (assetId) => env.assets.read(assetId),
        put: (input) => env.assets.put(input),
        retain: (holder, ids) => env.assets.retain(holder, ids),
        usage: () => ({ assets: 10, bytes: 95 * 1024 * 1024 }),
      },
      storageLimits: { maxAssets: 1_000, maxTotalBytes: 100 * 1024 * 1024 },
    },
  });
  assert.equal(await run.done, "failed");
  assert.equal(run.calls.length, 0);
  const attempt = attempts(env).get("g")!;
  assert.deepEqual([attempt.errorCode, attempt.mayHaveBeenBilled], ["storage-full", false]);
  assert.match(attempt.errorMessage!, /storage is full, so this request was not sent/u);
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 0);
});

test("sibling Generate steps share the last four asset slots", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const run = await start(env, doc, (_request, index) => generated(index, 4), {
    concurrency: 2, deps: { storageLimits: { maxAssets: 4, maxTotalBytes: 1e9 } },
  });
  assert.equal(await run.done, "partial");
  assert.equal(env.assets.usage().assets, 4);
  assert.equal(run.calls.length, 1);
  const refused = [...attempts(env).values()].find((attempt) => attempt.errorCode === "storage-full");
  assert.ok(refused);
  assert.equal(refused.submittedAt, undefined);
  assert.equal(refused.mayHaveBeenBilled, false);
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 1);
});

test("separate workflows share reserved bytes and release them after a provider error", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]);
  const deps = { storageLimits: { maxAssets: 100, maxTotalBytes: 8 * 1024 * 1024 } };
  let release!: (result: ImageGenerationResult) => void;
  const first = await start(env, doc, () => new Promise((resolve) => { release = resolve; }), { deps });
  while (!first.calls.length) await new Promise((resolve) => setImmediate(resolve));
  const other = { ...doc, id: "second" };
  const second = await start(env, other, () => generated(1), { deps, runId: "second" });
  assert.equal(await second.done, "failed");
  assert.equal(second.calls.length, 0);
  assert.equal(attempts(env, "second").get("g")?.errorCode, "storage-full");
  release({ kind: "failed", code: "provider-error", message: "Provider failed." });
  await first.done;
  const retry = await start(env, other, () => generated(2), { deps, runId: "retry" });
  assert.equal(await retry.done, "succeeded");
  assert.equal(retry.calls.length, 1);
});

for (const remove of ["before preflight", "after preflight", "keep key"] as const) {
  test(`a queued Generate step accounts only authenticated dispatches: ${remove}`, async (t) => {
    const env = await fixture(t);
    const transport = fakeFetch(() => json({ detail: "Rejected by provider" }, 401));
    const runtime = new ImageGenerationRuntime({
      settings: createImageGenerationSettingsStore(() => env.root),
      credentials: new MemoryCredentialStore(),
      authContext: { env: async () => undefined, fileExists: async () => false },
      openRouterModels: () => [], fetch: transport.fetch,
    });
    await runtime.setKey("replicate", "r8_local_fixture");
    const port = createPiImageGenerationPort({ models: runtime.models, providerLabel: (provider) => provider });
    const model = (await port.listModels()).find((entry) => entry.provider === "replicate")!;
    const node: WorkflowNode = {
      id: "g",
      type: "generate-image",
      position: at,
      data: { model: { provider: model.provider, id: model.model }, count: 1 },
    };
    const doc = workflow([prompt("p"), node], [link("p", "text", "g", "prompt")]);
    if (remove === "before preflight") await runtime.removeKey("replicate");
    const run = await start(env, doc, () => { throw new Error("unexpected fixture port"); }, {
      deps: {
        port: {
          async preflight(request) {
            const checked = await port.preflight(request);
            if (remove === "after preflight") {
              assert.equal(checked.kind, "ready");
              await runtime.removeKey("replicate");
            }
            return checked;
          },
        },
      },
    });
    assert.equal(await run.done, "failed");
    const attempt = attempts(env).get("g")!;
    const sent = remove === "keep key";
    assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, sent ? 1 : 0);
    assert.equal(transport.requests.length, sent ? 1 : 0);
    assert.equal(attempt.mayHaveBeenBilled, sent);
    assert.equal(attempt.submittedAt !== undefined, sent);
    assert.equal(attempt.errorCode, sent ? "provider-error" : "unknown-model");
  });
}

test("space that garbage collection can reclaim is collected before the storage check refuses", async (t) => {
  const env = await fixture(t);
  // Usage counts unheld assets past their grace until a collection removes them.
  let used = { assets: 10, bytes: 95 * 1024 * 1024 };
  let collections = 0;
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(18), {
    deps: {
      assets: {
        read: (assetId) => env.assets.read(assetId),
        put: (input) => env.assets.put(input),
        retain: (holder, ids) => env.assets.retain(holder, ids),
        usage: () => used,
        collectGarbage: async () => {
          collections += 1;
          used = { assets: 2, bytes: 10 * 1024 * 1024 };
          return { deletedAssets: 8, freedBytes: 85 * 1024 * 1024 };
        },
      },
      storageLimits: { maxAssets: 1_000, maxTotalBytes: 100 * 1024 * 1024 },
    },
  });
  assert.equal(await run.done, "succeeded");
  assert.equal(collections, 1);
  assert.equal(run.calls.length, 1);
  assert.equal(attempts(env).get("g")!.state, "succeeded");
});

test("a full or failing image store after a paid result is reported as a storage error, not bad output", async (t) => {
  const env = await fixture(t);
  const cases = [
    { runId: "full", error: new StudioAssetError("quota", "Studio asset storage is full."), code: "storage-full", copy: /may have been billed, but Aiden's image storage is full/u },
    { runId: "io", error: Object.assign(new Error("EIO: i/o error, write"), { code: "EIO" }), code: "storage-failed", copy: /may have been billed, but Aiden could not save it/u },
  ];
  for (const { runId, error, code, copy } of cases) {
    const issues: unknown[] = [];
    const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(18), {
      runId,
      deps: {
        assets: {
          read: (assetId) => env.assets.read(assetId),
          put: async () => {
            throw error;
          },
          retain: (holder, ids) => env.assets.retain(holder, ids),
        },
        reportIssue: (issue) => issues.push(issue),
      },
    });
    assert.equal(await run.done, "failed");
    const attempt = attempts(env, runId).get("g")!;
    assert.deepEqual([attempt.errorCode, attempt.mayHaveBeenBilled, attempt.costUsd], [code, true, 0.039]);
    assert.match(attempt.errorMessage!, copy);
    assert.deepEqual(issues, [error], "the storage failure is reported, not swallowed");
  }
});

test("a result that arrives after an executor fault gave up is not held by the ended run", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const broken: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => {
      if (updates.some((update) => update.nodeId === "a")) throw new Error("disk full");
      env.ledger.finishAttempts(updates);
    },
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => env.ledger.terminateRun(...args),
  };
  let late!: (result: ImageGenerationResult) => void;
  const retained: string[] = [];
  const issues: unknown[] = [];
  let reported!: () => void;
  const lateReported = new Promise<void>((resolve) => (reported = resolve));
  const run = await start(
    env,
    doc,
    (_request, index) => (index === 0 ? generated(32) : new Promise<ImageGenerationResult>((resolve) => (late = resolve))),
    {
      ledger: broken,
      concurrency: 2,
      requestLimit: 2,
      deps: {
        faultWaitMs: 25,
        reportIssue: (issue) => {
          issues.push(issue);
          reported();
        },
        assets: {
          read: (assetId) => env.assets.read(assetId),
          put: (input) => env.assets.put(input),
          retain: (holder, ids) => {
            retained.push(...ids);
            env.assets.retain(holder, ids);
          },
        },
      },
    },
  );
  await assert.rejects(run.done, /disk full/u);
  const before = retained.length;
  late(generated(33));
  await lateReported;
  assert.equal(retained.length, before, "nothing new is held for the terminated run");
  assert.match(String(issues[0]), /arrived after the run ended/u);
  assert.equal(attempts(env).get("b")!.output.length, 0);
});

test("when recording a success fails, the images that attempt held are released", async (t) => {
  const env = await fixture(t);
  const failing: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => {
      if (updates.some((update) => update.state === "succeeded" && update.nodeId === "g")) throw new Error("disk full");
      env.ledger.finishAttempts(updates);
    },
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => env.ledger.terminateRun(...args),
  };
  const retained: string[] = [];
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(34), {
    ledger: failing,
    deps: {
      assets: {
        read: (assetId) => env.assets.read(assetId),
        put: (input) => env.assets.put(input),
        retain: (holder, ids) => {
          retained.push(...ids);
          env.assets.retain(holder, ids);
        },
        release: (holder, ids) => env.assets.release(holder, ids),
      },
    },
  });
  assert.equal(await run.done, "failed");
  assert.equal(retained.length, 1);
  assert.deepEqual(env.assets.holders(retained[0]!), [], "the unrecorded image is no longer held");
  const attempt = attempts(env).get("g")!;
  assert.deepEqual([attempt.state, attempt.errorCode, attempt.output.length], ["failed", "executor-fault", 0]);
});

test("output the asset store rejects fails as output-invalid and is still marked billed", async (t) => {
  const env = await fixture(t);
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => ({
    kind: "images",
    truncated: false,
    usage: usage(0.02),
    images: [{ mimeType: "image/png", bytes: new Uint8Array([1, 2, 3]), width: 1, height: 1 }],
  }));
  assert.equal(await run.done, "failed");
  const failed = attempts(env).get("g")!;
  assert.deepEqual([failed.state, failed.errorCode, failed.mayHaveBeenBilled, failed.costUsd], ["failed", "output-invalid", true, 0.02]);
});

test("a failed or faulting provider request is never retried by the executor", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  // Plenty of request headroom: only the executor's own choice stops a second call.
  const run = await start(env, doc, (_request, index) => {
    if (index === 0) return { kind: "failed", code: "provider-error", message: "Upstream said no." };
    throw new Error("port broke its never-throws contract");
  }, { requestLimit: 4 });
  assert.equal(await run.done, "failed");
  assert.equal(run.calls.length, 2, "one call per Generate node, none repeated");
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 2);
  const byNode = attempts(env);
  assert.deepEqual([byNode.get("a")!.state, byNode.get("a")!.errorCode, byNode.get("a")!.mayHaveBeenBilled], ["failed", "provider-error", true]);
  assert.deepEqual([byNode.get("b")!.state, byNode.get("b")!.mayHaveBeenBilled], ["failed", true]);
});

test("the run is finished only once every attempt is terminal; otherwise it is terminated", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("g"), out("o")], [link("p", "text", "g", "prompt"), link("g", "images", "o", "images")]);
  const calls: string[] = [];
  const tracking: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => env.ledger.finishAttempts(updates),
    finishRun: (...args) => { calls.push("finishRun"); env.ledger.finishRun(...args); },
    terminateRun: (...args) => { calls.push("terminateRun"); env.ledger.terminateRun(...args); },
  };
  const clean = await start(env, doc, () => generated(8), { ledger: tracking });
  assert.equal(await clean.done, "succeeded");
  assert.deepEqual(calls, ["finishRun"]);
  assert.equal(env.ledger.snapshot("run-1")!.run.state, "succeeded");

  // A lost write leaves Output queued: finishing the run would hide a live attempt.
  calls.length = 0;
  const lossy: RunExecutorDependencies["ledger"] = {
    ...tracking,
    finishAttempts: (updates) => env.ledger.finishAttempts(updates.filter((update) => update.nodeId !== "o")),
  };
  const faulty = await start(env, doc, () => generated(9), { runId: "run-2", ledger: lossy });
  assert.equal(await faulty.done, "failed");
  assert.deepEqual(calls, ["terminateRun"]);
  const snapshot = env.ledger.snapshot("run-2")!;
  assert.equal(snapshot.run.state, "failed");
  assert.equal(snapshot.run.endReason, "executor-fault");
  assert.ok(snapshot.attempts.every((attempt) => attempt.state !== "queued" && attempt.state !== "running"));
  assert.equal(snapshot.attempts.find((attempt) => attempt.nodeId === "g")!.state, "succeeded");
});

test("a cancel that lands just before the claim sends nothing and records a cancel, not a spent budget", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]);
  const controller = new AbortController();
  const racing: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => {
      env.ledger.requestCancel(args[0]);
      controller.abort("user-cancel");
      return env.ledger.claimProviderRequest(...args);
    },
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => env.ledger.finishAttempts(updates),
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => env.ledger.terminateRun(...args),
  };
  const run = await start(env, doc, () => generated(10), { controller, ledger: racing });
  assert.equal(await run.done, "cancelled");
  assert.equal(run.calls.length, 0);
  const attempt = attempts(env).get("g")!;
  assert.deepEqual([attempt.state, attempt.mayHaveBeenBilled, attempt.errorCode], ["cancelled", false, undefined]);
  assert.equal(env.ledger.snapshot("run-1")!.run.requestsSent, 0);
});

test("a throwing port or asset store fails that attempt as executor-fault and keeps any reported cost", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const run = await start(
    env,
    doc,
    (_request, index) => {
      if (index === 0) throw new Error("port broke its never-throws contract");
      return generated(11);
    },
    {
      requestLimit: 2,
      concurrency: 2,
      deps: {
        assets: {
          read: (assetId) => env.assets.read(assetId),
          put: (input) => env.assets.put(input),
          retain: () => {
            throw new Error("holder table unavailable");
          },
        },
      },
    },
  );
  assert.equal(await run.done, "failed");
  const byNode = attempts(env);
  assert.deepEqual(
    [byNode.get("a")!.state, byNode.get("a")!.errorCode, byNode.get("a")!.mayHaveBeenBilled, byNode.get("a")!.costStatus],
    ["failed", "executor-fault", true, "unavailable"],
  );
  assert.deepEqual(
    [byNode.get("b")!.state, byNode.get("b")!.errorCode, byNode.get("b")!.costUsd, byNode.get("b")!.costStatus],
    ["failed", "executor-fault", 0.039, "reported"],
  );
  assert.equal(byNode.get("b")!.output.length, 0, "an image the run could not hold is not published");
});

test("a ledger fault before the claim fails the step as executor-fault and sends nothing", async (t) => {
  const env = await fixture(t);
  const faulty: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: () => {
      throw new Error("database is locked");
    },
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => env.ledger.finishAttempts(updates),
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => env.ledger.terminateRun(...args),
  };
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(12), { ledger: faulty });
  assert.equal(await run.done, "failed");
  assert.equal(run.calls.length, 0);
  const attempt = attempts(env).get("g")!;
  assert.deepEqual([attempt.state, attempt.errorCode, attempt.mayHaveBeenBilled], ["failed", "executor-fault", false]);
});

test("an executor fault aborts in-flight provider requests and waits for them before ending the run", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const order: string[] = [];
  // The ledger cannot record node a's result: a store failure inside the scheduler.
  const broken: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => {
      if (updates.some((update) => update.nodeId === "a")) throw new Error("disk full");
      env.ledger.finishAttempts(updates);
    },
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => {
      order.push("terminateRun");
      env.ledger.terminateRun(...args);
    },
  };
  let held!: AbortSignal;
  const run = await start(
    env,
    doc,
    (request, index) => {
      if (index === 0) return generated(13);
      held = request.signal;
      return new Promise((resolve) =>
        request.signal.addEventListener("abort", () => {
          order.push("request-aborted");
          resolve({ kind: "failed", code: "aborted", message: "Cancelled." });
        }),
      );
    },
    { ledger: broken, concurrency: 2, requestLimit: 2 },
  );
  await assert.rejects(run.done, /disk full/u);
  assert.equal(run.controller.signal.aborted, false, "the user never cancelled");
  assert.equal(held.aborted, true);
  assert.deepEqual(order, ["request-aborted", "terminateRun"]);
  const snapshot = env.ledger.snapshot("run-1")!;
  assert.deepEqual([snapshot.run.state, snapshot.run.endReason], ["failed", "executor-fault"]);
  // The fault stopped this request, not the user: it is a failure that may have been billed, never "cancelled".
  const b = attempts(env).get("b")!;
  assert.deepEqual([b.state, b.errorCode, b.mayHaveBeenBilled], ["failed", "executor-fault", true]);
  assert.ok(snapshot.attempts.every((attempt) => attempt.state !== "queued" && attempt.state !== "running"));
});

test("an executor fault does not wait forever for a request that ignores the abort", async (t) => {
  const env = await fixture(t);
  const doc = workflow([prompt("p"), gen("a"), gen("b")], [link("p", "text", "a", "prompt"), link("p", "text", "b", "prompt")]);
  const broken: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => {
      if (updates.some((update) => update.nodeId === "a")) throw new Error("disk full");
      env.ledger.finishAttempts(updates);
    },
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: (...args) => env.ledger.terminateRun(...args),
  };
  const run = await start(
    env,
    doc,
    (_request, index) => (index === 0 ? generated(31) : new Promise<ImageGenerationResult>(() => undefined)),
    { ledger: broken, concurrency: 2, requestLimit: 2, deps: { faultWaitMs: 25 } },
  );
  await assert.rejects(run.done, /disk full/u);
  const snapshot = env.ledger.snapshot("run-1")!;
  assert.deepEqual([snapshot.run.state, snapshot.run.endReason], ["failed", "executor-fault"]);
  const b = attempts(env).get("b")!;
  assert.deepEqual([b.state, b.mayHaveBeenBilled], ["failed", true]);
  const next = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(33), {
    runId: "after-fault", deps: { storageLimits: { maxAssets: env.assets.usage().assets + 4, maxTotalBytes: 1e9 } },
  });
  assert.equal(await next.done, "succeeded", "an unresponsive provider cannot reserve the last four slots forever");
});

test("a failing terminateRun is reported without masking the original executor error", async (t) => {
  const env = await fixture(t);
  const issues: unknown[] = [];
  const broken: RunExecutorDependencies["ledger"] = {
    claimProviderRequest: (...args) => env.ledger.claimProviderRequest(...args),
    snapshot: (runId) => env.ledger.snapshot(runId),
    finishAttempts: (updates) => {
      if (updates.some((update) => update.nodeId === "g")) throw new Error("disk full");
      env.ledger.finishAttempts(updates);
    },
    finishRun: (...args) => env.ledger.finishRun(...args),
    terminateRun: () => {
      throw new Error("terminate failed too");
    },
  };
  const run = await start(env, workflow([prompt("p"), gen("g")], [link("p", "text", "g", "prompt")]), () => generated(14), {
    ledger: broken,
    deps: { reportIssue: (error) => issues.push(error) },
  });
  await assert.rejects(run.done, /disk full/u);
  assert.deepEqual(issues.map((issue) => (issue as Error).message), ["terminate failed too"]);
});

test("throwing change and request callbacks cannot fail a step or mislabel an unsent request", async (t) => {
  const env = await fixture(t);
  const lifecycle: string[] = [];
  const run = await start(env, workflow([prompt("p"), gen("g"), out("o")], [link("p", "text", "g", "prompt"), link("g", "images", "o", "images")]), () => generated(15), {
    deps: {
      onChange: () => {
        throw new Error("renderer is gone");
      },
      onRequestStart: () => {
        lifecycle.push("start");
        throw new Error("start listener broke");
      },
      onRequestEnd: () => {
        lifecycle.push("end");
        throw new Error("end listener broke");
      },
    },
  });
  assert.equal(await run.done, "succeeded");
  assert.equal(run.calls.length, 1);
  assert.deepEqual(lifecycle, ["start", "end"]);
  const attempt = attempts(env).get("g")!;
  assert.deepEqual([attempt.state, attempt.errorCode, attempt.output.length], ["succeeded", undefined, 1]);
});

test("a run concurrency of zero still runs, one request at a time", async (t) => {
  const env = await fixture(t);
  const ids = ["a", "b", "c", "d"];
  const doc = workflow([prompt("p"), ...ids.map(gen)], ids.map((id) => link("p", "text", id, "prompt")));
  let running = 0;
  let peak = 0;
  const run = await start(
    env,
    doc,
    async () => {
      running += 1;
      peak = Math.max(peak, running);
      await new Promise((resolve) => setTimeout(resolve, 5));
      running -= 1;
      return generated(16);
    },
    { concurrency: 0 },
  );
  assert.equal(await run.done, "succeeded");
  assert.equal(run.calls.length, 4);
  assert.equal(peak, 1);
});

test("llm-prompt enhances prompt before generate-image and records textOutput in the run snapshot", async (t) => {
  const env = await fixture(t);
  const doc = workflow(
    [
      { id: "p", type: "prompt", position: { x: 0, y: 0 }, data: { text: "ceramic teapot" } },
      { id: "llm", type: "llm-prompt", position: { x: 200, y: 0 }, data: { preset: "photorealistic" } },
      gen("g"),
      out("o"),
    ],
    [
      link("p", "text", "llm", "prompt"),
      link("llm", "text", "g", "prompt"),
      link("g", "images", "o", "images"),
    ],
  );
  const run = await start(env, doc, () => generated(21), {
    deps: {
      llmPort: {
        enhance: async (request) => ({
          text: `Enhanced photorealistic: ${request.prompt}`,
          model: { provider: "openai", id: "gpt-4.1-mini" },
        }),
      },
    },
  });
  assert.equal(await run.done, "succeeded");
  assert.equal(run.calls.length, 1);
  assert.equal(run.calls[0]?.prompt, "Enhanced photorealistic: ceramic teapot");
  const byNode = attempts(env);
  assert.equal(byNode.get("llm")?.state, "succeeded");
  assert.equal(byNode.get("llm")?.textOutput, "Enhanced photorealistic: ceramic teapot");
  assert.equal(byNode.get("o")?.output.length, 1);
});

test("prompt-list fans out generate-image variants and aggregates every generated image into Output and latestOutputs", async (t) => {
  const env = await fixture(t);
  const doc = workflow(
    [
      { id: "pl", type: "prompt-list", position: { x: 0, y: 0 }, data: { items: ["First", "Second", "Third"] } },
      gen("g"),
      out("o"),
    ],
    [
      link("pl", "text", "g", "prompt"),
      link("g", "images", "o", "images"),
    ],
  );
  const run = await start(env, doc, (_request, index) => generated(40 + index), {
    requestLimit: 3,
    concurrency: 2,
  });
  assert.equal(await run.done, "succeeded");
  assert.equal(run.calls.length, 3);
  assert.deepEqual(run.calls.map((c) => c.prompt).sort(), ["First", "Second", "Third"]);
  const latest = env.ledger.latestOutputs("wf");
  assert.equal(latest.g?.length, 3);
  assert.equal(latest.o?.length, 3);
  assert.equal(env.ledger.generatedAttempts("wf", 10).length, 3);
});
