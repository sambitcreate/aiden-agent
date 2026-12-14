import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test, { type TestContext } from "node:test";
import { scheduledJobs, type Cron } from "croner";
import {
  createCatchUpQueue,
  createScheduleServiceCore,
  type ScheduledRunTrigger,
} from "./schedule-service-core.js";
import { assertScheduledScriptBinding, bindScheduledScript } from "./schedule-script.js";
import { scheduledTaskScriptName } from "./schedule-script-policy.js";
import { createScheduleStore } from "./schedule-store.js";
import type { ScheduledRun, ScheduledTask } from "./types.js";
import { deferred } from "../shared/async-test-support.js";
import { MemoryPersistence } from "./task-persistence-test-support.js";

function harness(globallyEnabled: () => Promise<boolean> = async () => true) {
  const taskPersistence = new MemoryPersistence<unknown[]>([]);
  const runPersistence = new MemoryPersistence<unknown[]>([]);
  const store = createScheduleStore(taskPersistence, runPersistence);
  const broadcasts: Array<Record<string, unknown>> = [];
  const errors: string[] = [];
  const pending = new Map<string, (run: ScheduledRun) => void>();
  const deferredCancellations = new Set<string>();
  let deferCancellations = false;
  let cancelAllCalls = 0;
  const execution = {
    run: (task: ScheduledTask) =>
      new Promise<ScheduledRun>((resolve) => {
        pending.set(task.id, resolve);
      }),
    cancel: (taskId: string) => {
      const resolve = pending.get(taskId);
      if (resolve && deferCancellations) {
        deferredCancellations.add(taskId);
        return true;
      }
      resolve?.({
        id: `run-${taskId}`,
        taskId,
        startedAt: 1,
        finishedAt: 2,
        result: "blocked",
        output: "",
        error: "cancelled",
      });
      pending.delete(taskId);
      return Boolean(resolve);
    },
    cancelAll: () => {
      cancelAllCalls += 1;
      for (const [taskId, resolve] of [...pending]) {
        if (deferCancellations) {
          deferredCancellations.add(taskId);
          continue;
        }
        resolve({
          id: `run-${taskId}`,
          taskId,
          startedAt: 1,
          finishedAt: 2,
          result: "blocked",
          output: "",
          error: "cancelled",
        });
        pending.delete(taskId);
      }
    },
  };
  const service = createScheduleServiceCore({
    store,
    execution,
    globallyEnabled,
    broadcast: (payload) => broadcasts.push(payload),
    warn: () => undefined,
    error: (message) => void errors.push(message),
  });
  return {
    store,
    taskPersistence,
    runPersistence,
    execution,
    service,
    broadcasts,
    errors,
    cancelAllCalls: () => cancelAllCalls,
    hasPending: (taskId: string) => pending.has(taskId),
    holdCancellations: () => void (deferCancellations = true),
    hasDeferredCancellation: (taskId: string) => deferredCancellations.has(taskId),
    releaseCancellation: (taskId: string) => {
      const resolve = pending.get(taskId);
      resolve?.({
        id: `run-${taskId}`,
        taskId,
        startedAt: 1,
        finishedAt: 2,
        result: "blocked",
        output: "",
        error: "cancelled",
      });
      pending.delete(taskId);
      deferredCancellations.delete(taskId);
      deferCancellations = false;
    },
  };
}

async function addTask(store: ReturnType<typeof harness>["store"]) {
  return store.save({
    name: "Daily brief",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Summarize changes.",
  });
}

const mockedClocks = new WeakSet<TestContext>();

/**
 * Cron fires a job only once its next fire time arrives, and an automatic run
 * never claims a future fire: move the mocked clock to that time, then fire.
 */
function fireWhenDue(t: TestContext, job: Cron): Promise<void> {
  const due = job.nextRun()?.getTime();
  if (due !== undefined && due > Date.now()) {
    if (mockedClocks.has(t)) {
      t.mock.timers.setTime(due);
    } else {
      t.mock.timers.enable({ apis: ["Date"], now: due });
      mockedClocks.add(t);
    }
  }
  return job.trigger();
}

test("global kill switch cancels and settles live runs without deleting or pausing tasks", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const run = testbed.service.runNow(task.id);
  while (!testbed.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.service.isRunning(task.id), true);
  await testbed.service.setGlobalEnabled(false);
  assert.equal((await run).result, "blocked");
  assert.equal(testbed.service.isRunning(task.id), false);
  assert.equal((await testbed.store.get(task.id))?.enabled, true);
  assert.equal(testbed.cancelAllCalls(), 1);
  assert.deepEqual(testbed.broadcasts[testbed.broadcasts.length - 1], { globallyEnabled: false });
  testbed.service.stop();
});

