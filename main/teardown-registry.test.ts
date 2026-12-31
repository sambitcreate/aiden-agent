import assert from "node:assert/strict";
import test from "node:test";
import {
  SHUTDOWN_ABANDONED_STEP_WAIT_MS,
  SHUTDOWN_BUDGET_MS,
  SHUTDOWN_HARD_CEILING_MS,
} from "./shutdown-budgets.js";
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

test("TeardownRegistry enforces per-step deadlines and reports hooks and outcomes", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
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

  const run = registry.runAll();
  await new Promise((resolve) => setImmediate(resolve));
  t.mock.timers.tick(15);
  await run;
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

test("TeardownRegistry afterAbandonedSteps waits for timed-out steps to settle before final flush", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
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
  // Advance the mocked deadline so slow-step times out and normal-step runs.
  await new Promise((resolve) => setImmediate(resolve));
  t.mock.timers.tick(15);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ["slow:start", "normal"]);

  // Now settle the abandoned step; final-flush must run immediately after.
  abandoned.resolve();
  await run;
  assert.deepEqual(events, ["slow:start", "normal", "slow:settled", "final-flush"]);
});

test("TeardownRegistry inserts mid-run registrations by numeric order before remaining phases", async () => {
  const registry = createTeardownRegistry();
  const events: string[] = [];
  const gate = deferred();

  registry.register({
    order: 10,
    label: "phase-10",
    run: async () => {
      events.push("phase-10");
      registry.register({
        order: 25,
        label: "late-25",
        run: () => {
          events.push("late-25");
        },
      });
      registry.register({
        order: 5,
        label: "late-5",
        run: () => {
          events.push("late-5");
        },
      });
      await gate.promise;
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
  gate.resolve();
  await run;
  assert.deepEqual(events, ["phase-10", "late-5", "late-25", "phase-30"]);
});

test("TeardownRegistry whenDrained awaits tail steps registered while draining", async () => {
  const registry = createTeardownRegistry();
  const events: string[] = [];

  registry.register({
    order: 1,
    label: "run",
    run: () => {
      events.push("run");
    },
  });
  await registry.runAll();

  registry.register({
    order: 1,
    label: "tail-a",
    run: async () => {
      events.push("tail-a:start");
      registry.register({
        order: 1,
        label: "tail-b",
        run: () => {
          events.push("tail-b");
        },
      });
      await Promise.resolve();
      events.push("tail-a:end");
    },
  });

  await registry.whenDrained();
  assert.deepEqual(events, ["run", "tail-a:start", "tail-a:end", "tail-b"]);
});

test("TeardownRegistry hook and outcome failures never reject runAll or skip later steps", async () => {
  const registry = createTeardownRegistry({
    onStepStart: (step) => {
      if (step.label === "first") throw new Error("start hook failed");
    },
    onStepFinish: (step) => {
      if (step.label === "first") throw new Error("finish hook failed");
    },
  });
  const ran: string[] = [];

  registry.register({
    order: 10,
    label: "first",
    onOutcome: () => {
      throw new Error("outcome hook failed");
    },
    run: () => {
      ran.push("first");
    },
  });
  registry.register({
    order: 20,
    label: "second",
    run: () => {
      ran.push("second");
    },
  });

  assert.deepEqual(await registry.runAll(), { completed: true, aborted: false });
  assert.deepEqual(ran, ["first", "second"]);
});

test("SHUTDOWN_HARD_CEILING_MS is derived above the worst-case sum of registered step budgets", () => {
  const b = SHUTDOWN_BUDGET_MS;
  const serialBudgets = [
    b.lazyIpcLoads,
    b.storageCleanup,
    b.geminiLive,
    b.parentGenerations,
    b.postTurnSettlement,
    b.backgroundJobs,
    b.backgroundSubagents,
    b.designViews,
    b.subagentRuntime,
    b.subagentConversations,
    b.spending,
    b.analytics,
    b.soakReceipt,
    b.remoteAccess,
    b.botStartupDrain,
  ];
  const parallelBranches = [
    b.providerSignIn,
    b.computerUseStatus,
    b.botIngress + b.botRuntime + b.subagentConversations,
    b.subagentRunStore,
    b.terminalHistory + b.terminalDaemon,
    b.imageRuns + b.studioAssets,
    b.piRuntimeEffects,
    b.memoryStore,
    b.browser,
    b.botComputers,
    b.devices,
    b.mcpServers,
    b.foundationModelsHelper,
    b.agentHarness,
  ];
  assert.equal(b.diagnostics, 3_000, "final flush runs three 1 s bounded flushes");
  const worstCase =
    serialBudgets.reduce((sum, budget) => sum + budget, 0) +
    Math.max(...parallelBranches) +
    b.diagnostics +
    SHUTDOWN_ABANDONED_STEP_WAIT_MS;
  assert.ok(
    SHUTDOWN_HARD_CEILING_MS >= worstCase + 5_000,
    `ceiling ${SHUTDOWN_HARD_CEILING_MS}ms must exceed worst-case ${worstCase}ms by at least 5s slack`,
  );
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
