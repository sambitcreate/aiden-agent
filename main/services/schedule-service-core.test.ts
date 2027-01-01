import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test, { type TestContext } from "node:test";
import {
  CATCH_UP_STAGGER_MS,
  createCatchUpQueue,
  createScheduleServiceCore,
  WALL_CLOCK_ERROR_BACKOFF_MS,
  WALL_CLOCK_MAX_SLICE_MS,
  type ScheduledRunTrigger,
} from "./schedule-service-core.js";
import { assertScheduledScriptBinding, bindScheduledScript } from "./schedule-script.js";
import { DataStore } from "./data-store.js";
import { scheduledTaskScriptName } from "./schedule-script-policy.js";
import { createScheduleStore, nextScheduledRun } from "./schedule-store.js";
import {
  SCHEDULE_TASKS_MAX_BYTES,
  SCHEDULE_TASKS_SCHEMA_VERSION,
  createScheduleTasksPersistenceAdapter,
  defaultScheduleTasksEnvelope,
  extractScheduleTasksVersion,
  isSafeScheduleTasksPayload,
  normalizeScheduleTasksEnvelope,
  type ScheduleTasksEnvelope,
} from "./schedule-store-envelope.js";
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
 * Move the mocked clock to a task's persisted `nextRunAt` and reconcile via the
 * wall-clock scheduler (never calling croner `job.trigger()`).
 */
async function advanceToDueAndReconcile(
  t: TestContext,
  testbed: ReturnType<typeof harness>,
  taskId: string,
): Promise<void> {
  const due = (await testbed.store.get(taskId))?.nextRunAt;
  assert.ok(due !== undefined, `expected scheduled nextRunAt for ${taskId}`);
  if (due > Date.now()) {
    if (mockedClocks.has(t)) {
      t.mock.timers.setTime(due);
    } else {
      t.mock.timers.enable({ apis: ["Date"], now: due });
      mockedClocks.add(t);
    }
  }
  testbed.service.resume();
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
    testbed.execution.run = async (current) => {
      const result = execute(current);
      signalStart();
      return testbed.store.recordRun(await result);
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
    assert.ok(
      (await testbed.store.get(task.id))!.nextRunAt !== undefined,
      "the rejected operation must keep nextRunAt armed",
    );
    admitted = new Promise<void>((resolve) => {
      signalStart = resolve;
    });
    await advanceToDueAndReconcile(t, testbed, task.id);
    await admitted;
    assert.equal(testbed.hasPending(task.id), true, "the rearmed schedule must still execute");
    await testbed.service.stopAndSettle();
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
  const originalSaveWithRollback = testbed.store.saveWithRollback.bind(testbed.store);
  Object.defineProperty(testbed.store, "saveWithRollback", {
    configurable: true,
    value: async (...args: Parameters<typeof originalSaveWithRollback>) => {
      const saved = await originalSaveWithRollback(...args);
      // Simulate a schedule boundary rollover between save and schedule() so
      // schedule() genuinely needs to persist an updated nextRunAt.
      return { ...saved, task: { ...saved.task, nextRunAt: undefined } };
    },
  });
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
  assert.ok(current.nextRunAt !== undefined, "rolled back pause keeps nextRunAt scheduled");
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
    const originalBatchUpdate = testbed.store.updateRuntimeBatch.bind(testbed.store);
    // Clear nextRunAt so startup genuinely needs to persist a schedule update.
    await originalUpdate(task.id, { nextRunAt: undefined });
    let failBatch = true;
    testbed.store.updateRuntimeBatch = async (...args) => {
      if (failBatch) {
        failBatch = false;
        throw new Error("startup schedule write failed");
      }
      return originalBatchUpdate(...args);
    };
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

for (const boundary of ["run publication", "runtime publication"] as const) {
  test(`obsolete automatic execution errors cannot publish after restart during ${boundary}`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    testbed.execution.run = async () => {
      throw new Error("obsolete scheduler failure");
    };
    await testbed.service.start();
    const entered = deferred<void>();
    const release = deferred<void>();
    if (boundary === "run publication") {
      testbed.runPersistence.beforeCommit = async () => {
        entered.resolve();
        await release.promise;
      };
    } else {
      testbed.taskPersistence.beforeCommit = async (draft) => {
        if ((draft[0] as ScheduledTask).lastError === "obsolete scheduler failure") {
          entered.resolve();
          await release.promise;
        }
      };
    }
    await advanceToDueAndReconcile(t, testbed, task.id);
    await entered.promise;
    testbed.service.stop();
    await testbed.service.start();
    const newer = await testbed.store.updateRuntime(task.id, {
      lastResult: "success",
      lastRunAt: Date.now(),
      chatId: "newer-scheduler-chat",
    });
    const broadcasts = testbed.broadcasts.length;
    release.resolve();
    for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

    assert.deepEqual(await testbed.store.get(task.id), newer);
    assert.equal(testbed.broadcasts.length, broadcasts);
    assert.deepEqual(testbed.errors, []);
    if (boundary !== "runtime publication") {
      assert.deepEqual(await testbed.store.runs(task.id), []);
    }
  });
}

test("a current automatic execution error still records and broadcasts the failure", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  testbed.execution.run = async () => {
    throw new Error("current scheduler failure");
  };
  await testbed.service.start();
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal((await testbed.store.get(task.id))?.lastError, "current scheduler failure");
  assert.equal((await testbed.store.runs(task.id)).length, 1);
  assert.deepEqual(testbed.broadcasts[testbed.broadcasts.length - 1], { taskId: task.id });
});