for (const action of ["pause", "remove"] as const) {
  test(`a rejected ${action} publication rearms the enabled schedule after cancelling a live run`, async (t) => {
    const testbed = harness();
    const task = await addTask(testbed.store);
    await testbed.service.start();
    t.after(() => testbed.service.stopAndSettle());
    let signalStart!: () => void;
    let admitted = new Promise<void>((resolve) => {
      signalStart = resolve;
    });
    const execute = testbed.execution.run;
    testbed.execution.run = (current) => {
      const result = execute(current);
      signalStart();
      return result;
    };
    const initialRun = testbed.service.runNow(task.id);
    await admitted;
    const previousRevision = (await testbed.store.get(task.id))!.updatedAt;
    let rejected = false;
    testbed.taskPersistence.beforeCommit = async (draft) => {
      const next = (draft as Array<{ id: string; enabled: boolean }>).find(
        (entry) => entry.id === task.id,
      );
      if (!rejected && (!next || !next.enabled)) {
        rejected = true;
        throw new Error("Consent revoked before publication.");
      }
    };
    await assert.rejects(testbed.service[action](task.id), /Consent revoked/);
    assert.equal((await initialRun).result, "blocked");
    assert.equal((await testbed.store.get(task.id))?.enabled, true);
    assert.ok(
      (await testbed.store.get(task.id))!.updatedAt > previousRevision,
      "settling the cancelled run advances the persisted runtime revision",
    );
    const rearmed = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`);
    assert.ok(rearmed, "the rejected operation must leave a live Cron");
    admitted = new Promise<void>((resolve) => {
      signalStart = resolve;
    });
    const completion = fireWhenDue(t, rearmed);
    await admitted;
    assert.equal(testbed.hasPending(task.id), true, "the rearmed Cron must still execute");
    await testbed.service.stopAndSettle();
    await completion;
  });
}

test("removing a live task waits for cancellation before deleting its state", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const run = testbed.service.runNow(task.id);
  while (!testbed.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));
  await testbed.service.remove(task.id);
  assert.equal((await run).result, "blocked");
  assert.equal(await testbed.store.get(task.id), undefined);
  assert.equal(testbed.service.isRunning(task.id), false);
  testbed.service.stop();
});

test("pausing a live task waits for cancellation before persisting the pause", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const run = testbed.service.runNow(task.id);
  while (!testbed.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));
  const paused = await testbed.service.pause(task.id);
  assert.equal((await run).result, "blocked");
  assert.equal(paused.enabled, false);
  assert.equal(testbed.service.isRunning(task.id), false);
  testbed.service.stop();
});

test("workspace revocation cancels and settles matching scheduled runs only", async () => {
  const testbed = harness();
  const first = await testbed.store.save({
    name: "First",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    workspaceId: "workspace-a",
    prompt: "Summarize changes.",
  });
  const second = await testbed.store.save({
    name: "Second",
    mode: "llm",
    cron: "0 10 * * *",
    timezone: "UTC",
    workspaceId: "workspace-b",
    prompt: "Summarize changes.",
  });
  await testbed.service.start();
  const firstRun = testbed.service.runNow(first.id);
  const secondRun = testbed.service.runNow(second.id);
  while (!testbed.hasPending(first.id) || !testbed.hasPending(second.id)) {
    await new Promise((resolve) => setImmediate(resolve));
  }
  await testbed.service.cancelWorkspace("workspace-a");
  assert.equal((await firstRun).result, "blocked");
  assert.equal(testbed.service.isRunning(first.id), false);
  assert.equal(testbed.service.isRunning(second.id), true);
  await assert.rejects(testbed.service.runNow(first.id), /workspace is changing or unavailable/iu);
  await testbed.service.resumeWorkspace("workspace-a");
  const resumedFirstRun = testbed.service.runNow(first.id);
  while (!testbed.hasPending(first.id)) await new Promise((resolve) => setImmediate(resolve));
  testbed.service.stop();
  assert.equal((await secondRun).result, "blocked");
  assert.equal((await resumedFirstRun).result, "blocked");
});

test("resumeWorkspace clears admission after cancelWorkspace enumeration fails", async () => {
  const testbed = harness();
  const task = await testbed.store.save({
    name: "Recoverable",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    workspaceId: "workspace-a",
    prompt: "Summarize changes.",
  });
  await testbed.service.start();
  const originalList = testbed.store.list;
  Object.defineProperty(testbed.store, "list", {
    configurable: true,
    value: async () => {
      throw new Error("simulated list failure");
    },
  });
  await assert.rejects(testbed.service.cancelWorkspace("workspace-a"), /simulated list failure/u);
  Object.defineProperty(testbed.store, "list", {
    configurable: true,
    value: originalList,
  });
  await testbed.service.resumeWorkspace("workspace-a");

  const run = testbed.service.runNow(task.id);
  while (!testbed.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));
  testbed.service.stop();
  assert.equal((await run).result, "blocked");
});

test("concurrent lifecycle mutations serialize per task", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.service.start();
  await Promise.all([testbed.service.pause(task.id), testbed.service.resume(task.id)]);
  const latest = await testbed.store.get(task.id);
  assert.equal(latest?.enabled, true);
  assert.ok(latest?.nextRunAt);
  testbed.service.stop();
});

test("revision-checked saves update one task and reject stale overwrites", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  const edited = await testbed.service.save(
    {
      id: task.id,
      name: task.name,
      enabled: task.enabled,
      mode: task.mode,
      cron: task.cron,
      timezone: "America/New_York",
      prompt: task.prompt,
      permission: task.permission,
      notify: task.notify,
    },
    { expectedUpdatedAt: task.updatedAt },
  );
  assert.equal(edited.id, task.id);
  assert.equal(edited.timezone, "America/New_York");
  assert.equal((await testbed.store.list()).length, 1);

  await assert.rejects(
    testbed.service.save(
      {
        id: task.id,
        name: task.name,
        enabled: task.enabled,
        mode: task.mode,
        cron: "0 10 * * *",
        timezone: task.timezone,
        prompt: task.prompt,
        permission: task.permission,
        notify: task.notify,
      },
      { expectedUpdatedAt: task.updatedAt },
    ),
    /changed before the edit was saved/iu,
  );
  assert.equal((await testbed.store.get(task.id))?.cron, "0 9 * * *");
});

test("manual runs compare the exact task revision before execution starts", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await assert.rejects(
    testbed.service.runNow(task.id, { expectedUpdatedAt: task.updatedAt + 1 }),
    /changed.*Refresh/iu,
  );
  assert.equal(testbed.hasPending(task.id), false);
  const run = testbed.service.runNow(task.id, { expectedUpdatedAt: task.updatedAt });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  await testbed.service.stopAndSettle();
  await run;
});

test("cancellation after persistence compensates before scheduling the task", async () => {
  const testbed = harness();
  const originalSave = testbed.store.saveWithRollback.bind(testbed.store);
  let entered!: () => void;
  const saveEntered = new Promise<void>((resolve) => {
    entered = resolve;
  });
  let release!: () => void;
  const saveReleased = new Promise<void>((resolve) => {
    release = resolve;
  });
  Object.defineProperty(testbed.store, "saveWithRollback", {
    configurable: true,
    value: async (...args: Parameters<typeof originalSave>) => {
      const saved = await originalSave(...args);
      entered();
      await saveReleased;
      return saved;
    },
  });
  const controller = new AbortController();
  const saving = testbed.service.save(
    {
      name: "Cancelled task",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Summarize changes.",
    },
    { signal: controller.signal },
  );
  await saveEntered;
  controller.abort();
  release();
  await assert.rejects(saving, /cancelled/iu);
  assert.deepEqual(await testbed.store.list(), []);
  assert.deepEqual(testbed.broadcasts, []);
});

test("cancellation while an edited task run settles leaves the prior task scheduled", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const run = testbed.service.runNow(task.id);
  while (!testbed.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));
  testbed.holdCancellations();
  const controller = new AbortController();
  const saving = testbed.service.save(
    {
      ...task,
      name: "Unapproved replacement",
    },
    { expectedUpdatedAt: task.updatedAt, signal: controller.signal },
  );
  while (!testbed.hasDeferredCancellation(task.id)) {
    await new Promise((resolve) => setImmediate(resolve));
  }
  controller.abort();
  testbed.releaseCancellation(task.id);
  await assert.rejects(saving, /cancelled/iu);
  assert.equal((await run).result, "blocked");
  assert.equal((await testbed.store.get(task.id))?.name, task.name);
  testbed.service.stop();
});

test("cancellation while a saved task is being scheduled rolls back persistence and its job", async () => {
  const testbed = harness();
  await testbed.service.start();
  const originalUpdateRuntime = testbed.store.updateRuntime.bind(testbed.store);
  let entered!: () => void;
  const updateEntered = new Promise<void>((resolve) => {
    entered = resolve;
  });
  let release!: () => void;
  const updateReleased = new Promise<void>((resolve) => {
    release = resolve;
  });
  Object.defineProperty(testbed.store, "updateRuntime", {
    configurable: true,
    value: async (...args: Parameters<typeof originalUpdateRuntime>) => {
      entered();
      await updateReleased;
      return originalUpdateRuntime(...args);
    },
  });
  const controller = new AbortController();
  const saving = testbed.service.save(
    {
      name: "Cancelled during scheduling",
      mode: "llm",
      cron: "0 9 * * *",
      timezone: "UTC",
      prompt: "Summarize changes.",
    },
    { signal: controller.signal },
  );
  await updateEntered;
  controller.abort();
  release();
  await assert.rejects(saving, /cancelled/iu);
  assert.deepEqual(await testbed.store.list(), []);
  assert.deepEqual(testbed.broadcasts, []);
  testbed.service.stop();
});

test("aborted pause preserves an already-paused task", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  await testbed.store.setEnabled(task.id, false);
  const controller = new AbortController();
  testbed.taskPersistence.beforeCommit = async () => controller.abort();
  await assert.rejects(
    testbed.service.pause(task.id, { signal: controller.signal }),
    /cancelled/iu,
  );
  assert.equal((await testbed.store.get(task.id))?.enabled, false);
});

test("rolling back a pause keeps the run that settled during cancellation", async (t) => {
  const h = harness();
  const task = await addTask(h.store);
  await h.service.start();
  t.after(() => h.service.stopAndSettle());
  const execute = h.execution.run;
  h.execution.run = async (current) => h.store.recordRun(await execute(current));
  const running = h.service.runNow(task.id);
  while (!h.hasPending(task.id)) await new Promise((resolve) => setImmediate(resolve));

  const controller = new AbortController();
  h.taskPersistence.beforeCommit = async (draft) => {
    if ((draft as ScheduledTask[]).some((row) => row.id === task.id && !row.enabled))
      controller.abort();
  };
  await assert.rejects(h.service.pause(task.id, { signal: controller.signal }), /cancelled/iu);
  const settled = await running;
  const current = await h.store.get(task.id);
  assert.equal(current?.enabled, true);
  assert.equal(current.lastResult, "blocked");
  assert.equal(current.lastRunAt, settled.finishedAt);
  assert.equal((await h.store.runs(task.id))[0]?.id, settled.id);
  assert.ok(scheduledJobs.some((entry) => entry.name === `scheduled:${task.id}`));
});

test("a cancelled pause leaves a newer runtime revision in place", async (t) => {
  const h = harness();
  const task = await addTask(h.store);
  const controller = new AbortController();
  const pause = h.store.pauseWithRollback;
  t.mock.method(h.store, "pauseWithRollback", async (id: string) => {
    const paused = await pause(id);
    await h.store.updateRuntime(id, { lastRunAt: 42, lastResult: "success" });
    controller.abort();
    return paused;
  });
  await assert.rejects(h.service.pause(task.id, { signal: controller.signal }), /cancelled/iu);
  const current = await h.store.get(task.id);
  assert.equal(current?.lastRunAt, 42);
  assert.equal(current.enabled, false);
});

test("aborted resume preserves an already-enabled task", async () => {
  const testbed = harness();
  const task = await addTask(testbed.store);
  const original = testbed.store.setEnabled.bind(testbed.store);
  const controller = new AbortController();
  let calls = 0;
  Object.defineProperty(testbed.store, "setEnabled", {
    configurable: true,
    value: async (...args: Parameters<typeof original>) => {
      const result = await original(...args);
      if (++calls === 1) controller.abort();
      return result;
    },
  });
  await assert.rejects(
    testbed.service.resume(task.id, { signal: controller.signal }),
    /cancelled/iu,
  );
  assert.equal((await testbed.store.get(task.id))?.enabled, true);
});

test("disabling schedules during startup overrides the pending settings read", async (t) => {
  const settings = deferred<boolean>();
  const testbed = harness(() => settings.promise);
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const overdue = await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });

  const starting = testbed.service.start();
  await testbed.service.setGlobalEnabled(false);
  settings.resolve(true);
  await starting;
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(
    testbed.hasPending(task.id),
    false,
    "the kill switch must prevent catch-up execution",
  );
  assert.deepEqual(
    await testbed.store.get(task.id),
    overdue,
    "cancelled startup must leave the task untouched",
  );
});

test("stopping during startup task lookup preserves the missed run for the next start", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const overdue = await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
  const entered = deferred<void>();
  const release = deferred<void>();
  const originalGet = testbed.store.get.bind(testbed.store);
  let hold = true;
  testbed.store.get = async (id) => {
    const current = await originalGet(id);
    if (hold) {
      hold = false;
      entered.resolve();
      await release.promise;
    }
    return current;
  };

  const starting = testbed.service.start();
  await entered.promise;
  testbed.service.stop();
  release.resolve();
  await starting;
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(await testbed.store.get(task.id), overdue);
  assert.deepEqual(await testbed.store.runs(task.id), [], "shutdown is not a failed task run");
  assert.equal(testbed.hasPending(task.id), false);

  await testbed.service.start();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true, "a healthy restart must still catch up");
  assert.ok((await testbed.store.get(task.id))!.nextRunAt! > Date.now());
});

test("an obsolete startup task-read failure cannot disable a task after restart", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const entered = deferred<void>();
  const release = deferred<ScheduledTask | undefined>();
  const originalGet = testbed.store.get.bind(testbed.store);
  let hold = true;
  testbed.store.get = async (id) => {
    if (hold) {
      hold = false;
      entered.resolve();
      return release.promise;
    }
    return originalGet(id);
  };

  const starting = testbed.service.start();
  await entered.promise;
  testbed.service.stop();
  const restarting = testbed.service.start();
  release.reject(new Error("obsolete task lookup failed"));
  await Promise.all([starting, restarting]);

  const latest = await testbed.store.get(task.id);
  assert.equal(latest?.enabled, true);
  assert.equal(latest?.lastError, undefined);
  assert.ok(latest?.nextRunAt);
});

test("an obsolete settings failure cannot stop a newer startup", async (t) => {
  const settings = deferred<boolean>();
  let reads = 0;
  const testbed = harness(() => (++reads === 1 ? settings.promise : Promise.resolve(true)));
  t.after(() => testbed.service.stop());
  await addTask(testbed.store);

  const starting = testbed.service.start();
  testbed.service.stop();
  await testbed.service.start();
  settings.reject(new Error("obsolete settings read failed"));
  await starting;
  await testbed.service.start();

  assert.equal(reads, 2, "the restarted service must remain started");
});

test("a current startup settings failure still rejects and permits retry", async (t) => {
  let reads = 0;
  const testbed = harness(async () => {
    if (++reads === 1) throw new Error("settings unavailable");
    return true;
  });
  t.after(() => testbed.service.stop());
  await addTask(testbed.store);

  await assert.rejects(testbed.service.start(), /settings unavailable/u);
  await testbed.service.start();
  await testbed.service.start();
  assert.equal(reads, 2);
});

test("a current startup task-read failure still disables only the affected task", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const broken = await addTask(testbed.store);
  const healthy = await addTask(testbed.store);
  const originalGet = testbed.store.get.bind(testbed.store);
  testbed.store.get = async (id) => {
    if (id === broken.id) throw new Error("task unavailable");
    return originalGet(id);
  };

  await testbed.service.start();
  const failed = await originalGet(broken.id);
  assert.equal(failed?.enabled, false);
  assert.equal(failed?.lastError, "Needs attention: task unavailable");
  assert.equal((await originalGet(healthy.id))?.enabled, true);
});

for (const invalidation of ["restart", "disable"] as const) {
  test(`startup quarantine cannot commit after ${invalidation} or overwrite newer runtime state`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    const entered = deferred<void>();
    const release = deferred<void>();
    const originalUpdate = testbed.store.updateRuntime.bind(testbed.store);
    let failScheduling = true;
    testbed.store.updateRuntime = async (...args) => {
      if (failScheduling) {
        failScheduling = false;
        throw new Error("startup schedule write failed");
      }
      return originalUpdate(...args);
    };
    testbed.taskPersistence.beforeCommit = async (draft) => {
      if ((draft[0] as ScheduledTask).lastError?.includes("startup schedule write failed")) {
        entered.resolve();
        await release.promise;
      }
    };

    const starting = testbed.service.start();
    await entered.promise;
    let restarting: Promise<void> | undefined;
    if (invalidation === "restart") {
      testbed.service.stop();
      restarting = testbed.service.start();
    } else {
      await testbed.service.setGlobalEnabled(false);
    }
    // Runtime writers are independent of the service's per-task lifecycle queue.
    // A stale failure must never roll back a newer completion or chat claim.
    const newer = await originalUpdate(task.id, {
      lastResult: "success",
      lastRunAt: Date.now(),
      chatId: "newer-chat-claim",
    });
    release.resolve();
    await starting;
    await restarting;

    const latest = await testbed.store.get(task.id);
    assert.equal(latest?.enabled, true);
    assert.equal(latest?.lastResult, "success");
    assert.equal(latest?.lastRunAt, newer.lastRunAt);
    assert.equal(latest?.lastError, undefined);
    assert.equal(latest?.chatId, "newer-chat-claim");
    assert.ok(latest!.updatedAt >= newer.updatedAt);
  });
}

test("stopping while startup stages a missed-run claim preserves its due time", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const overdue = await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
  const entered = deferred<void>();
  const release = deferred<void>();
  testbed.taskPersistence.beforeCommit = async () => {
    entered.resolve();
    await release.promise;
  };

  const starting = testbed.service.start();
  await entered.promise;
  testbed.service.stop();
  release.resolve();
  await starting;

  assert.deepEqual(await testbed.store.get(task.id), overdue);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  assert.equal(testbed.hasPending(task.id), false);
});

for (const boundary of ["lookup", "run publication", "runtime publication"] as const) {
  test(`obsolete Cron errors cannot publish after restart during ${boundary}`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    await testbed.service.start();
    const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
    const catchError = job.options.catch;
    assert.equal(typeof catchError, "function");
    if (typeof catchError !== "function") return;
    const entered = deferred<void>();
    const release = deferred<void>();
    if (boundary === "lookup") {
      const get = testbed.store.get.bind(testbed.store);
      let hold = true;
      testbed.store.get = async (id) => {
        const latest = await get(id);
        if (hold) {
          hold = false;
          entered.resolve();
          await release.promise;
        }
        return latest;
      };
    } else if (boundary === "run publication") {
      testbed.runPersistence.beforeCommit = async () => {
        entered.resolve();
        await release.promise;
      };
    } else {
      testbed.taskPersistence.beforeCommit = async (draft) => {
        if ((draft[0] as ScheduledTask).lastError === "obsolete cron failure") {
          entered.resolve();
          await release.promise;
        }
      };
    }
    const recording = Promise.resolve(catchError(new Error("obsolete cron failure"), job));
    await entered.promise;
    testbed.service.stop();
    await testbed.service.start();
    const newer = await testbed.store.updateRuntime(task.id, {
      lastResult: "success",
      lastRunAt: Date.now(),
      chatId: "newer-cron-chat",
    });
    const broadcasts = testbed.broadcasts.length;
    release.resolve();
    await recording;
    await new Promise((resolve) => setImmediate(resolve));

    assert.deepEqual(await testbed.store.get(task.id), newer);
    assert.equal(testbed.broadcasts.length, broadcasts);
    assert.deepEqual(testbed.errors, []);
    if (boundary !== "runtime publication") {
      assert.deepEqual(await testbed.store.runs(task.id), []);
    }
  });
}

test("a current Cron error still records and broadcasts the failure", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const catchError = job.options.catch;
  assert.equal(typeof catchError, "function");
  if (typeof catchError !== "function") return;
  await catchError(new Error("current cron failure"), job);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal((await testbed.store.get(task.id))?.lastError, "current cron failure");
  assert.equal((await testbed.store.runs(task.id)).length, 1);
  assert.deepEqual(testbed.broadcasts[testbed.broadcasts.length - 1], { taskId: task.id });
});

test("an error from a replaced Cron job cannot update the current task", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const oldJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const catchError = oldJob.options.catch;
  assert.equal(typeof catchError, "function");
  if (typeof catchError !== "function") return;
  await testbed.service.pause(task.id);
  const resumed = await testbed.service.resume(task.id);
  const broadcasts = testbed.broadcasts.length;

  await catchError(new Error("replaced cron failure"), oldJob);
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(await testbed.store.get(task.id), resumed);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  assert.equal(testbed.broadcasts.length, broadcasts);
  assert.deepEqual(testbed.errors, []);
});

for (const boundary of ["lookup", "claim publication"] as const) {
  test(`cancelled startup catch-up at ${boundary} remains due and runs after restart`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    const overdue = await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
    const entered = deferred<void>();
    const release = deferred<void>();
    let held = false;
    const holdCatchup = async () => {
      if (!held && testbed.service.isRunning(task.id)) {
        held = true;
        entered.resolve();
        await release.promise;
      }
    };
    if (boundary === "lookup") {
      const get = testbed.store.get.bind(testbed.store);
      testbed.store.get = async (id) => {
        const latest = await get(id);
        await holdCatchup();
        return latest;
      };
    } else {
      testbed.taskPersistence.beforeCommit = holdCatchup;
    }

    await testbed.service.start();
    await entered.promise;
    testbed.service.stop();
    const restarting = testbed.service.start();
    release.resolve();
    await restarting;
    await new Promise((resolve) => setImmediate(resolve));

    assert.equal(testbed.hasPending(task.id), true, "restart must execute the missed run");
    assert.deepEqual(await testbed.store.runs(task.id), []);
    assert.deepEqual(testbed.errors, []);
    assert.ok((await testbed.store.get(task.id))!.nextRunAt! > overdue.nextRunAt!);
  });
}

test("cancelling a catch-up claim leaves the durable missed-run timestamp unchanged", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const overdue = await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
  const entered = deferred<void>();
  const release = deferred<void>();
  testbed.taskPersistence.beforeCommit = async () => {
    if (testbed.service.isRunning(task.id)) {
      entered.resolve();
      await release.promise;
    }
  };

  await testbed.service.start();
  await entered.promise;
  testbed.service.stop();
  release.resolve();
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(await testbed.store.get(task.id), overdue);
  assert.equal(testbed.hasPending(task.id), false);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  assert.deepEqual(testbed.errors, []);
});

test("a current Cron trigger still claims and executes the scheduled task", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const before = (await testbed.store.get(task.id))!;
  const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const triggering = fireWhenDue(t, job);
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(testbed.hasPending(task.id), true);
  const claimed = (await testbed.store.get(task.id))!;
  assert.ok(claimed.updatedAt > before.updatedAt);
  assert.ok(claimed.nextRunAt! > Date.now());
  testbed.service.stop();
  await triggering;
  assert.deepEqual(testbed.errors, []);
});

test("explicit manual runs still work while scheduling and the task are paused", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const paused = await testbed.service.pause(task.id);
  await testbed.service.setGlobalEnabled(false);
  const run = testbed.service.runNow(task.id);
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(testbed.hasPending(task.id), true);
  assert.deepEqual(await testbed.store.get(task.id), paused);
  testbed.service.stop();
  assert.equal((await run).result, "blocked");
});

for (const staleOnArrival of [true, false]) {
  test(`replacement Cron can run when predecessor ${staleOnArrival ? "arrives stale" : "loses ownership during lookup"}`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    await testbed.service.start();
    const oldJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
    const entered = deferred<void>();
    const release = deferred<void>();
    const get = testbed.store.get.bind(testbed.store);
    let invokingOld = false;
    let oldLookups = 0;
    testbed.store.get = async (id) => {
      const hold = invokingOld;
      const latest = await get(id);
      if (hold) {
        oldLookups += 1;
        entered.resolve();
        await release.promise;
      }
      return latest;
    };
    if (staleOnArrival) await testbed.service.resume(task.id);
    invokingOld = true;
    const obsolete = fireWhenDue(t, oldJob);
    invokingOld = false;
    if (!staleOnArrival) {
      await entered.promise;
      assert.throws(() => testbed.service.runNow(task.id), /already running/u);
      await testbed.service.resume(task.id);
    }
    const currentJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
    const current = fireWhenDue(t, currentJob);
    await new Promise((resolve) => setImmediate(resolve));

    assert.equal(
      testbed.hasPending(task.id),
      true,
      "obsolete lookup must not block replacement execution",
    );
    release.resolve();
    await obsolete;
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(
      testbed.service.isRunning(task.id),
      true,
      "obsolete cleanup must preserve the replacement slot",
    );
    assert.throws(() => testbed.service.runNow(task.id), /already running/u);
    assert.deepEqual(testbed.errors, []);
    assert.deepEqual(await testbed.store.runs(task.id), []);
    if (staleOnArrival) assert.equal(oldLookups, 0);
    testbed.service.stop();
    await current;
  });
}

test("delayed workspace cancellation cannot cancel a replacement run through the old slot", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await testbed.store.save({
    name: "Workspace brief",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    workspaceId: "workspace-handoff",
    prompt: "Summarize changes.",
  });
  await testbed.service.start();
  const oldJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const entered = deferred<void>();
  const release = deferred<void>();
  const get = testbed.store.get.bind(testbed.store);
  let hold = true;
  testbed.store.get = async (id) => {
    const latest = await get(id);
    if (hold) {
      hold = false;
      entered.resolve();
      await release.promise;
    }
    return latest;
  };
  const obsolete = fireWhenDue(t, oldJob);
  await entered.promise;
  const cancelling = testbed.service.cancelWorkspace("workspace-handoff");
  await new Promise((resolve) => setImmediate(resolve));
  await testbed.service.resumeWorkspace("workspace-handoff");
  const currentJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const current = fireWhenDue(t, currentJob);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  release.resolve();
  await Promise.all([obsolete, cancelling]);

  assert.equal(
    testbed.hasPending(task.id),
    true,
    "cancelling the obsolete snapshot must not cancel the new owner",
  );
  assert.equal(testbed.service.isRunning(task.id), true);
  assert.deepEqual(testbed.errors, []);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  testbed.service.stop();
  await current;
});

test("a replaced job keeps its run slot once execution has started", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const running = fireWhenDue(t, job);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  await testbed.service.resume(task.id);
  assert.throws(() => testbed.service.runNow(task.id), /already running/u);
  assert.equal(testbed.hasPending(task.id), true);
  testbed.service.stop();
  await running;
});

test("a pending manual run keeps its reservation when Cron ownership changes", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const entered = deferred<void>();
  const release = deferred<void>();
  const get = testbed.store.get.bind(testbed.store);
  let hold = true;
  testbed.store.get = async (id) => {
    const latest = await get(id);
    if (hold) {
      hold = false;
      entered.resolve();
      await release.promise;
    }
    return latest;
  };
  const running = testbed.service.runNow(task.id);
  await entered.promise;
  await testbed.service.resume(task.id);
  assert.throws(() => testbed.service.runNow(task.id), /already running/u);
  release.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  testbed.service.stop();
  await running;
});

test("replacement Cron reclaims an obsolete pending claim without stale publication or cleanup", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const oldJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const entered = deferred<void>();
  const release = deferred<void>();
  let hold = true;
  testbed.taskPersistence.beforeCommit = async () => {
    if (hold && testbed.service.isRunning(task.id)) {
      hold = false;
      entered.resolve();
      await release.promise;
    }
  };
  const obsolete = fireWhenDue(t, oldJob);
  await entered.promise;
  await testbed.service.resume(task.id);
  const currentJob = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
  const current = fireWhenDue(t, currentJob);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  const newer = await testbed.store.get(task.id);
  release.resolve();
  await obsolete;

  assert.deepEqual(await testbed.store.get(task.id), newer);
  assert.equal(testbed.service.isRunning(task.id), true);
  assert.equal(testbed.hasPending(task.id), true);
  assert.deepEqual(testbed.errors, []);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  testbed.service.stop();
  await current;
});

for (const automaticSource of ["Cron", "startup catch-up"] as const) {
  test(`${automaticSource} skips overlap with an active manual run without a synthetic failure`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    if (automaticSource === "Cron") await testbed.service.start();
    else await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
    const manual = testbed.service.runNow(task.id);
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(testbed.hasPending(task.id), true);
    const before = await testbed.store.get(task.id);
    const broadcasts = testbed.broadcasts.length;

    if (automaticSource === "Cron") {
      const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
      await job.trigger();
    } else {
      await testbed.service.start();
    }
    await new Promise((resolve) => setImmediate(resolve));

    assert.deepEqual(await testbed.store.runs(task.id), []);
    assert.deepEqual(await testbed.store.get(task.id), before);
    assert.deepEqual(testbed.errors, []);
    assert.equal(testbed.broadcasts.length, broadcasts);
    assert.equal(testbed.hasPending(task.id), true);
    assert.equal(testbed.service.isRunning(task.id), true);
    assert.throws(() => testbed.service.runNow(task.id), /already running/u);
    testbed.service.stop();
    await manual;
  });

  test(`${automaticSource} still records a real executor error even with the overlap message`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    testbed.execution.run = async () => {
      throw new Error("This scheduled task is already running.");
    };
    if (automaticSource === "Cron") {
      await testbed.service.start();
      const job = scheduledJobs.find((entry) => entry.name === `scheduled:${task.id}`)!;
      await fireWhenDue(t, job);
    } else {
      await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
      await testbed.service.start();
    }
    await new Promise((resolve) => setImmediate(resolve));

    const runs = await testbed.store.runs(task.id);
    assert.equal(runs.length, 1);
    assert.equal(runs[0]?.result, "error");
    assert.equal(runs[0]?.error, "This scheduled task is already running.");
    assert.equal(
      (await testbed.store.get(task.id))?.lastError,
      "This scheduled task is already running.",
    );
    assert.equal(testbed.errors.length, 1);
    assert.deepEqual(testbed.broadcasts, [{ taskId: task.id }]);
    assert.equal(testbed.service.isRunning(task.id), false);
  });
}

function catchUpFixture(count: number) {
  const started: number[] = [];
  const finish = new Map<number, () => void>();
  const runs = Array.from({ length: count }, (_, index) => () => {
    started.push(index);
    return new Promise<void>((resolve) => finish.set(index, resolve));
  });
  return { started, finish, runs };
}

const settleMicrotasks = async () => {
  for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
};

test("ten missed runs start at most two at a time, staggered", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
  const queue = createCatchUpQueue({ concurrency: 2, staggerMs: 3_000 });
  const { started, finish, runs } = catchUpFixture(10);
  for (const run of runs) queue.enqueue(run, () => true);
  assert.deepEqual(started, [0], "only the first missed run starts immediately");
  t.mock.timers.tick(3_000);
  assert.deepEqual(started, [0, 1]);
  t.mock.timers.tick(30_000);
  assert.deepEqual(started, [0, 1], "a third run waits for a free slot");
  finish.get(0)!();
  await settleMicrotasks();
  assert.deepEqual(started, [0, 1, 2]);
  let peak = 0;
  while (started.length < 10) {
    finish.get(started[started.length - 2])?.();
    finish.get(started[started.length - 1])?.();
    await settleMicrotasks();
    t.mock.timers.tick(3_000);
    await settleMicrotasks();
    peak = Math.max(peak, queue.active);
  }
  assert.ok(peak <= 2);
  queue.clear();
});

test("catch-up waits while deferred and resumes when re-evaluated; stale entries are dropped", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
  let locked = true;
  const queue = createCatchUpQueue({ concurrency: 2, staggerMs: 0, shouldDefer: () => locked });
  const { started, runs } = catchUpFixture(3);
  let secondCurrent = true;
  queue.enqueue(runs[0], () => true);
  queue.enqueue(runs[1], () => secondCurrent);
  queue.enqueue(runs[2], () => true);
  t.mock.timers.tick(60_000);
  assert.deepEqual(started, []);
  secondCurrent = false;
  locked = false;
  queue.reevaluate();
  assert.deepEqual(started, [0, 2]);
  assert.equal(queue.pending, 0);
  queue.clear();
});

test("a deferred startup catch-up does not re-run a fire the Cron already claimed", async (t) => {
  // Yesterday's 09:00 fire was missed while the app was closed; it restarts at 08:59:59.
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: Date.UTC(2026, 0, 5, 8, 59, 59) });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const triggers: Array<{ trigger?: ScheduledRunTrigger; at: number }> = [];
  const errors: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, _runId, trigger) => {
        triggers.push({ trigger, at: Date.now() });
        return {
          id: `run-${triggers.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: (message) => void errors.push(message),
  });
  t.after(() => service.stop());
  let locked = true;
  service.setCatchUpDeferPolicy(() => locked);
  const task = await addTask(store);
  const missedAt = Date.UTC(2026, 0, 4, 9, 0);
  await store.updateRuntime(task.id, { nextRunAt: missedAt });
  await service.start();

  // The screen is locked, so the catch-up waits while today's 09:00 fire lands.
  t.mock.timers.tick(1_000);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(triggers.length, 1, "the Cron fire runs the task and claims the missed fire");
  const next = (await store.get(task.id))!.nextRunAt!;
  assert.equal(next, Date.UTC(2026, 0, 6, 9, 0));

  locked = false;
  service.reevaluateCatchUp();
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(
    triggers.map((entry) => entry.trigger),
    [{ kind: "automatic", fireTime: missedAt }],
    "the superseded catch-up must not run again or claim tomorrow's fire",
  );
  assert.ok(
    triggers.every(({ trigger, at }) => trigger?.kind !== "automatic" || trigger.fireTime <= at),
  );
  assert.equal((await store.get(task.id))!.nextRunAt, next);
  assert.deepEqual(await store.runs(task.id), []);
  assert.deepEqual(errors, []);
});

