// Behavioral tests for ComponentSnapshotQueue (design mode v2 Phase 6c,
// S443, R2-M1, M4, M5, n3, n4).

import assert from "node:assert/strict";
import test from "node:test";
import type { DesignBoardSnapshot } from "../../../../renderer/shared/design-app.js";
import type {
  ComponentSnapshotRenderRequest,
  ComponentSnapshotRenderResult,
} from "../app-frames/app-export.js";
import { createDesignZoomGate } from "../zoom-gate.js";
import {
  COMPONENT_SNAPSHOT_MAX_QUEUED,
  createComponentSnapshotQueue,
  type ComponentSnapshotJobInput,
} from "./component-snapshot-queue.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function sampleJob(overrides: Partial<ComponentSnapshotJobInput> = {}): ComponentSnapshotJobInput {
  const frameId = overrides.frameId ?? "card-1";
  const origin = overrides.origin ?? "http://127.0.0.1:5174";
  return {
    workspaceId: "ws-1",
    appRoot: ".",
    frameId,
    senderId: 1,
    origin,
    url: `${origin}/__aiden/card?file=src%2FButton.canvas.tsx&export=${frameId}`,
    width: 280,
    height: 160,
    appScheme: "light",
    verifyRunning: async () => "ok",
    ...overrides,
  };
}

function okPng(tag: string, width = 280, height = 160): ComponentSnapshotRenderResult {
  return { ok: true, dataUrl: `data:image/png;base64,${tag}`, width, height, bytes: tag.length };
}

test("executes captures strictly sequentially (concurrency 1) in FIFO order and returns rendered metadata", async () => {
  let inFlight = 0;
  let maxInFlight = 0;
  const started: string[] = [];
  const gates = [
    deferred<ComponentSnapshotRenderResult>(),
    deferred<ComponentSnapshotRenderResult>(),
    deferred<ComponentSnapshotRenderResult>(),
  ];
  const queue = createComponentSnapshotQueue({
    render: async (req) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      const idx = started.length;
      started.push(req.url);
      try {
        return await gates[idx]!.promise;
      } finally {
        inFlight -= 1;
      }
    },
  });

  const p1 = queue.enqueue(
    sampleJob({ frameId: "c1", width: 280, height: 160, appScheme: "light" }),
  );
  const p2 = queue.enqueue(
    sampleJob({ frameId: "c2", width: 390, height: 600, appScheme: "dark", colorScheme: "dark" }),
  );
  const p3 = queue.enqueue(
    sampleJob({ frameId: "c3", width: 640, height: 320, appScheme: "light" }),
  );

  // Let pump start first job
  await new Promise((r) => setImmediate(r));
  assert.equal(started.length, 1);
  assert.deepEqual(queue.stats(), { active: 1, queued: 2 });

  gates[0]!.resolve(okPng("one", 280, 160));
  const r1 = await p1;
  assert.deepEqual(r1, {
    dataUrl: "data:image/png;base64,one",
    origin: "http://127.0.0.1:5174",
    viewport: { width: 280, height: 160 },
    appScheme: "light",
    frameDark: false,
    width: 280,
    height: 160,
    bytes: 3,
  });

  await new Promise((r) => setImmediate(r));
  assert.equal(started.length, 2);
  gates[1]!.resolve(okPng("two", 390, 600));
  const r2 = await p2;
  assert.deepEqual(r2, {
    dataUrl: "data:image/png;base64,two",
    origin: "http://127.0.0.1:5174",
    viewport: { width: 390, height: 600 },
    appScheme: "dark",
    frameDark: true,
    width: 390,
    height: 600,
    bytes: 3,
  });

  await new Promise((r) => setImmediate(r));
  gates[2]!.resolve(okPng("three", 640, 320));
  const r3 = await p3;
  assert.equal("dataUrl" in r3 && r3.dataUrl, "data:image/png;base64,three");
  assert.equal(maxInFlight, 1);
  assert.deepEqual(queue.stats(), { active: 0, queued: 0 });
});

