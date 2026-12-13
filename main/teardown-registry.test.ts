import assert from "node:assert/strict";
import test from "node:test";
import { createTeardownRegistry, TEARDOWN_ORDER } from "./teardown-registry.js";

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("TeardownRegistry runs steps in ascending numeric order and preserves FIFO within a phase", async () => {
  const registry = createTeardownRegistry();
  const order: string[] = [];

  registry.register({
    order: TEARDOWN_ORDER.FINAL_FLUSH,
    label: "final",
    run: () => {
      order.push("final");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.GENERATIONS,
    label: "generations-1",
    run: () => {
      order.push("generations-1");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.LISTENERS,
    label: "listeners",
    run: () => {
      order.push("listeners");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.GENERATIONS,
    label: "generations-2",
    run: () => {
      order.push("generations-2");
    },
  });

  const result = await registry.runAll();
  assert.deepEqual(result, { completed: true, aborted: false });
  assert.deepEqual(order, ["listeners", "generations-1", "generations-2", "final"]);
});

test("TeardownRegistry runs parallelGroup steps concurrently within a phase", async () => {
  const registry = createTeardownRegistry();
  const events: string[] = [];
  const gateA = deferred();
  const gateB = deferred();

  registry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    label: "a",
    run: async () => {
      events.push("a:start");
      await gateA.promise;
      events.push("a:end");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    label: "b",
    run: async () => {
      events.push("b:start");
      await gateB.promise;
      events.push("b:end");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.FINAL_FLUSH,
    label: "after",
    run: () => {
      events.push("after");
    },
  });

  const run = registry.runAll();
  await Promise.resolve();
  assert.deepEqual(events, ["a:start", "b:start"]);

  gateB.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ["a:start", "b:start", "b:end"]);

  gateA.resolve();
  await run;
  assert.deepEqual(events, ["a:start", "b:start", "b:end", "a:end", "after"]);
});

test("TeardownRegistry enforces per-step deadlines and reports hooks and outcomes", async () => {
  const started: string[] = [];
  const finished: Array<{ label: string; status: string }> = [];
  const registry = createTeardownRegistry({
    onStepStart: (step) => started.push(step.label),
    onStepFinish: (step, outcome) => finished.push({ label: step.label, status: outcome.status }),
  });

  const outcomes: string[] = [];
  const neverSettles = deferred();

  registry.register({
    order: 10,
    label: "fast",
    budgetMs: 200,
    onOutcome: (outcome) => outcomes.push(`fast:${outcome.status}`),
    run: () => undefined,
  });
  registry.register({
    order: 20,
    label: "hung",
    budgetMs: 15,
    onOutcome: (outcome) => outcomes.push(`hung:${outcome.status}`),
    run: () => neverSettles.promise,
  });
  registry.register({
    order: 30,
    label: "fails",
    budgetMs: 200,
    onOutcome: (outcome) => outcomes.push(`fails:${outcome.status}`),
    run: () => {
      throw new Error("boom");
    },
  });

  await registry.runAll();
  assert.deepEqual(started, ["fast", "hung", "fails"]);
  assert.deepEqual(finished, [
    { label: "fast", status: "fulfilled" },
    { label: "hung", status: "timed-out" },
    { label: "fails", status: "rejected" },
  ]);
  assert.deepEqual(outcomes, ["fast:fulfilled", "hung:timed-out", "fails:rejected"]);
});

test("TeardownRegistry absorbs late registrations during and after runAll()", async () => {
  const registry = createTeardownRegistry();
  const events: string[] = [];
  const midGate = deferred();

  registry.register({
    order: 10,
    label: "phase-10",
    run: async () => {
      events.push("phase-10");
      registry.register({
        order: 20,
        label: "late-during-run",
        run: () => {
          events.push("late-during-run");
        },
      });
      await midGate.promise;
    },
  });
  registry.register({
    order: 30,
    label: "phase-30",
    run: () => {
      events.push("phase-30");
    },
  });

  const run = registry.runAll();
  midGate.resolve();
  await run;
  assert.deepEqual(events, ["phase-10", "late-during-run", "phase-30"]);

  // Register two more steps AFTER runAll() has already completed; they must
  // drain sequentially on the tail promise.
  const firstTailGate = deferred();
  registry.register({
    order: 5,
    label: "post-1",
    run: async () => {
      events.push("post-1:start");
      await firstTailGate.promise;
      events.push("post-1:end");
    },
  });
  registry.register({
    order: 1,
    label: "post-2",
    run: () => {
      events.push("post-2");
    },
  });

  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ["phase-10", "late-during-run", "phase-30", "post-1:start"]);

  firstTailGate.resolve();
  await registry.whenDrained();
  assert.deepEqual(events, [
    "phase-10",
    "late-during-run",
    "phase-30",
    "post-1:start",
    "post-1:end",
    "post-2",
  ]);
});

test("TeardownRegistry afterAbandonedSteps waits for timed-out steps to settle before final flush", async () => {
  const registry = createTeardownRegistry();
  const events: string[] = [];
  const abandoned = deferred();

  registry.register({
    order: 10,
    label: "slow-step",
    budgetMs: 15,
    run: async () => {
      events.push("slow:start");
      await abandoned.promise;
      events.push("slow:settled");
    },
  });
  registry.register({
    order: 20,
    label: "normal-step",
    run: () => {
      events.push("normal");
    },
  });
  registry.register({
    order: TEARDOWN_ORDER.FINAL_FLUSH,
    label: "final-flush",
    afterAbandonedSteps: true,
    run: () => {
      events.push("final-flush");
    },
  });

  const run = registry.runAll();
  // Wait for slow-step to time out and normal-step to run.
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.deepEqual(events, ["slow:start", "normal"]);

  // Now settle the abandoned step; final-flush must run immediately after.
  abandoned.resolve();
  await run;
  assert.deepEqual(events, ["slow:start", "normal", "slow:settled", "final-flush"]);
});

test("TeardownRegistry supports unregister disposer and fail-closed abort()", async () => {
  const registry = createTeardownRegistry();
  const ran: string[] = [];

  const unregisterSkipped = registry.register({
    order: 5,
    label: "unregistered",
    run: () => {
      ran.push("unregistered");
    },
  });
  unregisterSkipped();

  registry.register({
    order: 10,
    label: "aborting-step",
    run: () => {
      ran.push("aborting-step");
      registry.abort();
    },
  });
  registry.register({
    order: 20,
    label: "never-runs",
    run: () => {
      ran.push("never-runs");
    },
  });

  const result = await registry.runAll();
  assert.deepEqual(result, { completed: false, aborted: true });
  assert.deepEqual(ran, ["aborting-step"]);
});