const HOUR = 60 * 60_000;

/** A service on a mocked clock whose runs record themselves the way the real execution does. */
function lateHarness(
  t: TestContext,
  now: number,
  results: Array<ScheduledRun["result"] | "cancelled"> = [],
) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: Array<ScheduledRunTrigger | undefined> = [];
  const cards: Array<{ taskId: string; error: string }> = [];
  const errors: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, runId, trigger) => {
        ran.push(trigger);
        const planned = results.shift() ?? "success";
        const result = planned === "cancelled" ? "blocked" : planned;
        return store.recordRun({
          ...(runId ? { id: runId } : {}),
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result,
          output: "",
          ...(result === "error" || result === "blocked"
            ? { error: "The provider refused the key." }
            : {}),
          // As schedule-execution records them: a run started by hand, a stopped run.
          ...(trigger?.kind === "manual" ? { byHand: true as const } : {}),
          ...(planned === "cancelled" ? { cancelled: true as const } : {}),
        });
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: (message) => void errors.push(message),
    pausedAfterFailures: async (task, error) => void cards.push({ taskId: task.id, error }),
  });
  t.after(() => service.stop());
  const settle = async () => {
    for (let index = 0; index < 20; index += 1)
      await new Promise((resolve) => setImmediate(resolve));
  };
  const job = (taskId: string) => {
    const jobs = scheduledJobs.filter((entry) => entry.name === `scheduled:${taskId}`);
    return jobs[jobs.length - 1]!;
  };
  return { store, service, ran, cards, errors, settle, job };
}