test("supersedes older queued and in-flight jobs for the same (workspaceId, senderId, frameId)", async () => {
  const signals: AbortSignal[] = [];
  const gates: Array<ReturnType<typeof deferred<ComponentSnapshotRenderResult>>> = [];
  const queue = createComponentSnapshotQueue({
    render: async (_req, signal) => {
      signals.push(signal);
      const d = deferred<ComponentSnapshotRenderResult>();
      gates.push(d);
      signal.addEventListener("abort", () => d.resolve({ ok: false, reason: "empty" }), {
        once: true,
      });
      return d.promise;
    },
  });

  // In-flight supersedence
  const a1 = queue.enqueue(sampleJob({ frameId: "A", senderId: 1 }));
  await new Promise((r) => setImmediate(r));
  assert.equal(signals.length, 1);
  assert.equal(signals[0]!.aborted, false);

  const a2 = queue.enqueue(sampleJob({ frameId: "A", senderId: 1 }));
  assert.equal(signals[0]!.aborted, true, "in-flight job aborted on same-sender supersedence");
  assert.deepEqual(await a1, { error: "superseded" });

  // Queued supersedence while a2 is running
  await new Promise((r) => setImmediate(r));
  const b1 = queue.enqueue(sampleJob({ frameId: "B", senderId: 1 }));
  const b2 = queue.enqueue(sampleJob({ frameId: "B", senderId: 1 }));
  assert.deepEqual(await b1, { error: "superseded" });

  gates[1]!.resolve(okPng("A2"));
  assert.equal(
    "dataUrl" in (await a2) ? ((await a2) as { dataUrl: string }).dataUrl : "",
    "data:image/png;base64,A2",
  );
  await new Promise((r) => setImmediate(r));
  gates[2]!.resolve(okPng("B2"));
  const rb2 = await b2;
  assert.equal("dataUrl" in rb2 && rb2.dataUrl, "data:image/png;base64,B2");
});

test("R2-M1: two windows (distinct senderIds) requesting the same card both receive snapshots without superseding each other", async () => {
  const calls: Array<{ url: string; aborted: boolean }> = [];
  const gates: Array<ReturnType<typeof deferred<ComponentSnapshotRenderResult>>> = [];
  const queue = createComponentSnapshotQueue({
    render: async (req, signal) => {
      const rec = { url: req.url, aborted: false };
      calls.push(rec);
      signal.addEventListener("abort", () => {
        rec.aborted = true;
      });
      const d = deferred<ComponentSnapshotRenderResult>();
      gates.push(d);
      return d.promise;
    },
  });

  const w1 = queue.enqueue(sampleJob({ workspaceId: "ws-1", frameId: "card-7", senderId: 10 }));
  await new Promise((r) => setImmediate(r));
  const w2 = queue.enqueue(sampleJob({ workspaceId: "ws-1", frameId: "card-7", senderId: 20 }));

  assert.equal(calls.length, 1);
  assert.equal(calls[0]!.aborted, false, "sender 20 must NOT abort sender 10's in-flight capture");
  gates[0]!.resolve(okPng("win1"));
  const r1 = await w1;
  assert.equal("dataUrl" in r1 && r1.dataUrl, "data:image/png;base64,win1");

  await new Promise((r) => setImmediate(r));
  assert.equal(calls.length, 2);
  gates[1]!.resolve(okPng("win2"));
  const r2 = await w2;
  assert.equal("dataUrl" in r2 && r2.dataUrl, "data:image/png;base64,win2");
});

test("enforces max queue depth (24) by dropping the oldest queued entry as superseded", async () => {
  const firstGate = deferred<ComponentSnapshotRenderResult>();
  let count = 0;
  const queue = createComponentSnapshotQueue({
    render: async () => {
      count += 1;
      if (count === 1) return firstGate.promise;
      return okPng(`img-${count}`);
    },
  });

  const activeJob = queue.enqueue(sampleJob({ frameId: "active" }));
  await new Promise((r) => setImmediate(r));

  const queuedJobs = [];
  for (let i = 0; i < COMPONENT_SNAPSHOT_MAX_QUEUED + 2; i += 1) {
    queuedJobs.push(queue.enqueue(sampleJob({ frameId: `q-${i}` })));
  }

  assert.equal(queue.stats().queued, COMPONENT_SNAPSHOT_MAX_QUEUED);
  assert.deepEqual(await queuedJobs[0], { error: "superseded" });
  assert.deepEqual(await queuedJobs[1], { error: "superseded" });

  firstGate.resolve(okPng("active"));
  const activeRes = await activeJob;
  assert.equal("dataUrl" in activeRes && activeRes.dataUrl, "data:image/png;base64,active");

  const rest = await Promise.all(queuedJobs.slice(2));
  assert.equal(
    rest.every((r) => "dataUrl" in r),
    true,
  );
});

