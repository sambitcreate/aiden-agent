import assert from "node:assert/strict";
import test from "node:test";
import { SCHEDULED_TASK_TIME_LIMITS } from "../../renderer/shared/scheduled-task-trigger.js";
import {
  createScheduledNotificationGate,
  decideScheduledNotification,
  formatScheduledDigestBody,
  MAX_DEFERRED_SCHEDULED_NOTIFICATIONS,
  type DeferredScheduledNotification,
  type ScheduledNotificationPolicy,
} from "./schedule-notification-gate.js";
import { computeNextRun, createScheduleServiceCore } from "./schedule-service-core.js";
import { createScheduleStore, projectScheduledTaskForRenderer } from "./schedule-store-core.js";
import { scheduledSettingsPatch } from "./scheduled-settings-core.js";
import { MemoryPersistence } from "./task-persistence-test-support.js";
import type { ScheduledRun } from "./types.js";

// ---------------------------------------------------------------------------
// 1. Notification Gate: decideScheduledNotification & createScheduledNotificationGate
// ---------------------------------------------------------------------------

test("midnight-crossing quiet hours defer until morning end and allow at exact boundary", () => {
  const policy: ScheduledNotificationPolicy = {
    quietHours: { enabled: true, start: "22:00", end: "07:00" },
    dailyNotificationLimit: 10,
  };
  assert.deepEqual(
    decideScheduledNotification({
      policy,
      now: Date.parse("2026-10-27T21:59:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "now" },
  );
  assert.deepEqual(
    decideScheduledNotification({
      policy,
      now: Date.parse("2026-10-27T22:00:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "defer", until: Date.parse("2026-10-28T07:00:00Z") },
  );
  assert.deepEqual(
    decideScheduledNotification({
      policy,
      now: Date.parse("2026-10-28T03:15:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "defer", until: Date.parse("2026-10-28T07:00:00Z") },
  );
  assert.deepEqual(
    decideScheduledNotification({
      policy,
      now: Date.parse("2026-10-28T07:00:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "now" },
  );
});

test("quiet hours handle daytime windows, disabled state, equal bounds, and spring DST", () => {
  assert.deepEqual(
    decideScheduledNotification({
      policy: { quietHours: { enabled: true, start: "12:00", end: "14:00" } },
      now: Date.parse("2026-10-27T13:00:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "defer", until: Date.parse("2026-10-27T14:00:00Z") },
  );
  assert.deepEqual(
    decideScheduledNotification({
      policy: { quietHours: { enabled: false, start: "22:00", end: "07:00" } },
      now: Date.parse("2026-10-27T23:30:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "now" },
  );
  assert.deepEqual(
    decideScheduledNotification({
      policy: { quietHours: { enabled: true, start: "09:00", end: "09:00" } },
      now: Date.parse("2026-10-27T09:30:00Z"),
      timeZone: "UTC",
      sentToday: 0,
    }),
    { kind: "now" },
  );
  // 2027-03-14 01:00 EST -> clocks spring forward at 02:00 -> 07:00 EDT is 11:00Z.
  assert.deepEqual(
    decideScheduledNotification({
      policy: { quietHours: { enabled: true, start: "22:00", end: "07:00" } },
      now: Date.parse("2027-03-14T06:00:00Z"),
      timeZone: "America/New_York",
      sentToday: 0,
    }),
    { kind: "defer", until: Date.parse("2027-03-14T11:00:00Z") },
  );
});

test("morning digest batches overnight quiet-hours notifications via a single timer and flushIfDue", async (t) => {
  const startMs = Date.parse("2026-10-27T23:00:00Z");
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: startMs });
  const digests: Array<readonly DeferredScheduledNotification[]> = [];
  const gate = createScheduledNotificationGate({
    getPolicy: () => ({
      quietHours: { enabled: true, start: "22:00", end: "07:00" },
      dailyNotificationLimit: 5,
    }),
    timeZone: () => "UTC",
    onDigest: (items) => {
      digests.push(items);
    },
  });
  t.after(() => gate.stop());

  const first = await gate.submit({
    taskId: "t1",
    taskName: "Build monitor",
    body: "CI failed on main",
    chatId: "chat-1",
  });
  assert.deepEqual(first, { kind: "defer", until: Date.parse("2026-10-28T07:00:00Z") });

  t.mock.timers.setTime(Date.parse("2026-10-28T02:00:00Z"));
  const second = await gate.submit({
    taskId: "t2",
    taskName: "Inbox digest",
    body: "3 unread messages",
  });
  assert.deepEqual(second, { kind: "defer", until: Date.parse("2026-10-28T07:00:00Z") });
  assert.equal(gate.pending().length, 2);
  assert.equal(gate.sentToday(), 0);

  // Calling flushIfDue while still inside quiet hours is a no-op.
  assert.deepEqual(await gate.flushIfDue(Date.parse("2026-10-28T06:30:00Z")), []);
  assert.equal(digests.length, 0);
  assert.equal(gate.pending().length, 2);

  // Advance mocked timer to 07:00:00Z (5 hours from 02:00).
  t.mock.timers.tick(5 * 60 * 60_000);
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(digests.length, 1);
  assert.deepEqual(
    digests[0]!.map((item) => item.taskId),
    ["t1", "t2"],
  );
  assert.equal(gate.pending().length, 0);
  assert.equal(gate.sentToday(), 1);
  assert.match(formatScheduledDigestBody(digests[0]!), /2 task updates/u);
});

test("quiet-hours deferral queue caps at 50 newest items and stop() cancels pending timer", async (t) => {
  const startMs = Date.parse("2026-10-27T23:00:00Z");
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: startMs });
  const digests: Array<readonly DeferredScheduledNotification[]> = [];
  const gate = createScheduledNotificationGate({
    getPolicy: () => ({
      quietHours: { enabled: true, start: "22:00", end: "07:00" },
      dailyNotificationLimit: 10,
    }),
    timeZone: () => "UTC",
    onDigest: (items) => {
      digests.push(items);
    },
  });

  for (let i = 1; i <= 55; i += 1) {
    const decision = await gate.submit({
      taskId: `task-${i}`,
      taskName: `Task ${i}`,
      body: `Update ${i}`,
    });
    assert.equal(decision.kind, "defer");
  }
  const queued = gate.pending();
  assert.equal(queued.length, MAX_DEFERRED_SCHEDULED_NOTIFICATIONS);
  assert.equal(queued[0]!.taskId, "task-6");
  assert.equal(queued[queued.length - 1]!.taskId, "task-55");

  gate.stop();
  t.mock.timers.tick(9 * 60 * 60_000);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(digests.length, 0, "stop() must prevent timer-driven morning digest");
});

test("daily notification cap suppresses beyond limit, resets on local day rollover, and 0 is unlimited", async () => {
  let now = Date.parse("2026-10-27T10:00:00Z");
  let policy: ScheduledNotificationPolicy = {
    quietHours: { enabled: false, start: "22:00", end: "07:00" },
    dailyNotificationLimit: 3,
  };
  const gate = createScheduledNotificationGate({
    getPolicy: () => policy,
    timeZone: () => "America/New_York",
    now: () => now,
    onDigest: () => undefined,
  });

  for (let i = 0; i < 3; i += 1) {
    assert.deepEqual(await gate.submit({ taskId: `t-${i}`, taskName: "Check", body: "Ready" }), {
      kind: "now",
    });
  }
  assert.equal(gate.sentToday(), 3);
  assert.deepEqual(await gate.submit({ taskId: "t-4", taskName: "Check", body: "Ready" }), {
    kind: "suppress",
    reason: "daily_limit",
  });
  assert.equal(gate.sentToday(), 3);

  // 2026-10-28 03:30 UTC is still 2026-10-27 23:30 EDT in America/New_York -> still suppressed!
  now = Date.parse("2026-10-28T03:30:00Z");
  assert.deepEqual(await gate.submit({ taskId: "t-5", taskName: "Check", body: "Late EDT" }), {
    kind: "suppress",
    reason: "daily_limit",
  });

  // 2026-10-28 04:01 UTC is 2026-10-28 00:01 EDT -> new local day resets count!
  now = Date.parse("2026-10-28T04:01:00Z");
  assert.equal(gate.sentToday(), 0);
  assert.deepEqual(await gate.submit({ taskId: "t-6", taskName: "Check", body: "New day" }), {
    kind: "now",
  });
  assert.equal(gate.sentToday(), 1);

  // Setting dailyNotificationLimit = 0 disables the cap completely (unlimited).
  policy = { ...policy, dailyNotificationLimit: 0 };
  for (let i = 0; i < 60; i += 1) {
    assert.deepEqual(await gate.submit({ taskId: `u-${i}`, taskName: "Unlimited", body: "Go" }), {
      kind: "now",
    });
  }
  gate.stop();
});

test("onDigest failure is routed to onError without throwing out of flushIfDue", async () => {
  let now = Date.parse("2026-10-27T23:00:00Z");
  const reported: unknown[] = [];
  const gate = createScheduledNotificationGate({
    getPolicy: () => ({
      quietHours: { enabled: true, start: "22:00", end: "07:00" },
    }),
    timeZone: () => "UTC",
    now: () => now,
    onDigest: async () => {
      throw new Error("digest display failure");
    },
    onError: (error) => {
      reported.push(error);
    },
  });
  await gate.submit({ taskId: "t1", taskName: "Monitor", body: "Done" });
  now = Date.parse("2026-10-28T07:05:00Z");
  const flushed = await gate.flushIfDue();
  assert.equal(flushed.length, 1);
  assert.equal(reported.length, 1);
  assert.equal(gate.pending().length, 0);
  gate.stop();
});

// ---------------------------------------------------------------------------
// 2. Scheduled Settings Core: quietHours & dailyNotificationLimit validation
// ---------------------------------------------------------------------------

test("scheduledSettingsPatch validates quietHours and dailyNotificationLimit while staying sparse when unset", () => {
  assert.deepEqual(
    scheduledSettingsPatch({ enabled: true }, (tz) => tz),
    {
      scheduledTasksEnabled: true,
    },
  );
  assert.deepEqual(
    scheduledSettingsPatch(
      {
        quietHours: { enabled: true, start: "22:00", end: "07:30" },
        dailyNotificationLimit: 0,
      },
      (tz) => tz,
    ),
    {
      scheduledQuietHours: { enabled: true, start: "22:00", end: "07:30" },
      scheduledDailyNotificationLimit: 0,
    },
  );
  assert.deepEqual(
    scheduledSettingsPatch({ dailyNotificationLimit: 50 }, (tz) => tz),
    { scheduledDailyNotificationLimit: 50 },
  );

  // Invalid quietHours shapes / times are rejected.
  assert.throws(() =>
    scheduledSettingsPatch(
      { quietHours: { enabled: true, start: "24:00", end: "07:00" } },
      (tz) => tz,
    ),
  );
  assert.throws(() =>
    scheduledSettingsPatch(
      { quietHours: { enabled: true, start: "9:00", end: "07:00" } },
      (tz) => tz,
    ),
  );
  assert.throws(() =>
    scheduledSettingsPatch(
      { quietHours: { enabled: true, start: "22:00", end: "07:00", extra: 1 } },
      (tz) => tz,
    ),
  );

  // Invalid dailyNotificationLimit bounds / types are rejected.
  assert.throws(() => scheduledSettingsPatch({ dailyNotificationLimit: -1 }, (tz) => tz));
  assert.throws(() => scheduledSettingsPatch({ dailyNotificationLimit: 51 }, (tz) => tz));
  assert.throws(() => scheduledSettingsPatch({ dailyNotificationLimit: 1.5 }, (tz) => tz));
  assert.throws(() => scheduledSettingsPatch({ dailyNotificationLimit: "10" }, (tz) => tz));
});

// ---------------------------------------------------------------------------
// 3. Schedule Store Core: runAt, expiresAt, sub-minute watches, precheck, bindings & projection
// ---------------------------------------------------------------------------

test("schedule store validates runAt, expiresAt, sub-minute codemode watches, precheck, and strips bindings in renderer projection", async () => {
  let now = Date.parse("2026-10-27T10:00:00Z");
  const tasks = new MemoryPersistence<unknown[]>([]);
  const runs = new MemoryPersistence<unknown[]>([]);
  const store = createScheduleStore(tasks, runs, () => now);

  // One-shot runAt task has empty cron and nextRunAt === runAt.
  const oneShot = await store.save({
    name: "Remind me",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Check deploy status.",
    runAt: now + 3_600_000,
    expiresAt: now + 7_200_000,
  });
  assert.equal(oneShot.cron, "");
  assert.equal(oneShot.runAt, now + 3_600_000);
  assert.equal(oneShot.expiresAt, now + 7_200_000);
  assert.equal(oneShot.nextRunAt, now + 3_600_000);

  // Rejects runAt in the past, beyond 1-year horizon, mutually exclusive with trigger, and expiresAt < runAt.
  await assert.rejects(
    store.save({
      name: "Past",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Late.",
      runAt: now - 1_000,
    }),
    /future/iu,
  );
  await assert.rejects(
    store.save({
      name: "Too far",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Far.",
      runAt: now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs + 1,
    }),
    /one year/iu,
  );
  await assert.rejects(
    store.save({
      name: "Conflict",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Conflict.",
      runAt: now + 60_000,
      trigger: {
        kind: "watch",
        source: { type: "url", url: "https://example.com" },
        everyMinutes: 15,
      },
    }),
    /both a trigger and a one-shot/iu,
  );
  await assert.rejects(
    store.save({
      name: "Bad expiry",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Bad.",
      runAt: now + 120_000,
      expiresAt: now + 60_000,
    }),
    /at or after/iu,
  );

  // Preserves an already-completed disabled task even after runAt is in the past, but refuses re-enabling it.
  await store.updateRuntime(oneShot.id, {
    enabled: false,
    completedAt: now + 3_600_500,
    nextRunAt: undefined,
  });
  now += 10_000_000;
  const renamedCompleted = await store.save({
    id: oneShot.id,
    name: "Remind me (done)",
    enabled: false,
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Check deploy status.",
  });
  assert.equal(renamedCompleted.completedAt, oneShot.runAt! + 500);
  await assert.rejects(store.setEnabled(oneShot.id, true), /expired|future/iu);

  // Sub-minute codemode watch requires expiresAt.
  await assert.rejects(
    store.save({
      name: "Fast watch",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Notify.",
      trigger: {
        kind: "watch",
        source: { type: "codemode", code: "return { wakePrompt: 'hi' };" },
        everyMinutes: 1,
        everySeconds: 30,
      },
    }),
    /expiresAt/iu,
  );
  const fastWatch = await store.save({
    name: "Fast watch",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Notify.",
    expiresAt: now + 3_600_000,
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "return { wakePrompt: 'hi' };" },
      everyMinutes: 1,
      everySeconds: 30,
    },
    codemodeBinding: {
      digest: "a".repeat(64),
      approvedTools: ["web_fetch"],
      approvedAt: now,
    },
  });
  assert.equal(fastWatch.codemodeBinding?.digest, "a".repeat(64));
  const projectedWatch = projectScheduledTaskForRenderer(fastWatch);
  assert.equal("codemodeBinding" in projectedWatch, false);
  assert.equal(projectedWatch.expiresAt, now + 3_600_000);

  // Precheck valid on LLM cron task, rejected on trigger and script tasks, cleared with null, and precheckBinding stripped in projection.
  await assert.rejects(
    store.save({
      name: "Bad precheck on trigger",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Notify.",
      trigger: {
        kind: "watch",
        source: { type: "url", url: "https://example.com" },
        everyMinutes: 15,
      },
      precheck: { code: "return {};" },
    }),
    /trigger task cannot use a codemode pre-check/iu,
  );
  const withPrecheck = await store.save({
    name: "Guarded cron",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Summarize alerts.",
    precheck: { code: "return { wakePrompt: 'alert' };", args: { min: 1 } },
    precheckBinding: {
      digest: "b".repeat(64),
      approvedTools: ["mcp:alerts"],
      approvedAt: now,
    },
  });
  assert.deepEqual(withPrecheck.precheck, {
    code: "return { wakePrompt: 'alert' };",
    args: { min: 1 },
  });
  assert.equal(withPrecheck.precheckBinding?.digest, "b".repeat(64));
  const projectedCron = projectScheduledTaskForRenderer(withPrecheck);
  assert.equal("precheckBinding" in projectedCron, false);
  assert.deepEqual(projectedCron.precheck, withPrecheck.precheck);

  const cleared = await store.save({
    id: withPrecheck.id,
    name: withPrecheck.name,
    mode: "llm",
    cron: withPrecheck.cron,
    timezone: withPrecheck.timezone,
    prompt: withPrecheck.prompt,
    precheck: null,
  });
  assert.equal(cleared.precheck, undefined);
  assert.equal(cleared.precheckBinding, undefined);
});

// ---------------------------------------------------------------------------
// 4. Schedule Service Core: computeNextRun, long-horizon one-shot re-arming,
//    expiresAt, completeTask, and auto-pause exclusion
// ---------------------------------------------------------------------------

test("computeNextRun handles trigger, expiresAt, runAt, and cron past expiresAt", () => {
  const base = Date.parse("2026-10-27T08:00:00Z");
  assert.equal(
    computeNextRun(
      {
        cron: "",
        timezone: "UTC",
        trigger: {
          kind: "watch",
          source: { type: "url", url: "https://example.com" },
          everyMinutes: 15,
        },
      },
      base,
    ),
    undefined,
  );
  assert.equal(
    computeNextRun({ cron: "0 9 * * *", timezone: "UTC", expiresAt: base }, base),
    undefined,
  );
  assert.equal(
    computeNextRun({ cron: "", timezone: "UTC", runAt: base + 60_000 }, base),
    base + 60_000,
  );
  assert.equal(computeNextRun({ cron: "", timezone: "UTC", runAt: base }, base), undefined);
  // Next cron is 09:00Z; if expiresAt is 08:30Z -> undefined; if 09:00Z -> 09:00Z.
  assert.equal(
    computeNextRun({ cron: "0 9 * * *", timezone: "UTC", expiresAt: base + 30 * 60_000 }, base),
    undefined,
  );
  assert.equal(
    computeNextRun({ cron: "0 9 * * *", timezone: "UTC", expiresAt: base + 60 * 60_000 }, base),
    Date.parse("2026-10-27T09:00:00Z"),
  );
});

test("one-shot runAt task re-arms bounded timers across >24.85 days, fires once, and marks completedAt", async (t) => {
  const startMs = Date.parse("2026-10-27T10:00:00Z");
  const fortyDaysMs = 40 * 24 * 60 * 60_000;
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: startMs });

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
        return store.recordRun({
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "success",
          output: "done",
        });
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

  await service.start();
  const task = await service.save({
    name: "40-day reminder",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Follow up on renewal.",
    runAt: startMs + fortyDaysMs,
  });
  assert.equal(task.nextRunAt, startMs + fortyDaysMs);

  // First hop (24.85 days) should NOT fire yet — only re-arm for the remaining ~15.15 days.
  t.mock.timers.tick(2_147_483_647);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(ran, []);

  // Second hop completes the 40-day wait and fires once.
  t.mock.timers.tick(fortyDaysMs - 2_147_483_647);
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(ran, [task.id]);
  const completed = await store.get(task.id);
  assert.equal(completed?.enabled, false);
  assert.equal(completed?.nextRunAt, undefined);
  assert.equal(completed?.completedAt, startMs + fortyDaysMs);
});

test("one-shot runAt with expiresAt === runAt still executes and sub-minute codemode watches cap expiresAt at 24h", async (t) => {
  const startMs = Date.parse("2026-10-27T10:00:00Z");
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: startMs });

  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  await assert.rejects(
    store.save({
      name: "Too long sub-minute",
      mode: "llm",
      cron: "",
      timezone: "UTC",
      prompt: "Check.",
      expiresAt: startMs + 25 * 60 * 60_000,
      trigger: {
        kind: "watch",
        everyMinutes: 1,
        everySeconds: 30,
        source: { type: "codemode", code: "return null;" },
      },
    }),
    /24 hours/iu,
  );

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
          output: "done",
        });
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

  await service.start();
  const fireAt = startMs + 60_000;
  const task = await service.save({
    name: "Exact boundary reminder",
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Ping.",
    runAt: fireAt,
    expiresAt: fireAt,
  });

  t.mock.timers.tick(60_000);
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(ran, [task.id]);
});

test("expired task records skipped (expired), cron finishing past expiresAt completes, and completeTask disables task", async (t) => {
  const jan5At859 = Date.UTC(2026, 0, 5, 8, 59);
  const jan5At900 = Date.UTC(2026, 0, 5, 9, 0);
  t.mock.timers.enable({ apis: ["Date"], now: jan5At859 });

  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const broadcasts: Array<Record<string, unknown>> = [];
  const ranIds: string[] = [];
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        ranIds.push(task.id);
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
    broadcast: (payload) => broadcasts.push(payload),
    warn: () => undefined,
    error: () => undefined,
  });
  t.after(() => service.stop());

  // Task A: fires after expiresAt -> skipped (expired) + completedAt + disabled.
  const expiredTask = await store.save({
    name: "Expiring brief",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Check.",
    expiresAt: jan5At900 + 10_000,
  });
  // Task B: fires before expiresAt, next cron is tomorrow > expiresAt -> runs once then disables + completedAt.
  const finalRunTask = await store.save({
    name: "Last valid brief",
    mode: "llm",
    cron: "30 59 8 * * *",
    timezone: "UTC",
    prompt: "Check.",
    expiresAt: jan5At900 + 60_000,
  });
  // Task C: stopped via completeTask (codemode { done: true }).
  const selfStopping = await store.save({
    name: "PR watcher",
    mode: "llm",
    cron: "0 10 * * *",
    timezone: "UTC",
    prompt: "Watch PR.",
  });

  await service.start();
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };

  // Reconcile Task B at 08:59:30 (valid final run).
  t.mock.timers.setTime(jan5At859 + 30_000);
  service.resume();
  await settle();
  assert.deepEqual(ranIds, [finalRunTask.id]);
  const updatedB = await store.get(finalRunTask.id);
  assert.equal(updatedB?.enabled, false);
  assert.equal(updatedB?.nextRunAt, undefined);
  assert.equal(updatedB?.completedAt, jan5At859 + 30_000);

  // Reconcile Task A at 09:00:30 (past its 09:00:10 expiresAt).
  t.mock.timers.setTime(jan5At900 + 30_000);
  service.resume();
  await settle();
  assert.deepEqual(ranIds, [finalRunTask.id], "expired task must not execute");
  const updatedA = await store.get(expiredTask.id);
  assert.equal(updatedA?.enabled, false);
  assert.equal(updatedA?.nextRunAt, undefined);
  assert.equal(updatedA?.completedAt, jan5At900 + 30_000);
  const [runA] = await store.runs(expiredTask.id);
  assert.equal(runA?.result, "skipped");
  assert.equal(runA?.reason, "expired");

  // completeTask disables Task C and broadcasts completion.
  await service.completeTask(selfStopping.id, "PR merged");
  const updatedC = await store.get(selfStopping.id);
  assert.equal(updatedC?.enabled, false);
  assert.equal(updatedC?.nextRunAt, undefined);
  assert.equal(updatedC?.completedAt, jan5At900 + 30_000);
  assert.ok(
    broadcasts.some(
      (payload) =>
        payload.taskId === selfStopping.id &&
        payload.completed === true &&
        payload.reason === "PR merged",
    ),
  );
});

test("precheck_silent and silent runs never trigger 3-failure auto-pause", async (t) => {
  const jan5At859 = Date.UTC(2026, 0, 5, 8, 59);
  t.mock.timers.enable({ apis: ["Date"], now: jan5At859 });

  const outcomes: Array<Pick<ScheduledRun, "result" | "reason" | "error">> = [
    { result: "error", error: "fail 1" },
    { result: "error", error: "fail 2" },
    { result: "skipped", reason: "precheck_silent" },
    { result: "silent" },
    { result: "error", error: "fail 3 after silent" },
    { result: "error", error: "fail 4 after silent" },
  ];
  let index = 0;
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
  );
  const service = createScheduleServiceCore({
    store,
    execution: {
      run: async (task) => {
        const next = outcomes[index++]!;
        return store.recordRun({
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: next.result,
          ...(next.reason ? { reason: next.reason } : {}),
          ...(next.error ? { error: next.error } : {}),
          output: "",
        });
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

  const task = await store.save({
    name: "Prechecked cron",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    prompt: "Report.",
    precheck: { code: "return {};" },
  });
  await service.start();

  for (let i = 0; i < outcomes.length; i += 1) {
    const due = (await store.get(task.id))!.nextRunAt!;
    t.mock.timers.setTime(due);
    service.resume();
    for (let step = 0; step < 20; step += 1) {
      if (!service.isRunning(task.id) && (await store.get(task.id))?.nextRunAt !== due) break;
      await new Promise((resolve) => setImmediate(resolve));
    }
  }

  assert.equal(
    index,
    outcomes.length,
    "all precheck_silent, silent, and error outcomes must execute",
  );
  assert.equal((await store.runs(task.id)).length, outcomes.length);
  assert.equal(
    (await store.get(task.id))?.enabled,
    true,
    "silent and precheck_silent runs must not cause 3-failure auto-pause",
  );
});