const JAN_5_9AM = Date.UTC(2026, 0, 5, 9, 0);

for (const [label, missedAt] of [
  ["six hours late", JAN_5_9AM],
  ["missed for days, with its latest time six hours ago", Date.UTC(2026, 0, 2, 9, 0)],
] as const) {
  test(`a chat task ${label} runs once at startup and moves on to its next time`, async (t) => {
    const late = lateHarness(t, JAN_5_9AM + 6 * HOUR);
    const task = await addTask(late.store);
    await late.store.updateRuntime(task.id, { nextRunAt: missedAt });
    await late.service.start();
    await late.settle();

    assert.deepEqual(late.ran, [{ kind: "automatic", fireTime: missedAt }]);
    assert.equal((await late.store.get(task.id))?.nextRunAt, JAN_5_9AM + 24 * HOUR);
    assert.deepEqual(
      (await late.store.runs(task.id)).map((run) => run.result),
      ["success"],
    );
    assert.deepEqual(late.errors, []);
  });
}

test("a chat task more than 12 hours late at startup records a skip and waits for its next time", async (t) => {
  const late = lateHarness(t, JAN_5_9AM + 14 * HOUR);
  const task = await addTask(late.store);
  await late.store.updateRuntime(task.id, { nextRunAt: JAN_5_9AM });
  await late.service.start();
  await late.settle();

  assert.deepEqual(late.ran, [], "nothing runs");
  const [skip, ...rest] = await late.store.runs(task.id);
  assert.equal(rest.length, 0);
  assert.equal(skip?.result, "skipped");
  assert.equal(skip?.reason, "too_late");
  assert.match(skip?.output ?? "", /more than 12 hours late/u);
  const current = await late.store.get(task.id);
  assert.equal(current?.enabled, true);
  assert.equal(current?.nextRunAt, JAN_5_9AM + 24 * HOUR);

  // Its next time runs as usual.
  t.mock.timers.setTime(JAN_5_9AM + 24 * HOUR);
  await late.job(task.id).trigger();
  await late.settle();
  assert.deepEqual(late.ran, [{ kind: "automatic", fireTime: JAN_5_9AM + 24 * HOUR }]);
});