test("Main n2: when queue is full, drops oldest queued job from the same sender before evicting another window", async () => {
  const firstGate = deferred<ComponentSnapshotRenderResult>();
  let count = 0;
  const queue = createComponentSnapshotQueue({
    render: async () => {
      count += 1;
      if (count === 1) return firstGate.promise;
      return okPng(`img-${count}`);
    },
  });

  const activeJob = queue.enqueue(sampleJob({ frameId: "active", senderId: 1 }));
  await new Promise((r) => setImmediate(r));

  // Sender 2 queues 1 job first (at queue index 0), then sender 1 fills the remaining 23 slots
  const otherWindowJob = queue.enqueue(sampleJob({ frameId: "other-0", senderId: 2 }));
  const floodJobs = [];
  for (let i = 0; i < COMPONENT_SNAPSHOT_MAX_QUEUED - 1; i += 1) {
    floodJobs.push(queue.enqueue(sampleJob({ frameId: `s1-${i}`, senderId: 1 })));
  }
  assert.equal(queue.stats().queued, COMPONENT_SNAPSHOT_MAX_QUEUED);

  // Sender 1 enqueues one more -> must evict sender 1's oldest (s1-0), NOT sender 2's other-0!
  const extra = queue.enqueue(sampleJob({ frameId: "s1-extra", senderId: 1 }));
  assert.deepEqual(await floodJobs[0], { error: "superseded" });

  firstGate.resolve(okPng("active"));
  await activeJob;
  const otherRes = await otherWindowJob;
  assert.equal(
    "dataUrl" in otherRes,
    true,
    "other window's queued job must survive same-sender flood",
  );
  const extraRes = await extra;
  assert.equal("dataUrl" in extraRes, true);
  await Promise.all(floodJobs.slice(1));
});

test("verifyRunning drops stale queued jobs before render and beforeRender runs strictly after verifyRunning", async () => {
  const order: string[] = [];
  let renderCalls = 0;
  const queue = createComponentSnapshotQueue({
    render: async () => {
      renderCalls += 1;
      order.push("render");
      return okPng("ok");
    },
  });

  const r1 = await queue.enqueue(
    sampleJob({ frameId: "stopped", verifyRunning: async () => "app-not-running" }),
  );
  assert.deepEqual(r1, { error: "app-not-running" });
  assert.equal(renderCalls, 0);

  const r2 = await queue.enqueue(
    sampleJob({ frameId: "moved", verifyRunning: async () => "unavailable" }),
  );
  assert.deepEqual(r2, { error: "unavailable" });
  assert.equal(renderCalls, 0);

  const r3 = await queue.enqueue(
    sampleJob({
      frameId: "good",
      verifyRunning: async () => {
        order.push("verify");
        return "ok";
      },
      beforeRender: async () => {
        order.push("clearSettled");
      },
    }),
  );
  assert.equal("dataUrl" in r3, true);
  assert.deepEqual(order, ["verify", "clearSettled", "render"]);
});

test("maps too-large, timeout, empty, failed and thrown render results accurately", async () => {
  const responses: Array<ComponentSnapshotRenderResult | "throw"> = [
    { ok: false, reason: "too-large" },
    { ok: false, reason: "timeout" },
    { ok: false, reason: "empty" },
    { ok: false, reason: "failed" },
    "throw",
  ];
  const queue = createComponentSnapshotQueue({
    render: async () => {
      const next = responses.shift()!;
      if (next === "throw") throw new Error("boom");
      return next;
    },
  });

  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "1" })), { error: "too-large" });
  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "2" })), { error: "timeout" });
  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "3" })), { error: "failed" });
  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "4" })), { error: "failed" });
  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "5" })), { error: "failed" });
});

