import assert from "node:assert/strict";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { DurableJobService, type DurableJobRuntime } from "./service.js";
import type { CorruptJobRowWarning } from "./store.js";
import { DurableJobWorker } from "./worker.js";
import { checkpoint, deferred, evidence, fixture, input } from "./test-fixture.js";

async function until(description: string, predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (predicate()) return;
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
  throw new Error(`Timed out waiting for ${description}.`);
}

test("a long-running job does not stop the worker from claiming a later job", async (t) => {
  const f = fixture(t);
  const started: string[] = [];
  const releaseFirst = deferred();
  const runtime: DurableJobRuntime = {
    validateInput: async () => undefined,
    acquire: async (job) => {
      let current = evidence("not_started");
      return {
        evidence: async () => current,
        appendInput: async (context) => {
          context.beforeCommit();
          return { ...checkpoint, inputMessageId: job.input.messageId };
        },
        execute: async (context) => {
          context.beforeEffect();
          started.push(job.input.chatId);
          if (job.input.chatId === "chat-long") await releaseFirst.promise;
          current = evidence("completed");
          return current;
        },
        close: async () => undefined,
      };
    },
  };
  const service = new DurableJobService(f.store, runtime);
  const errors: unknown[] = [];
  const worker = new DurableJobWorker(service, (error) => void errors.push(error));
  t.after(async () => {
    releaseFirst.resolve();
    await worker.stop();
  });

  const long = await service.enqueue({ ...input, chatId: "chat-long" }, "actor", "long");
  const firstTick = worker.tick();
  await until("the long job to start", () => started.includes("chat-long"));
  const short = await service.enqueue(
    { ...input, chatId: "chat-short", messageId: "message-short", turnId: "turn-short" },
    "actor",
    "short",
  );
  const secondTick = worker.tick();
  await until("the later job to be claimed", () => f.store.get(short.id).state === "succeeded");

  assert.deepEqual(started, ["chat-long", "chat-short"]);
  assert.notEqual(f.store.get(long.id).state, "succeeded", "the long job is still running");
  releaseFirst.resolve();
  await Promise.all([firstTick, secondTick]);
  assert.equal(f.store.get(long.id).state, "succeeded");
  assert.deepEqual(errors, []);
});

test("shutdown still waits for a cancelled attempt after the same job is reclaimed", async (t) => {
  const f = fixture(t);
  const release = deferred();
  let reserved = false;
  let executions = 0;
  const runtime: DurableJobRuntime = {
    validateInput: async () => undefined,
    // The chat stays reserved until the first attempt's runtime settles, so a reclaim cannot run it.
    acquire: async (job) => {
      if (reserved) return null;
      reserved = true;
      let current = evidence("not_started");
      return {
        evidence: async () => current,
        appendInput: async (context) => {
          context.beforeCommit();
          return { ...checkpoint, inputMessageId: job.input.messageId };
        },
        execute: async (context) => {
          context.beforeEffect();
          executions += 1;
          // This runtime does not settle on abort.
          await release.promise;
          current = evidence("completed");
          return current;
        },
        close: async () => {
          reserved = false;
        },
      };
    },
  };
  const service = new DurableJobService(f.store, runtime);
  const worker = new DurableJobWorker(service, () => undefined);
  t.after(async () => {
    release.resolve();
    await worker.stop();
  });

  const job = await service.enqueue(input, "actor", "job");
  const first = worker.tick();
  await until("the first attempt to run", () => executions === 1);
  f.store.control({
    actor: "actor",
    key: "cancel",
    jobId: job.id,
    expectedRevision: f.store.get(job.id).revision,
    action: "cancel",
  });
  worker.notifyControl(job.id);
  // The cancel released the lease, so a later tick reclaims the job to reconcile it.
  await worker.tick();
  assert.equal(executions, 1, "the reclaim never runs the job again");

  assert.equal(await worker.stop(0), false, "the first attempt still holds the chat");
  release.resolve();
  await first;
  assert.equal(reserved, false);
});