for (const [hoursAsleep, runs] of [
  [4, true],
  [13, false],
] as const) {
  test(`a chat task's timer waking ${hoursAsleep} hours after its time ${runs ? "still runs" : "records a skip"}`, async (t) => {
    const late = lateHarness(t, JAN_5_9AM - 60_000);
    const task = await addTask(late.store);
    assert.equal(task.nextRunAt, JAN_5_9AM);
    await late.service.start();
    await late.settle();

    // The computer slept through 09:00; the timer fires when it wakes.
    t.mock.timers.setTime(JAN_5_9AM + hoursAsleep * HOUR);
    await late.job(task.id).trigger();
    await late.settle();

    assert.deepEqual(late.ran, runs ? [{ kind: "automatic", fireTime: JAN_5_9AM }] : []);
    const [latest] = await late.store.runs(task.id);
    assert.equal(latest?.result, runs ? "success" : "skipped");
    assert.equal(latest?.reason, runs ? undefined : "too_late");
    assert.equal((await late.store.get(task.id))?.nextRunAt, JAN_5_9AM + 24 * HOUR);
  });
}

test("a Bot routine still catches up a fire days late at startup", async (t) => {
  const late = lateHarness(t, JAN_5_9AM + 14 * HOUR);
  const task = await late.store.save({
    botId: "bot-chef",
    name: "Daily check",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Check the inbox.",
  });
  await late.store.updateRuntime(task.id, { nextRunAt: JAN_5_9AM - 3 * 24 * HOUR });
  await late.service.start();
  await late.settle();

  assert.equal(late.ran.length, 1, "the routine runs once instead of skipping");
  assert.equal(late.ran[0]?.kind, "automatic");
  assert.ok(!(await late.store.runs(task.id)).some((run) => run.reason === "too_late"));
});