test("M4: cancelFrames is sender-scoped; cancelWorkspace, cancelSender, syncBoardStatus and dispose cancel matching jobs", async () => {
  const gates = new Map<string, ReturnType<typeof deferred<ComponentSnapshotRenderResult>>>();
  const queue = createComponentSnapshotQueue({
    render: async (req, signal) => {
      const d = deferred<ComponentSnapshotRenderResult>();
      gates.set(req.url, d);
      signal.addEventListener("abort", () => d.resolve({ ok: false, reason: "empty" }), {
        once: true,
      });
      return d.promise;
    },
  });

  // Sender-scoped cancelFrames: sender 1 cancelling leaves sender 2 untouched
  const s1Active = queue.enqueue(sampleJob({ workspaceId: "ws-1", frameId: "f1", senderId: 1 }));
  await new Promise((r) => setImmediate(r));
  const s2Queued = queue.enqueue(sampleJob({ workspaceId: "ws-1", frameId: "f2", senderId: 2 }));
  queue.cancelFrames("ws-1", 1);
  assert.deepEqual(await s1Active, { error: "canceled" });

  await new Promise((r) => setImmediate(r));
  const s2Url = "http://127.0.0.1:5174/__aiden/card?file=src%2FButton.canvas.tsx&export=f2";
  gates.get(s2Url)!.resolve(okPng("s2-survived"));
  const rS2 = await s2Queued;
  assert.equal("dataUrl" in rS2 && rS2.dataUrl, "data:image/png;base64,s2-survived");

  // syncBoardStatus: stopping or restarting (changing since) cancels only that board
  const runningSnap = (
    since: number,
    phase: "running" | "stopped" = "running",
  ): DesignBoardSnapshot => ({
    workspaceId: "ws-1",
    boards: [
      {
        workspaceId: "ws-1",
        appRoot: "app-a",
        frameworkLabel: "Vite",
        phase,
        since,
        origin: "http://127.0.0.1:5174",
        port: 5174,
        runtime: "app-vite",
        revision: since,
      },
      {
        workspaceId: "ws-1",
        appRoot: "app-b",
        frameworkLabel: "Vite",
        phase: "running",
        since: 1,
        origin: "http://127.0.0.1:5175",
        port: 5175,
        runtime: "app-vite",
        revision: 1,
      },
    ],
  });
  queue.syncBoardStatus(runningSnap(1, "running"));
  const jobA = queue.enqueue(
    sampleJob({ workspaceId: "ws-1", appRoot: "app-a", frameId: "fa", senderId: 1 }),
  );
  await new Promise((r) => setImmediate(r));
  const jobB = queue.enqueue(
    sampleJob({
      workspaceId: "ws-1",
      appRoot: "app-b",
      frameId: "fb",
      origin: "http://127.0.0.1:5175",
      senderId: 1,
    }),
  );
  // Board A restarts (since 1 -> 2)
  queue.syncBoardStatus(runningSnap(2, "running"));
  assert.deepEqual(await jobA, { error: "canceled" });

  await new Promise((r) => setImmediate(r));
  const bUrl = "http://127.0.0.1:5175/__aiden/card?file=src%2FButton.canvas.tsx&export=fb";
  gates.get(bUrl)!.resolve(okPng("b-ok"));
  const rB = await jobB;
  assert.equal("dataUrl" in rB && rB.dataUrl, "data:image/png;base64,b-ok");

  // cancelSender & cancelWorkspace & dispose
  const s3 = queue.enqueue(sampleJob({ workspaceId: "ws-2", frameId: "f3", senderId: 3 }));
  await new Promise((r) => setImmediate(r));
  queue.cancelSender(3);
  assert.deepEqual(await s3, { error: "canceled" });

  const ws4 = queue.enqueue(sampleJob({ workspaceId: "ws-4", frameId: "f4", senderId: 4 }));
  await new Promise((r) => setImmediate(r));
  queue.cancelWorkspace("ws-4");
  assert.deepEqual(await ws4, { error: "canceled" });

  const beforeDispose = queue.enqueue(
    sampleJob({ workspaceId: "ws-5", frameId: "f5", senderId: 5 }),
  );
  await new Promise((r) => setImmediate(r));
  queue.dispose();
  assert.deepEqual(await beforeDispose, { error: "canceled" });
  assert.deepEqual(await queue.enqueue(sampleJob({ frameId: "after-dispose" })), {
    error: "canceled",
  });
});

test("per-capture zoom gate entry does not starve a 2x file-frame export queued behind capture #1", async () => {
  const gate = createDesignZoomGate();
  const order: string[] = [];
  const cap1Gate = deferred<void>();
  let callIndex = 0;

  const queue = createComponentSnapshotQueue({
    render: async (_req: ComponentSnapshotRenderRequest, signal: AbortSignal) => {
      const idx = ++callIndex;
      const leave = await gate.enter(1, signal);
      order.push(`snapshot-${idx}`);
      try {
        if (idx === 1) await cap1Gate.promise;
        return okPng(`s${idx}`);
      } finally {
        leave();
      }
    },
  });

  const s1 = queue.enqueue(sampleJob({ frameId: "c1" }));
  const s2 = queue.enqueue(sampleJob({ frameId: "c2" }));
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(order, ["snapshot-1"]);

  // While snapshot-1 holds zoom 1, a 2x file-frame PNG export enters the gate
  const export2x = gate.enter(2).then((leave) => {
    order.push("export-2x");
    leave();
  });

  cap1Gate.resolve();
  await Promise.all([s1, s2, export2x]);
  assert.deepEqual(order, ["snapshot-1", "export-2x", "snapshot-2"]);
});