test("an error from a replaced schedule cannot update the current task", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  const failRun = deferred<ScheduledRun>();
  testbed.execution.run = () => failRun.promise;
  await testbed.service.start();
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.service.isRunning(task.id), true);

  const pausing = testbed.service.pause(task.id);
  failRun.reject(new Error("replaced schedule failure"));
  await pausing;
  const resumed = await testbed.service.resume(task.id);
  const broadcasts = testbed.broadcasts.length;
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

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

test("a current wall-clock trigger still claims and executes the scheduled task", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const before = (await testbed.store.get(task.id))!;
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.equal(testbed.hasPending(task.id), true);
  const claimed = (await testbed.store.get(task.id))!;
  assert.ok(claimed.updatedAt > before.updatedAt);
  assert.ok(claimed.nextRunAt! > Date.now());
  await testbed.service.stopAndSettle();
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

test("replacement schedule can run when predecessor loses ownership during lookup", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  const entered = deferred<void>();
  const release = deferred<void>();
  const get = testbed.store.get.bind(testbed.store);
  let holdFirst = true;
  testbed.store.get = async (id) => {
    const latest = await get(id);
    if (holdFirst && testbed.service.isRunning(task.id)) {
      holdFirst = false;
      entered.resolve();
      await release.promise;
    }
    return latest;
  };
  await advanceToDueAndReconcile(t, testbed, task.id);
  await entered.promise;
  assert.throws(() => testbed.service.runNow(task.id), /already running/u);
  await testbed.service.resume(task.id);
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.equal(
    testbed.hasPending(task.id),
    true,
    "obsolete lookup must not block replacement execution",
  );
  release.resolve();
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(
    testbed.service.isRunning(task.id),
    true,
    "obsolete cleanup must preserve the replacement slot",
  );
  assert.throws(() => testbed.service.runNow(task.id), /already running/u);
  assert.deepEqual(testbed.errors, []);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  await testbed.service.stopAndSettle();
});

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
  const entered = deferred<void>();
  const release = deferred<void>();
  const get = testbed.store.get.bind(testbed.store);
  let hold = true;
  testbed.store.get = async (id) => {
    const latest = await get(id);
    if (hold && testbed.service.isRunning(task.id)) {
      hold = false;
      entered.resolve();
      await release.promise;
    }
    return latest;
  };
  await advanceToDueAndReconcile(t, testbed, task.id);
  await entered.promise;
  const cancelling = testbed.service.cancelWorkspace("workspace-handoff");
  await new Promise((resolve) => setImmediate(resolve));
  await testbed.service.resumeWorkspace("workspace-handoff");
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  release.resolve();
  await cancelling;

  assert.equal(
    testbed.hasPending(task.id),
    true,
    "cancelling the obsolete snapshot must not cancel the new owner",
  );
  assert.equal(testbed.service.isRunning(task.id), true);
  assert.deepEqual(testbed.errors, []);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  await testbed.service.stopAndSettle();
});

test("a replaced schedule keeps its run slot once execution has started", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  await testbed.service.resume(task.id);
  assert.throws(() => testbed.service.runNow(task.id), /already running/u);
  assert.equal(testbed.hasPending(task.id), true);
  await testbed.service.stopAndSettle();
});

test("a pending manual run keeps its reservation when schedule ownership changes", async (t) => {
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

test("replacement schedule reclaims an obsolete pending claim without stale publication or cleanup", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());
  const task = await addTask(testbed.store);
  await testbed.service.start();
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
  await advanceToDueAndReconcile(t, testbed, task.id);
  await entered.promise;
  await testbed.service.resume(task.id);
  await advanceToDueAndReconcile(t, testbed, task.id);
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.equal(testbed.hasPending(task.id), true);
  const newer = await testbed.store.get(task.id);
  release.resolve();
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(await testbed.store.get(task.id), newer);
  assert.equal(testbed.service.isRunning(task.id), true);
  assert.equal(testbed.hasPending(task.id), true);
  assert.deepEqual(testbed.errors, []);
  assert.deepEqual(await testbed.store.runs(task.id), []);
  await testbed.service.stopAndSettle();
});