test("three failed scheduled runs in a row pause a chat task with one card; turning it back on starts a new count", async (t) => {
  const late = lateHarness(t, JAN_5_9AM - 60_000, [
    "error",
    "error",
    "success",
    "error",
    "error",
    "error",
    "error",
  ]);
  const task = await addTask(late.store);
  await late.service.start();
  const fireNext = async () => {
    t.mock.timers.setTime((await late.store.get(task.id))!.nextRunAt!);
    await late.job(task.id).trigger();
    await late.settle();
  };

  // A success in between breaks the run of failures.
  for (let index = 0; index < 5; index += 1) await fireNext();
  assert.equal((await late.store.get(task.id))?.enabled, true);
  assert.deepEqual(late.cards, []);

  await fireNext();
  const paused = await late.store.get(task.id);
  assert.equal(paused?.enabled, false);
  assert.equal(paused?.nextRunAt, undefined);
  assert.equal(
    paused?.lastError,
    "Paused after 3 failed runs in a row: The provider refused the key.",
  );
  assert.deepEqual(late.cards, [{ taskId: task.id, error: "The provider refused the key." }]);

  // Back on: one more failure is the first of a new count.
  t.mock.timers.setTime(Date.now() + 60_000);
  await late.service.resume(task.id);
  await fireNext();
  assert.equal((await late.store.get(task.id))?.enabled, true);
  assert.equal(late.cards.length, 1);
  assert.deepEqual(late.errors, []);
});