test("started worker disarms timers when idle, wakes immediately on enqueue, and sleeps until lease expiry", async (t) => {
  const f = fixture(t);
  const errors: unknown[] = [];
  const runtime: DurableJobRuntime = {
    validateInput: async () => undefined,
    acquire: async (job) => {
      let current = evidence("not_started");
      return {
        evidence: async () => current,
        appendInput: async (context) => {
          context.beforeCommit();
          return { ...checkpoint, inputMessageId: job.input.messageId };
        },
        execute: async (context) => {
          context.beforeEffect();
          current = evidence("completed");
          return current;
        },
        close: async () => undefined,
      };
    },
  };
  const service = new DurableJobService(f.store, runtime);
  const worker = new DurableJobWorker(service, (error) => errors.push(error));
  t.after(async () => {
    await worker.stop();
  });

  const waitForCondition = async (description: string, predicate: () => boolean) => {
    const deadline = Date.now() + 2_000;
    while (!predicate()) {
      if (Date.now() > deadline) throw new Error(`Timed out waiting for ${description}.`);
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };

  let claims = 0;
  const origClaim = f.store.claim.bind(f.store);
  f.store.claim = (owner) => {
    claims += 1;
    return origClaim(owner);
  };

  assert.equal(f.store.nextWakeState().wakeAt, null);
  worker.start();
  await waitForCondition("initial start claim check", () => claims >= 1);
  const claimsAfterStart = claims;

  // Idle period with 0 unresolved jobs must not spin a 1s periodic poll.
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(claims, claimsAfterStart);
  assert.equal(f.store.nextWakeState().wakeAt, null);

  // Enqueuing wakes the idle worker automatically via store onChange.
  const job = await service.enqueue(input, "actor", "wake-enqueue");
  await waitForCondition(
    "event-driven enqueue completion",
    () => f.store.get(job.id).state === "succeeded",
  );
  assert.equal(f.store.nextWakeState().wakeAt, null);

  // An active foreign lease schedules nextWakeState to its exact lease expiry instead of null.
  await worker.stop();
  const job2 = await service.enqueue(
    { ...input, chatId: "chat-2", messageId: "message-2", turnId: "turn-2" },
    "actor",
    "wake-lease",
  );
  const leased = f.store.claim("other-worker");
  assert.ok(leased);
  assert.equal(leased.job.id, job2.id);
  const wake = f.store.nextWakeState();
  assert.ok(wake.wakeAt !== null && wake.wakeAt > wake.now);
  assert.deepEqual(errors, []);
});

test("worker executes healthy jobs queued behind a damaged row without error loops", async (t) => {
  const warnings: CorruptJobRowWarning[] = [];
  const f = fixture(t, 3, {
    onCorruptRow: (warning) => {
      warnings.push(warning);
    },
  });
  const errors: unknown[] = [];
  const executed: string[] = [];
  const runtime: DurableJobRuntime = {
    validateInput: async () => undefined,
    acquire: async (job) => {
      let current = evidence("not_started");
      return {
        evidence: async () => current,
        appendInput: async (context) => {
          context.beforeCommit();
          return { ...checkpoint, inputMessageId: job.input.messageId };
        },
        execute: async (context) => {
          context.beforeEffect();
          executed.push(job.input.chatId);
          current = evidence("completed");
          return current;
        },
        close: async () => undefined,
      };
    },
  };
  const service = new DurableJobService(f.store, runtime);
  const worker = new DurableJobWorker(service, (error) => errors.push(error));
  t.after(async () => {
    await worker.stop();
  });

  const damaged = await service.enqueue(
    { ...input, chatId: "chat-damaged", messageId: "msg-damaged", turnId: "turn-damaged" },
    "actor",
    "damaged",
  );
  const raw = new DatabaseSync(path.join(f.root, "jobs-v1.sqlite"));
  t.after(() => raw.close());
  raw
    .prepare("UPDATE jobs SET data=? WHERE id=?")
    .run(JSON.stringify({ ...damaged, version: 2 }), damaged.id);

  // First healthy job runs via tick() despite the lower-rowid damaged row ahead of it.
  const firstHealthy = await service.enqueue(
    { ...input, chatId: "chat-healthy-1", messageId: "msg-healthy-1", turnId: "turn-healthy-1" },
    "actor",
    "healthy-1",
  );
  await worker.tick();
  assert.equal(f.store.get(firstHealthy.id).state, "succeeded");

  // Starting the worker runs newly enqueued healthy jobs and disarms cleanly when only the damaged row remains.
  let claims = 0;
  const origClaim = f.store.claim.bind(f.store);
  f.store.claim = (owner) => {
    claims += 1;
    return origClaim(owner);
  };

  worker.start();
  const secondHealthy = await service.enqueue(
    { ...input, chatId: "chat-healthy-2", messageId: "msg-healthy-2", turnId: "turn-healthy-2" },
    "actor",
    "healthy-2",
  );
  const deadline = Date.now() + 2_000;
  while (f.store.get(secondHealthy.id).state !== "succeeded") {
    if (Date.now() > deadline) throw new Error("Timed out waiting for second healthy job.");
    await new Promise((resolve) => setTimeout(resolve, 5));
  }

  const claimsAfterDone = claims;
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(claims, claimsAfterDone, "worker does not spin when only a damaged row remains");
  assert.equal(f.store.nextWakeState().wakeAt, null);
  assert.deepEqual(executed, ["chat-healthy-1", "chat-healthy-2"]);
  assert.deepEqual(errors, []);
  assert.equal(warnings.length, 1);
  assert.equal(warnings[0].id, damaged.id);
});