for (const automaticSource of ["wall-clock", "startup catch-up"] as const) {
  test(`${automaticSource} skips overlap with an active manual run without a synthetic failure`, async (t) => {
    const testbed = harness();
    t.after(() => testbed.service.stop());
    const task = await addTask(testbed.store);
    if (automaticSource === "wall-clock") await testbed.service.start();
    else await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
    const manual = testbed.service.runNow(task.id);
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(testbed.hasPending(task.id), true);
    const before = await testbed.store.get(task.id);
    const broadcasts = testbed.broadcasts.length;

    if (automaticSource === "wall-clock") {
      await advanceToDueAndReconcile(t, testbed, task.id);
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
    if (automaticSource === "wall-clock") {
      await testbed.service.start();
      await advanceToDueAndReconcile(t, testbed, task.id);
    } else {
      await testbed.store.updateRuntime(task.id, { nextRunAt: Date.now() - 60_000 });
      await testbed.service.start();
    }
    for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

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

test("lock-screen deferral holds overdue catch-up until unlock and never double-fires", async (t) => {
  // Yesterday's 09:00 fire was missed while the app was closed; it restarts locked at 08:59:59.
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

  // While the screen is locked, even across the next day's 09:00 boundary, nothing dispatches.
  t.mock.timers.tick(1_000);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(triggers.length, 0, "overdue catch-up stays deferred while the screen is locked");

  // Unlocking reconciles and runs once, advancing nextRunAt to tomorrow 09:00.
  locked = false;
  service.resume();
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

  const next = (await store.get(task.id))!.nextRunAt!;
  assert.equal(next, Date.UTC(2026, 0, 6, 9, 0));

  // A redundant resume/reevaluate must not fire again or claim tomorrow's fire early.
  service.reevaluateCatchUp();
  service.resume();
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(
    triggers.map((entry) => entry.trigger),
    [{ kind: "automatic", fireTime: missedAt }],
    "unlock must run the missed fire once and never claim tomorrow's fire early",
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
  const fireDue = async () => {
    service.resume();
    await settle();
  };
  return { store, service, ran, cards, errors, settle, fireDue };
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

  // Its next time runs as usual on wake/clock arrival.
  t.mock.timers.setTime(JAN_5_9AM + 24 * HOUR);
  await late.fireDue();
  assert.deepEqual(late.ran, [{ kind: "automatic", fireTime: JAN_5_9AM + 24 * HOUR }]);
});

for (const [hoursAsleep, runs] of [
  [4, true],
  [13, false],
] as const) {
  test(`a chat task waking ${hoursAsleep} hours after its time ${runs ? "still runs" : "records a skip"}`, async (t) => {
    const late = lateHarness(t, JAN_5_9AM - 60_000);
    const task = await addTask(late.store);
    assert.equal(task.nextRunAt, JAN_5_9AM);
    await late.service.start();
    await late.settle();

    // The computer slept through 09:00 and resumes hours later.
    late.service.suspend();
    t.mock.timers.setTime(JAN_5_9AM + hoursAsleep * HOUR);
    await late.fireDue();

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
    await late.fireDue();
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
    await late.fireDue();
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
    await late.fireDue();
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
  const restored = await h.store.get(task.id);
  assert.equal(restored?.enabled, true);
  assert.ok(restored?.nextRunAt !== undefined);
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

test("OS suspend pauses timer arming and resume reconciles overdue recurring, one-shot, and pendingRoutineFires without restart", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const runs: Array<{ taskId: string; runId?: string; trigger?: ScheduledRunTrigger }> = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, runId, trigger) => {
        runs.push({ taskId: task.id, runId, trigger });
        if (task.botId && runId) {
          await store.settleRoutineFire(task.id, runId);
        }
        return {
          id: runId ?? `run-${runs.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  const recurring = await store.save({
    name: "Morning recurring",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Check morning status.",
  });
  const oneShot = await store.save({
    name: "One-shot reminder",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Ping once.",
    runAt: startMs + 30 * 60_000,
  });
  const botRoutine = await store.save({
    botId: "bot-chef",
    name: "Pending retry routine",
    mode: "llm",
    cron: "0 18 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "18:00" },
    prompt: "Check pending fire.",
  });
  const pendingFireTime = startMs + 45 * 60_000;
  await store.updateRuntime(botRoutine.id, { nextRunAt: pendingFireTime });
  await store.claimRoutineFire(botRoutine.id, pendingFireTime, Date.UTC(2026, 0, 5, 18, 0));

  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();
  assert.equal(runs.length, 0, "nothing should fire before due times");

  // Simulate OS sleep across all three due times.
  service.suspend();
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 10, 0));
  t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS * 2);
  await settle();
  assert.equal(runs.length, 0, "suspended scheduler must not fire timers while asleep");

  // Simulate OS resume / unlock-screen without restarting the service.
  service.resume();
  await settle();
  t.mock.timers.tick(CATCH_UP_STAGGER_MS);
  await settle();
  t.mock.timers.tick(CATCH_UP_STAGGER_MS);
  await settle();

  assert.deepEqual(
    runs.map((entry) => entry.taskId).sort(),
    [botRoutine.id, oneShot.id, recurring.id].sort(),
    "resume must reconcile overdue recurring, one-shot, and pendingRoutineFires",
  );
  assert.equal((await store.get(recurring.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));
  assert.equal((await store.get(oneShot.id))?.enabled, false);
  assert.ok((await store.get(oneShot.id))?.completedAt !== undefined);
  assert.deepEqual((await store.get(botRoutine.id))?.pendingRoutineFires ?? [], []);
});

test("silent wall-clock jump without a power event reconciles overdue tasks on the next 60-second slice", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 7, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: Array<{ taskId: string; trigger?: ScheduledRunTrigger }> = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, _runId, trigger) => {
        ran.push({ taskId: task.id, trigger });
        return {
          id: `run-${ran.length}`,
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
    error: () => undefined,
  });
  t.after(() => service.stop());

  const task = await addTask(store);
  assert.equal(task.nextRunAt, Date.UTC(2026, 0, 5, 9, 0));
  await service.start();
  for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(ran, []);

  // Jump the system clock forward past 09:00 without any OS power event.
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 10, 30));
  t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS);
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(ran, [
    { taskId: task.id, trigger: { kind: "automatic", fireTime: Date.UTC(2026, 0, 5, 9, 0) } },
  ]);
  assert.equal((await store.get(task.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));
});

test("overdue catch-up after OS wake stays bounded to CATCH_UP_CONCURRENCY until an in-flight turn completes", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const startedOrder: string[] = [];
  const inFlight = new Map<string, ReturnType<typeof deferred<ScheduledRun>>>();
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: (task) => {
        startedOrder.push(task.id);
        const handle = deferred<ScheduledRun>();
        inFlight.set(task.id, handle);
        return handle.promise;
      },
      cancel: (taskId) => {
        inFlight.get(taskId)?.resolve({
          id: `cancelled-${taskId}`,
          taskId,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "blocked",
          output: "",
          cancelled: true,
        });
        return inFlight.delete(taskId);
      },
      cancelAll: () => {
        for (const [taskId, handle] of [...inFlight]) {
          handle.resolve({
            id: `cancelled-${taskId}`,
            taskId,
            startedAt: Date.now(),
            finishedAt: Date.now(),
            result: "blocked",
            output: "",
            cancelled: true,
          });
          inFlight.delete(taskId);
        }
      },
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stopAndSettle());

  const first = await store.save({
    botId: "bot-a",
    name: "Slow routine 1",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Long research 1.",
  });
  const second = await store.save({
    botId: "bot-b",
    name: "Slow routine 2",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Long research 2.",
  });
  const third = await store.save({
    botId: "bot-c",
    name: "Fast status check",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Quick check.",
  });

  await service.start();
  service.suspend();
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 9, 5));
  service.resume();

  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();
  assert.deepEqual(startedOrder, [first.id], "first overdue routine claims and starts immediately");
  assert.equal((await store.get(first.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));

  // Advance one stagger interval while first turn is still running.
  t.mock.timers.tick(CATCH_UP_STAGGER_MS);
  await settle();
  assert.deepEqual(startedOrder, [first.id, second.id]);
  assert.equal((await store.get(second.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));

  // While both catch-up slots are held by slow turns, the third routine must wait.
  assert.equal(service.isRunning(first.id), true);
  assert.equal(service.isRunning(second.id), true);
  t.mock.timers.tick(CATCH_UP_STAGGER_MS * 10);
  await settle();
  assert.deepEqual(
    startedOrder,
    [first.id, second.id],
    "third overdue routine must wait while both CATCH_UP_CONCURRENCY slots are occupied",
  );
  assert.equal(service.isRunning(third.id), false);

  // Finishing one in-flight turn frees a catch-up slot and admits the third routine.
  inFlight.get(first.id)!.resolve({
    id: `done-${first.id}`,
    taskId: first.id,
    startedAt: Date.now(),
    finishedAt: Date.now(),
    result: "success",
    output: "done",
  });
  inFlight.delete(first.id);
  await settle();
  assert.deepEqual(
    startedOrder,
    [first.id, second.id, third.id],
    "third overdue routine must start once an in-flight slot completes",
  );
  assert.equal((await store.get(third.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));
  assert.equal((await store.get(third.id))?.pendingRoutineFires?.length, 1);
  assert.equal(service.isRunning(third.id), true);
});

test("waking days late records too_late for chat tasks while coalescing Bot routines to the latest due occurrence", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 0);
  const late = lateHarness(t, startMs);
  const chatTask = await addTask(late.store);
  const botTask = await late.store.save({
    botId: "bot-chef",
    name: "Daily check",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Check the inbox.",
  });
  await late.service.start();
  await late.settle();

  // Sleep for 3 days + 14 hours: chat task is >12h late (most recent 09:00 was 14h ago),
  // Bot routine coalesces missed occurrences to Jan 8 09:00.
  late.service.suspend();
  t.mock.timers.setTime(Date.UTC(2026, 0, 8, 23, 0));
  late.service.resume();
  await late.settle();
  t.mock.timers.tick(CATCH_UP_STAGGER_MS);
  await late.settle();

  const [chatRun] = await late.store.runs(chatTask.id);
  assert.equal(chatRun?.result, "skipped");
  assert.equal(chatRun?.reason, "too_late");
  assert.equal((await late.store.get(chatTask.id))?.nextRunAt, Date.UTC(2026, 0, 9, 9, 0));

  assert.equal(late.ran.length, 1);
  assert.deepEqual(late.ran[0], {
    kind: "automatic",
    fireTime: Date.UTC(2026, 0, 8, 9, 0),
    routineTiming: { scheduledFor: Date.UTC(2026, 0, 8, 9, 0), timezone: "UTC" },
  });
  assert.equal((await late.store.get(botTask.id))?.nextRunAt, Date.UTC(2026, 0, 9, 9, 0));
});

test("deferred due tasks and pending routine recoveries survive lock -> suspend -> wake-still-locked -> unlock without leaking dedupe markers", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 10, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, runId) => {
        ran.push(task.id);
        if (task.botId && runId) await store.settleRoutineFire(task.id, runId);
        return {
          id: runId ?? `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  let locked = true;
  service.setCatchUpDeferPolicy(() => locked);

  const overdueTask = await addTask(store);
  await store.updateRuntime(overdueTask.id, { nextRunAt: Date.UTC(2026, 0, 5, 9, 0) });

  const pendingBot = await store.save({
    botId: "bot-chef",
    name: "Pending recovery",
    mode: "llm",
    cron: "0 18 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "18:00" },
    prompt: "Recover pending fire.",
  });
  const pendingFireTime = Date.UTC(2026, 0, 5, 9, 30);
  await store.updateRuntime(pendingBot.id, { nextRunAt: pendingFireTime });
  await store.claimRoutineFire(pendingBot.id, pendingFireTime, Date.UTC(2026, 0, 5, 18, 0));

  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };

  await service.start();
  await settle();
  assert.deepEqual(ran, [], "both overdue fires stay deferred while screen is locked");

  // Sleep while deferred, also trigger a stale reevaluate while suspended, then wake still locked.
  service.suspend();
  service.reevaluateCatchUp();
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 10, 30));
  service.resume();
  await settle();
  assert.deepEqual(ran, [], "still-locked wake keeps catch-up deferred without dropping dedupe");

  // Unlocking must dispatch both the due task and the pending routine recovery.
  locked = false;
  service.resume();
  await settle();
  t.mock.timers.tick(CATCH_UP_STAGGER_MS);
  await settle();
  assert.deepEqual(
    [...ran].sort(),
    [overdueTask.id, pendingBot.id].sort(),
    "both deferred due task and pending routine fire must run once unlocked",
  );
  assert.deepEqual((await store.get(pendingBot.id))?.pendingRoutineFires ?? [], []);
});

test("transient store.list failure re-arms the wall-clock scheduler with exponential backoff instead of disarming permanently", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 59);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: string[] = [];
  const errors: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ran.push(task.id);
        return {
          id: `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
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

  const task = await addTask(store);
  assert.equal(task.nextRunAt, Date.UTC(2026, 0, 5, 9, 0));
  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();

  const originalList = store.list.bind(store);
  let remainingFailures = 2;
  let listCalls = 0;
  store.list = async () => {
    listCalls += 1;
    if (remainingFailures > 0) {
      remainingFailures -= 1;
      throw new Error("transient disk I/O error");
    }
    return originalList();
  };

  // Arrive at 09:00: first scan fails and arms first backoff (5s).
  t.mock.timers.tick(60_000);
  await settle();
  assert.equal(listCalls, 1);
  assert.deepEqual(ran, []);

  // Halfway through the 5s backoff window: must not hot-loop.
  t.mock.timers.tick(WALL_CLOCK_ERROR_BACKOFF_MS - 1_000);
  await settle();
  assert.equal(listCalls, 1);

  // First backoff fires and fails a second time -> arms 10s backoff.
  t.mock.timers.tick(1_000);
  await settle();
  assert.equal(listCalls, 2);
  assert.deepEqual(ran, []);

  // Halfway through the 10s backoff window: still no hot-loop.
  t.mock.timers.tick(WALL_CLOCK_ERROR_BACKOFF_MS);
  await settle();
  assert.equal(listCalls, 2);

  // Second backoff fires, store.list() succeeds, and the due task runs cleanly.
  t.mock.timers.tick(WALL_CLOCK_ERROR_BACKOFF_MS);
  await settle();
  assert.deepEqual(ran, [task.id]);
  assert.equal((await store.get(task.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));
  assert.equal(errors.length, 2);
});

test("on-time scheduled runs still fire while the screen is locked and computer is awake, while overdue catch-up waits for unlock", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 59);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task, runId) => {
        ran.push(task.id);
        if (task.botId && runId) await store.settleRoutineFire(task.id, runId);
        return {
          id: runId ?? `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  let locked = true;
  service.setCatchUpDeferPolicy(() => locked);

  const onTimeWakeUp = await store.save({
    botId: "bot-chef",
    name: "Wake-up",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    routineSchedule: { kind: "daily", time: "09:00" },
    prompt: "Check flight status.",
  });
  const overdueTask = await addTask(store);
  await store.updateRuntime(overdueTask.id, { nextRunAt: Date.UTC(2026, 0, 4, 9, 0) });

  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await service.start();
  await settle();
  assert.deepEqual(ran, []);

  // Computer stays awake with screen locked until 09:00: on-time routine fires, overdue catch-up stays deferred.
  t.mock.timers.tick(60_000);
  await settle();
  assert.deepEqual(
    ran,
    [onTimeWakeUp.id],
    "on-time routine must fire while awake even when the screen is locked",
  );
  assert.equal((await store.get(onTimeWakeUp.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));

  // Unlocking releases the deferred overdue task.
  locked = false;
  service.resume();
  await settle();
  assert.deepEqual(ran, [onTimeWakeUp.id, overdueTask.id]);
});

test("enabled cron task whose next occurrence is past expiresAt wakes at expiry, disables, and records an expired skip", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ran.push(task.id);
        return {
          id: `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  // Next 09:00 occurrence is after expiresAt (08:30), so store saves nextRunAt = undefined.
  const expiringTask = await store.save({
    name: "Expiring before next cron",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Should never run.",
    expiresAt: Date.UTC(2026, 0, 5, 8, 30),
  });
  assert.equal(expiringTask.nextRunAt, undefined);

  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();
  assert.equal((await store.get(expiringTask.id))?.enabled, true);

  // Advance past 08:30: scheduler must wake at expiry, disable the task, and record skipped (expired).
  for (let min = 0; min < 30; min += 1) {
    t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS);
    await settle();
  }
  t.mock.timers.tick(1_000);
  await settle();

  assert.deepEqual(ran, [], "expired task must never execute");
  const after = await store.get(expiringTask.id);
  assert.equal(after?.enabled, false);
  assert.ok(after?.completedAt !== undefined);
  const [skip] = await store.runs(expiringTask.id);
  assert.equal(skip?.result, "skipped");
  assert.equal(skip?.reason, "expired");
});

test("pre-claim failure backs off exponentially instead of retrying every 3 seconds", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 59);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ran.push(task.id);
        return {
          id: `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  const task = await addTask(store);
  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();

  const originalUpdateRuntime = store.updateRuntime.bind(store);
  let failClaims = 2;
  store.updateRuntime = async (...args) => {
    if (failClaims > 0) {
      failClaims -= 1;
      throw new Error("claim write failed");
    }
    return originalUpdateRuntime(...args);
  };

  // Arrive at 09:00: first claim fails, records 1 error run, and backs off for 60s.
  t.mock.timers.tick(60_000);
  await settle();
  assert.equal((await store.runs(task.id)).length, 1);
  assert.equal((await store.runs(task.id))[0]?.result, "error");

  // Advancing 30s (10x stagger) must NOT retry or write additional error runs.
  for (let step = 0; step < 10; step += 1) {
    t.mock.timers.tick(CATCH_UP_STAGGER_MS);
    await settle();
  }
  assert.equal((await store.runs(task.id)).length, 1, "must not retry every 3s during backoff");

  // Reaching 60s retries once, fails a second time, and backs off for 120s.
  t.mock.timers.tick(30_000);
  await settle();
  assert.equal((await store.runs(task.id)).length, 2);

  // Advancing 60s stays in the 120s backoff window.
  t.mock.timers.tick(60_000);
  await settle();
  assert.equal((await store.runs(task.id)).length, 2);

  // Completing the 120s backoff retries and succeeds cleanly.
  t.mock.timers.tick(60_000);
  await settle();
  assert.deepEqual(ran, [task.id]);
  assert.equal((await store.get(task.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));
});

test("backward wall-clock jump does not fire early, skip the due time, double-fire, or stall subsequent fires", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 8, 50);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const ran: Array<{ taskId: string; at: number }> = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ran.push({ taskId: task.id, at: Date.now() });
        return {
          id: `run-${ran.length}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  const task = await addTask(store);
  assert.equal(task.nextRunAt, Date.UTC(2026, 0, 5, 9, 0));
  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();

  // Clock jumps backwards by 1 hour (08:50 -> 07:50); slices must re-arm without firing early.
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 7, 50));
  for (let min = 0; min < 69; min += 1) {
    t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS);
    await settle();
  }
  assert.deepEqual(ran, [], "must not fire before 09:00 after backward clock jump");

  // Reaching 09:00 fires exactly once and advances nextRunAt to tomorrow 09:00.
  t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS);
  await settle();
  assert.deepEqual(ran, [{ taskId: task.id, at: Date.UTC(2026, 0, 5, 9, 0) }]);
  assert.equal((await store.get(task.id))?.nextRunAt, Date.UTC(2026, 0, 6, 9, 0));

  // Clock jumps backwards across 09:00 again (09:00 -> 08:55); crossing 09:00 must not double-fire,
  // and a new task scheduled at 08:57 after the jump still fires on time without stalling on lastFiredAt.
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 8, 55));
  const followUp = await service.save({
    name: "Post-jump one-shot",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Run at 08:57.",
    runAt: Date.UTC(2026, 0, 5, 8, 57),
  });
  for (let min = 0; min < 6; min += 1) {
    t.mock.timers.tick(WALL_CLOCK_MAX_SLICE_MS);
    await settle();
  }
  assert.deepEqual(ran, [
    { taskId: task.id, at: Date.UTC(2026, 0, 5, 9, 0) },
    { taskId: followUp.id, at: Date.UTC(2026, 0, 5, 8, 57) },
  ]);
});

test("start() with 40 unchanged tasks performs 0 disk writes while arming timers, and rescheduleAll()/resumeWorkspace() batch N changes into 1 atomic write", async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-sched-service-batch-"));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));

  let atomicWrites = 0;
  const makeRealStore = (counting: boolean) => {
    const envelopeStore = new DataStore<ScheduleTasksEnvelope>(
      "schedules.json",
      defaultScheduleTasksEnvelope(),
      () => dir,
      {
        compact: true,
        fileMode: 0o600,
        maxBytes: SCHEDULE_TASKS_MAX_BYTES,
        preserveCorruptFile: true,
        normalize: normalizeScheduleTasksEnvelope,
        isSafe: isSafeScheduleTasksPayload,
        rejectCorruptWrite: true,
        rejectUnsafeWrite: true,
        lastGoodBackup: true,
        schemaVersion: SCHEDULE_TASKS_SCHEMA_VERSION,
        getSchemaVersion: extractScheduleTasksVersion,
        ...(counting
          ? {
              afterWritePublish: () => {
                atomicWrites += 1;
              },
            }
          : {}),
      },
    );
    const taskPersistence = createScheduleTasksPersistenceAdapter(envelopeStore);
    const runPersistence = new MemoryPersistence<unknown[]>([]);
    return { envelopeStore, store: createScheduleStore(taskPersistence, runPersistence, Date.now) };
  };

  const now = Date.now();
  const baseNext = nextScheduledRun("0 9 * * *", "UTC", new Date(now));
  const initialUpdatedAt = now - 5_000;
  const taskCount = 40;
  const seeded = Array.from({ length: taskCount }, (_, i) => ({
    id: `svc-task-${String(i).padStart(2, "0")}`,
    name: `Daily check ${i}`,
    prompt: `Check status for ${i}.`,
    cron: "0 9 * * *",
    timezone: "UTC",
    mode: "llm" as const,
    permission: "read-only" as const,
    workspaceId: "ws-batch",
    enabled: true,
    notify: true,
    nextRunAt: baseNext,
    createdAt: now - 60_000,
    updatedAt: initialUpdatedAt,
  }));

  const seed = makeRealStore(false);
  await seed.envelopeStore.update((env) => {
    env.tasks = seeded;
  });

  const cold = makeRealStore(true);
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store: cold.store,
    execution: {
      run: async (task) => {
        ran.push(task.id);
        return {
          id: `run-${task.id}`,
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        };
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  // 1. Cold start() with unchanged nextRunAt: 0 atomic writes, updatedAt preserved, timers armed.
  atomicWrites = 0;
  await service.start();
  assert.equal(atomicWrites, 0, "start() must perform 0 writes when all nextRunAt are unchanged");
  const afterStart = await cold.store.list();
  assert.equal(afterStart.length, taskCount);
  assert.ok(afterStart.every((task) => task.updatedAt === initialUpdatedAt));

  // 2. rescheduleAll() when all 40 tasks' nextRunAt changed: 1 batched atomic write.
  await service.setGlobalEnabled(false);
  await cold.envelopeStore.update((env) => {
    for (const raw of env.tasks as Array<{ nextRunAt?: number }>) {
      raw.nextRunAt = baseNext + 86_400_000;
    }
  });
  atomicWrites = 0;
  await service.setGlobalEnabled(true);
  assert.equal(
    atomicWrites,
    1,
    "rescheduleAll() must persist all 40 changed tasks in 1 batched atomic write",
  );
  assert.ok((await cold.store.list()).every((task) => task.nextRunAt === baseNext));

  // 3. resumeWorkspace() when all 40 tasks' nextRunAt changed: 1 batched atomic write.
  await service.cancelWorkspace("ws-batch");
  await cold.envelopeStore.update((env) => {
    for (const raw of env.tasks as Array<{ nextRunAt?: number }>) {
      raw.nextRunAt = baseNext + 86_400_000;
    }
  });
  atomicWrites = 0;
  await service.resumeWorkspace("ws-batch");
  assert.equal(
    atomicWrites,
    1,
    "resumeWorkspace() must persist all 40 changed tasks in 1 batched atomic write",
  );
  assert.ok((await cold.store.list()).every((task) => task.nextRunAt === baseNext));

  // 4. Verify .last-good backup holds the post-batch durable state if primary is corrupted.
  await fs.writeFile(path.join(dir, "schedules.json"), "{corrupt", { mode: 0o600 });
  const recovered = makeRealStore(false);
  const loaded = await recovered.store.list();
  assert.equal(loaded.length, taskCount);
  assert.ok(loaded.every((task) => task.nextRunAt === baseNext));
  assert.deepEqual(ran, []);
});

test("start() preserves overdue catch-up, expires past-deadline tasks, and batches changed tasks in one write", async (t) => {
  const startMs = Date.UTC(2026, 0, 5, 10, 0);
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: startMs });
  const taskPersistence = new MemoryPersistence<unknown[]>([]);
  let taskUpdates = 0;
  const origUpdate = taskPersistence.update.bind(taskPersistence);
  taskPersistence.update = (mutation, isCurrent) => {
    taskUpdates += 1;
    return origUpdate(mutation, isCurrent);
  };
  const store = createScheduleStore(taskPersistence, new MemoryPersistence<unknown[]>([]));
  const broadcasts: Array<Record<string, unknown>> = [];
  const ran: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ran.push(task.id);
        return store.recordRun({
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "ok",
        });
      },
      cancel: () => false,
      cancelAll: () => undefined,
    },
    globallyEnabled: async () => true,
    broadcast: (payload) => void broadcasts.push(payload),
    warn: () => undefined,
    error: () => undefined,
    catchUp: { staggerMs: 0 },
  });
  t.after(() => service.stop());

  // 1. Unchanged future task
  const unchanged = await store.save({
    name: "Unchanged",
    mode: "llm",
    cron: "0 12 * * *",
    timezone: "UTC",
    prompt: "Run at noon.",
  });
  // 2. Overdue task (1 hour late -> should catch up, NOT overwrite nextRunAt during start())
  const overdue = await store.save({
    name: "Overdue",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Missed 9am.",
  });
  await store.updateRuntime(overdue.id, { nextRunAt: Date.UTC(2026, 0, 5, 9, 0) });
  // 3. Stale future nextRunAt (needs recalculation to 11:00 today)
  const stale = await store.save({
    name: "Stale",
    mode: "llm",
    cron: "0 11 * * *",
    timezone: "UTC",
    prompt: "Run at 11am.",
  });
  await store.updateRuntime(stale.id, { nextRunAt: Date.UTC(2026, 0, 6, 11, 0) });
  // 4. Expired cron task with future nextRunAt (nowMs > expiresAt -> disables & broadcasts)
  const expired = await store.save({
    name: "Expired",
    mode: "llm",
    cron: "0 13 * * *",
    timezone: "UTC",
    prompt: "Past expiry.",
    expiresAt: Date.UTC(2026, 0, 5, 14, 0),
  });
  // Advance clock past expired.expiresAt? Keep startMs = 10:00 and set expiresAt via raw draft to 09:30
  await taskPersistence.update((draft) => {
    const row = draft.find((entry) => (entry as { id?: string }).id === expired.id) as
      | { expiresAt?: number }
      | undefined;
    if (row) row.expiresAt = Date.UTC(2026, 0, 5, 9, 30);
  });

  taskUpdates = 0;
  await service.start();
  // Wait for overdue catch-up dispatch to complete.
  for (let i = 0; i < 30; i += 1) await new Promise((resolve) => setImmediate(resolve));

  assert.equal((await store.get(unchanged.id))?.updatedAt, unchanged.updatedAt);
  assert.equal((await store.get(stale.id))?.nextRunAt, Date.UTC(2026, 0, 5, 11, 0));
  const expiredAfter = await store.get(expired.id);
  assert.equal(expiredAfter?.enabled, false);
  assert.equal(expiredAfter?.nextRunAt, undefined);
  assert.equal(expiredAfter?.completedAt, startMs);
  assert.ok(
    broadcasts.some((payload) => payload.taskId === expired.id),
    "expired task must emit a broadcast after batch commit",
  );
  assert.deepEqual(ran, [overdue.id], "overdue task must still catch up at startup");
  // Expected taskPersistence.update calls: 1 for batched start (stale + expired), 1 for overdue claim, 1 for overdue recordRun.
  assert.equal(taskUpdates, 3);

  // Confirm the 0-write unchanged task is armed identically and fires at its scheduled minute.
  t.mock.timers.setTime(Date.UTC(2026, 0, 5, 12, 0));
  service.resume();
  for (let i = 0; i < 30; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.ok(
    ran.includes(unchanged.id),
    "unchanged task armed without a startup write must still fire on time",
  );
});

test("concurrent task deletion and edit mid-start() are not clobbered by the batched startup write", async (t) => {
  const testbed = harness();
  t.after(() => testbed.service.stop());

  const first = await addTask(testbed.store);
  const second = await addTask(testbed.store);
  const third = await addTask(testbed.store);
  // Make all three need a nextRunAt update during start().
  await testbed.store.updateRuntime(first.id, { nextRunAt: first.nextRunAt! + 86_400_000 });
  await testbed.store.updateRuntime(second.id, { nextRunAt: second.nextRunAt! + 86_400_000 });
  await testbed.store.updateRuntime(third.id, { nextRunAt: third.nextRunAt! + 86_400_000 });

  const orderedIds = (await testbed.store.list()).map((task) => task.id);
  const editedId = orderedIds[0]!;
  const deletedId = orderedIds[1]!;
  const survivingId = orderedIds[2]!;
  const expectedSurvivingNext = [first, second, third].find(
    (task) => task.id === survivingId,
  )!.nextRunAt;

  const originalGet = testbed.store.get.bind(testbed.store);
  let mutatedMidStart = false;
  testbed.store.get = async (id) => {
    const task = await originalGet(id);
    if (!mutatedMidStart && id === survivingId) {
      mutatedMidStart = true;
      // Both editedId and deletedId are already queued in plannedUpdates; mutate them
      // before updateRuntimeBatch commits.
      await testbed.service.pause(editedId);
      await testbed.service.remove(deletedId);
    }
    return task;
  };

  await testbed.service.start();

  const survivingAfter = await originalGet(survivingId);
  const editedAfter = await originalGet(editedId);
  const deletedAfter = await originalGet(deletedId);

  assert.equal(survivingAfter?.enabled, true);
  assert.equal(survivingAfter?.nextRunAt, expectedSurvivingNext);
  assert.equal(editedAfter?.enabled, false, "concurrent pause mid-start must not be overwritten");
  assert.equal(deletedAfter, undefined, "concurrent delete mid-start must not fail start()");
});