test("runs you start by hand never pause a chat task", async (t) => {
  const late = lateHarness(t, JAN_5_9AM - 60_000, ["error", "error", "error"]);
  const task = await addTask(late.store);
  await late.service.start();
  for (let index = 0; index < 3; index += 1) {
    t.mock.timers.setTime(Date.now() + 1_000);
    assert.equal((await late.service.runNow(task.id)).result, "error");
  }
  assert.equal((await late.store.get(task.id))?.enabled, true);
  assert.deepEqual(late.cards, []);
});

test("failed runs you started by hand don't add to the count, but a refused run does and a stopped one doesn't", async (t) => {
  const late = lateHarness(t, JAN_5_9AM - 60_000, [
    "error",
    "error",
    "error",
    "cancelled",
    "blocked",
    "blocked",
  ]);
  const task = await addTask(late.store);
  await late.service.start();
  const fireNext = async () => {
    t.mock.timers.setTime((await late.store.get(task.id))!.nextRunAt!);
    await late.job(task.id).trigger();
    await late.settle();
  };
  for (let index = 0; index < 2; index += 1) {
    t.mock.timers.setTime(Date.now() + 1_000);
    assert.equal((await late.service.runNow(task.id)).result, "error");
  }
  await fireNext();
  assert.equal(
    (await late.store.get(task.id))?.enabled,
    true,
    "two failures by hand and one scheduled failure stay on",
  );

  await fireNext(); // stopped: neither a failure nor a break
  await fireNext(); // refused
  assert.equal((await late.store.get(task.id))?.enabled, true);
  await fireNext(); // refused again: the third unattended failure
  assert.equal((await late.store.get(task.id))?.enabled, false, "refusals count toward the pause");
  assert.equal(late.cards.length, 1);
});

test("turning a chat task off and on by hand starts a new count of failed runs", async (t) => {
  const late = lateHarness(t, JAN_5_9AM - 60_000, ["error", "error", "error"]);
  const task = await addTask(late.store);
  await late.service.start();
  const fireNext = async () => {
    t.mock.timers.setTime((await late.store.get(task.id))!.nextRunAt!);
    await late.job(task.id).trigger();
    await late.settle();
  };
  await fireNext();
  await fireNext();
  t.mock.timers.setTime(Date.now() + 1_000);
  await late.service.pause(task.id);
  t.mock.timers.setTime(Date.now() + 1_000);
  await late.service.resume(task.id);
  await fireNext();
  assert.equal(
    (await late.store.get(task.id))?.enabled,
    true,
    "the failure after turning it back on is the first of a new count",
  );
  assert.deepEqual(late.cards, []);
});

test("stopAndSettle cancels active runs and clears deferred catch-up so reevaluateCatchUp cannot dispatch after stop", async (t) => {
  const h = harness();
  t.after(() => h.service.stop());
  let deferred = true;
  h.service.setCatchUpDeferPolicy(() => deferred);
  const task1 = await addTask(h.store);
  const task2 = await h.store.save({
    name: "Second brief",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Summarize more changes.",
  });
  await h.store.updateRuntime(task2.id, { nextRunAt: Date.now() - 60_000 });
  await h.service.start();

  // Start task1 manually and hold its cancellation until we explicitly release it.
  h.holdCancellations();
  const manualRun = h.service.runNow(task1.id);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(h.service.isRunning(task1.id), true);

  let settled = false;
  const stopping = h.service.stopAndSettle().then(() => {
    settled = true;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false);
  assert.equal(h.hasDeferredCancellation(task1.id), true);

  h.releaseCancellation(task1.id);
  await stopping;
  await manualRun;
  assert.equal(h.service.isActive(), false);
  assert.equal(h.service.isRunning(task1.id), false);

  // Unblocking deferral after shutdown must not dispatch the cleared catch-up entry.
  deferred = false;
  h.service.reevaluateCatchUp();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(h.hasPending(task2.id), false);
});

test("pause rolls back durable pause and rearms the cron job when caller aborts after pauseWithRollback commits", async (t) => {
  const h = harness();
  t.after(() => h.service.stop());
  const task = await addTask(h.store);
  await h.service.start();
  const controller = new AbortController();
  const originalPauseWithRollback = h.store.pauseWithRollback.bind(h.store);
  h.store.pauseWithRollback = async (id: string) => {
    const result = await originalPauseWithRollback(id);
    controller.abort();
    return result;
  };

  await assert.rejects(h.service.pause(task.id, { signal: controller.signal }), /cancelled/u);
  assert.equal((await h.store.get(task.id))?.enabled, true);
  assert.ok(scheduledJobs.some((job) => job.name === `scheduled:${task.id}`));
});

for (const kind of ["script task", "script watch"] as const) {
  test(`resuming a ${kind} rechecks the reviewed file and keeps a replaced one paused`, async (t) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-schedule-resume-"));
    t.after(() => fs.rm(root, { recursive: true, force: true }));
    const workspace = path.join(root, "workspace");
    const scripts = path.join(workspace, ".aiden", "scripts");
    await fs.mkdir(scripts, { recursive: true });
    const name = kind === "script task" ? "report.sh" : "check.sh";
    const file = path.join(scripts, name);
    await fs.writeFile(file, "printf reviewed");
    const scriptBinding = await bindScheduledScript({
      script: name,
      workspaceRoot: workspace,
      homeDirectory: root,
    });
    const store = createScheduleStore(
      new MemoryPersistence<unknown[]>([]),
      new MemoryPersistence<unknown[]>([]),
    );
    const service = createScheduleServiceCore({
      store,
      execution: {
        run: async () => {
          throw new Error("not run");
        },
        cancel: () => false,
        cancelAll: () => undefined,
      },
      globallyEnabled: async () => true,
      broadcast: () => undefined,
      warn: () => undefined,
      error: () => undefined,
      verifyScriptBinding: (task) =>
        assertScheduledScriptBinding(task.scriptBinding, workspace, scheduledTaskScriptName(task)),
    });
    t.after(() => service.stop());
    const task = await store.save(
      kind === "script task"
        ? {
            name: "Script",
            mode: "script",
            cron: "0 9 * * *",
            timezone: "UTC",
            script: name,
            permission: "full",
            scriptBinding,
            enabled: false,
          }
        : {
            name: "Watch",
            mode: "llm",
            cron: "",
            timezone: "UTC",
            prompt: "Look.",
            permission: "full",
            scriptBinding,
            trigger: { kind: "watch", source: { type: "script", script: name }, everyMinutes: 60 },
            enabled: false,
          },
    );

    // The reviewed file is still the one on disk: resume works, and same-file edits are fine.
    await fs.writeFile(file, "printf edited in place");
    assert.equal((await service.resume(task.id)).enabled, true);
    await service.pause(task.id);

    // Atomic replacement keeps the name but changes the inode.
    await fs.rename(file, `${file}.old`);
    await fs.writeFile(file, "printf replaced");
    await assert.rejects(service.resume(task.id), /Review and save/u);
    assert.equal((await store.get(task.id))?.enabled, false);
  });
}

test("resuming a script task fails closed when no script check is wired", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await testbed.store.save({
    name: "Script",
    mode: "script",
    cron: "0 9 * * *",
    timezone: "UTC",
    script: "report.sh",
    permission: "full",
    scriptBinding: {
      version: 1,
      environment: "agent-shell-v1",
      location: "global",
      selection: "/scripts/report.sh",
      root: { path: "/scripts", device: "1", inode: "2" },
      file: { path: "/scripts/report.sh", device: "1", inode: "3" },
    },
    enabled: false,
  });
  await assert.rejects(testbed.service.resume(task.id), /Review and save/u);
  assert.equal((await testbed.store.get(task.id))?.enabled, false);
  // A task that runs no script resumes as before.
  const llm = await addTask(testbed.store);
  await testbed.service.pause(llm.id);
  assert.equal((await testbed.service.resume(llm.id)).enabled, true);
});

test("handleSystemResume catches up an overdue recurring Bot routine missed during OS sleep", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await testbed.store.save({
    name: "Morning brief",
    mode: "llm",
    cron: "0 8 * * *",
    timezone: "UTC",
    prompt: "Morning roundup",
    permission: "read-only",
    botId: "bot-chief",
    routineSchedule: { kind: "daily", time: "08:00" },
    enabled: true,
  });
  await testbed.service.start();
  // Simulate the machine sleeping past nextRunAt while the app stayed running.
  const missedAt = Date.now() - 10 * 60_000;
  await testbed.store.updateRuntime(task.id, { nextRunAt: missedAt });

  await testbed.service.handleSystemResume();
  const deadline = Date.now() + 2_000;
  while (!testbed.hasPending(task.id) && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 15));
  }
  assert.equal(
    testbed.hasPending(task.id),
    true,
    "overdue recurring routine was dispatched on resume",
  );
  testbed.releaseCancellation(task.id);
});

test("handleSystemResume preserves missed catch-up across locked wake -> re-sleep -> unlock and does not orphan retrying routines", async (t) => {
  let screenLocked = true;
  const testbed = harness();
  testbed.service.setCatchUpDeferPolicy(() => screenLocked);
  t.after(() => testbed.service.stop());

  const missedTask = await testbed.store.save({
    name: "Locked wake catch-up",
    mode: "llm",
    cron: "0 8 * * *",
    timezone: "UTC",
    prompt: "Daily brief",
    permission: "read-only",
    botId: "bot-chief",
    routineSchedule: { kind: "daily", time: "08:00" },
    enabled: true,
  });
  const retryingTask = await testbed.store.save({
    name: "Retrying routine",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Follow up",
    permission: "read-only",
    botId: "bot-chief",
    routineSchedule: { kind: "daily", time: "09:00" },
    enabled: true,
  });
  await testbed.service.start();
  const missedAt = Date.now() - 10 * 60_000;
  await testbed.store.updateRuntime(missedTask.id, { nextRunAt: missedAt });
  const retryingCurrent = await testbed.store.get(retryingTask.id);
  assert.ok(retryingCurrent?.nextRunAt !== undefined);
  await testbed.store.claimRoutineFire(
    retryingTask.id,
    retryingCurrent.nextRunAt,
    retryingCurrent.nextRunAt + 86_400_000,
  );

  const jobsBefore = new Set(scheduledJobs);
  assert.ok(jobsBefore.size >= 2);

  // Sleep -> wake while screen locked -> re-sleep -> wake and unlock.
  testbed.service.handleSystemSuspend();
  for (const job of jobsBefore) assert.equal(job.isRunning(), false, "paused on suspend");
  await testbed.service.handleSystemResume();
  assert.equal(testbed.hasPending(missedTask.id), false, "deferred while screen locked");
  for (const job of jobsBefore) {
    assert.equal(
      job.isRunning(),
      true,
      "re-armed on resume even when pendingRoutineFires is non-empty",
    );
  }

  testbed.service.handleSystemSuspend();
  screenLocked = false;
  await testbed.service.handleSystemResume();

  const deadline = Date.now() + 2_000;
  while (!testbed.hasPending(missedTask.id) && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 15));
  }
  assert.equal(
    testbed.hasPending(missedTask.id),
    true,
    "missed fire still dispatches after locked wake -> re-sleep -> unlock",
  );
  testbed.releaseCancellation(missedTask.id);
});
