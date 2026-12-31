import assert from "node:assert/strict";
import test from "node:test";
import { AidenRemoteScheduleService } from "./aiden-remote-schedules.js";
import { createScheduleStore } from "./schedule-store.js";
import {
  createScheduledTaskApplicationService,
  scheduledTaskRevision,
} from "./scheduled-task-application-service.js";
import { scheduledSettingsPatch } from "./scheduled-settings-core.js";
import type { ScheduledRun, ScheduledTask, ScheduledTaskInput } from "./types.js";
import { MemoryPersistence } from "./task-persistence-test-support.js";

function fixture() {
  let clock = 100;
  let runStarts = 0;
  const tasks = new Map<string, ScheduledTask>();
  const histories = new Map<string, ScheduledRun[]>();
  let settingsValue = {
    revision: "rev_settings",
    value: {
      enabled: true,
      defaultMode: "llm" as const,
      defaultPermission: "read-only" as const,
      defaultMcpEnabled: false,
      defaultNotify: true,
      defaultTimezone: "UTC",
      keepAwakeWhileWorking: false,
      chatCheckBacks: true,
    },
  };
  const application = {
    list: async () => [...tasks.values()],
    get: async (id: string) => {
      const task = tasks.get(id);
      if (!task) throw new Error(`Scheduled task ${id} not found.`);
      return task;
    },
    save: async (input: ScheduledTaskInput, options: { expectedRevision?: string } = {}) => {
      const existing = input.id ? tasks.get(input.id) : undefined;
      if (
        options.expectedRevision &&
        (!existing || options.expectedRevision !== scheduledTaskRevision(existing))
      ) {
        throw new Error("This automation changed.");
      }
      const updatedAt = ++clock;
      const task: ScheduledTask = {
        id: existing?.id ?? `task-${tasks.size + 1}`,
        name: input.name,
        enabled: true,
        mode: input.mode,
        cron: input.cron,
        timezone: input.timezone ?? "UTC",
        workspaceId: input.workspaceId,
        providerId: input.providerId,
        model: input.model,
        prompt: input.prompt,
        script: input.script,
        permission: input.permission ?? "read-only",
        mcpServerIds: input.mcpServerIds,
        notify: input.notify ?? true,
        providerFingerprint: "private-provider-fingerprint",
        chatId: "private-chat",
        mcpServerBindings: [{ id: "mcp-1", fingerprint: "private-mcp-fingerprint" }],
        createdAt: existing?.createdAt ?? updatedAt,
        updatedAt,
      };
      tasks.set(task.id, task);
      return task;
    },
    remove: async (id: string) => {
      tasks.delete(id);
    },
    pause: async (id: string) => {
      const next = { ...tasks.get(id)!, enabled: false, updatedAt: ++clock };
      tasks.set(id, next);
      return next;
    },
    resume: async (id: string) => {
      const next = { ...tasks.get(id)!, enabled: true, updatedAt: ++clock };
      tasks.set(id, next);
      return next;
    },
    runNow: async (id: string, runId?: string, revision?: string) => {
      const task = tasks.get(id);
      if (!task || revision !== scheduledTaskRevision(task)) {
        throw new Error("This automation changed.");
      }
      runStarts += 1;
      const run: ScheduledRun = {
        id: runId ?? "run-local",
        taskId: id,
        startedAt: 1,
        finishedAt: 2,
        result: "success",
        output: "read /Users/private/project and token_secretvalue123456",
        routineTiming: { scheduledFor: 0, timezone: "Pacific/Auckland" },
      };
      histories.set(id, [run]);
      return undefined;
    },
    runs: async (id: string) => histories.get(id) ?? [],
    preview: (_cron: string, _timezone: string, count = 3) =>
      Array.from({ length: count }, (_, index) => 1_000 + index),
    scripts: async () => ["safe.sh"],
    prepareScript: async (script: string) => ({
      selection: "prepared-script",
      label: `${script} · Workspace .aiden/scripts`,
    }),
    existingScriptSelection: (_task: ScheduledTask) => ({
      selection: "existing-script",
      label: "Existing",
    }),
    mcpServers: async () => [{ id: "mcp-1", name: "GitHub" }],
    settings: async () => settingsValue,
    updateSettings: async (_revision: string, patch: Record<string, unknown>) => {
      settingsValue = {
        ...settingsValue,
        revision: "rev_settings_2",
        value: { ...settingsValue.value, ...patch },
      } as typeof settingsValue;
      return settingsValue;
    },
    isRunning: () => false,
  };
  const service = new AidenRemoteScheduleService({
    application,
    models: {
      resolve: async () => ({
        providerId: "provider-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
  });
  return { service, tasks, histories, application, runStarts: () => runStarts };
}

const llmMutation = {
  name: "Morning review",
  schedule: "0 8 * * *",
  timezone: "UTC",
  mode: "llm",
  permission: "read-only",
  prompt: "Summarize the workspace",
  confirmedForeground: true,
};

test("scheduled-task projections omit runtime authority and script selections are opaque and device bound", async () => {
  const value = fixture();
  const created = await value.service.create("device-1", "create-key-123456", llmMutation);
  const serialized = JSON.stringify(created);
  assert.doesNotMatch(serialized, /fingerprint|private-chat|\/Users\//u);
  assert.equal(created.providerId, "provider-1");
  assert.equal(created.prompt, "Summarize the workspace");

  const inventory = await value.service.scripts("device-1", "workspace-1");
  assert.match(inventory.scripts[0]!.id, /^script_[A-Za-z0-9_-]{43}$/u);
  await assert.rejects(
    value.service.create("device-2", "script-key-123456", {
      name: "Script",
      schedule: "0 9 * * *",
      timezone: "UTC",
      mode: "script",
      permission: "full",
      scriptId: inventory.scripts[0]!.id,
      workspaceId: "workspace-1",
      confirmedForeground: true,
    }),
    /another device/u,
  );
  const script = await value.service.create("device-1", "script-key-654321", {
    name: "Script",
    schedule: "0 9 * * *",
    timezone: "UTC",
    mode: "script",
    permission: "full",
    scriptId: inventory.scripts[0]!.id,
    workspaceId: "workspace-1",
    confirmedForeground: true,
  });
  assert.ok(script.scriptId);
  assert.doesNotMatch(JSON.stringify(script), /safe\.sh|\/Users\//u);
  assert.deepEqual(await value.service.mcpServers(), {
    servers: [{ id: "mcp-1", name: "GitHub" }],
  });
});

test("remote script inventory isolates invalid or failing entries instead of failing the whole list", async () => {
  const value = fixture();
  value.application.scripts = async () => ["good.sh", " padded.sh", ".hidden.sh", "broken.sh"];
  value.application.prepareScript = async (script: string) => {
    if (script === "broken.sh") throw new Error("missing");
    return { selection: `sel-${script}`, label: `${script} · Global .aiden/scripts` };
  };
  const inventory = await value.service.scripts("device-1", "workspace-1");
  assert.equal(inventory.scripts.length, 1);
  assert.equal(inventory.scripts[0]?.name, "good.sh · Global .aiden/scripts");
});

test("scheduled task run retries reuse one accepted run and history is bounded and redacted", async () => {
  const value = fixture();
  const created = await value.service.create("device-1", "create-key-123456", llmMutation);
  await assert.rejects(
    value.service.run("device-1", created.id, "revision:stale", "stale-run-key-1234"),
    /changed/u,
  );
  assert.equal(value.runStarts(), 0);
  const first = await value.service.run(
    "device-1",
    created.id,
    created.revision,
    "run-key-12345678",
  );
  const replay = await value.service.run(
    "device-1",
    created.id,
    created.revision,
    "run-key-12345678",
  );
  assert.deepEqual(replay, first);
  assert.equal(value.runStarts(), 1);
  const updated = await value.service.update("device-1", created.id, created.revision, {
    ...llmMutation,
    name: "Updated morning review",
  });
  await assert.rejects(
    value.service.run("device-1", created.id, updated.revision, "run-key-12345678"),
    (error: unknown) =>
      (error as { code?: string; status?: number }).code === "idempotency_conflict" &&
      (error as { status?: number }).status === 409,
  );
  assert.equal(value.runStarts(), 1);
  const history = await value.service.runs(created.id);
  assert.equal(history.runs[0]?.id, first.runId);
  assert.match(history.runs[0]?.summary ?? "", /\[local path\]/u);
  assert.doesNotMatch(history.runs[0]?.summary ?? "", /secretvalue|\/Users\//u);
  assert.equal(
    "routineTiming" in history.runs[0]!,
    false,
    "private occurrence metadata does not expand the legacy run DTO",
  );
});

test("accepted execution remains scheduler-owned after the remote caller disconnects", async () => {
  const value = fixture();
  const created = await value.service.create("device-1", "create-key-123456", llmMutation);
  let finish!: () => void;
  const completion = new Promise<void>((resolve) => {
    finish = resolve;
  });
  value.application.runNow = async (id: string, runId?: string) => {
    void completion.then(() => {
      value.histories.set(id, [
        {
          id: runId ?? "run-local",
          taskId: id,
          startedAt: 1,
          finishedAt: 2,
          result: "success",
          output: "completed without the caller",
        },
      ]);
    });
    return undefined;
  };

  const accepted = await value.service.run(
    "device-1",
    created.id,
    created.revision,
    "disconnect-key-1234",
  );
  assert.deepEqual((await value.service.runs(created.id)).runs, []);
  finish();
  await completion;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal((await value.service.runs(created.id)).runs[0]?.id, accepted.runId);
});

test("scheduled notifications aggregate completed runs across tasks since a cursor", async () => {
  const value = fixture();
  const first = await value.service.create("device-1", "create-key-123456", llmMutation);
  const second = await value.service.create("device-1", "create-key-654321", {
    ...llmMutation,
    name: "Evening sweep",
  });
  await value.service.run("device-1", first.id, first.revision, "run-key-12345678");
  await value.service.run("device-1", second.id, second.revision, "run-key-87654321");

  const all = await value.service.notifications();
  assert.equal(all.notifications.length, 2);
  assert.equal(typeof all.now, "number");
  assert.deepEqual(all.notifications.map((item) => item.taskName).sort(), [
    "Evening sweep",
    "Morning review",
  ]);
  assert.ok(all.notifications.every((item) => item.status === "succeeded" && item.notify === true));
  assert.ok(
    all.notifications.every((item) => !("routineTiming" in item)),
    "legacy notifications retain their negotiated shape",
  );

  // Inclusive cursor: runs exactly at the boundary are re-delivered (clients
  // dedupe by run id) so same-millisecond siblings can never be skipped.
  const boundary = await value.service.notifications(2);
  assert.equal(boundary.notifications.length, 2);

  const filtered = await value.service.notifications(3);
  assert.equal(filtered.notifications.length, 0);

  const future = await value.service.notifications(1);
  assert.equal(future.notifications.length, 2);

  const serialized = JSON.stringify(all);
  assert.doesNotMatch(serialized, /fingerprint|private-chat/u);
  assert.match(serialized, /\[local path\]/u);
});

test("scheduled task mutations require foreground confirmation and stale edits fail explicitly", async () => {
  const value = fixture();
  await assert.rejects(
    value.service.create("device-1", "create-key-123456", {
      ...llmMutation,
      confirmedForeground: false,
    }),
    /foreground review/u,
  );
  const created = await value.service.create("device-1", "create-key-654321", llmMutation);
  await assert.rejects(
    value.service.update("device-1", created.id, "rev_stale", llmMutation),
    /changed/u,
  );
  await assert.rejects(
    value.service.updateSettings("rev_settings", {
      confirmedForeground: true,
      defaultMode: "garbage",
    }),
    /settings are invalid/u,
  );
});

test("a phone edit keeps the chat a task posts into, and the phone never sees which chat it is", async () => {
  const store = createScheduleStore(
    new MemoryPersistence<unknown[]>([]),
    new MemoryPersistence<unknown[]>([]),
    () => 1_800_000_000_000,
  );
  const seeded = await store.save({
    name: "Morning review",
    mode: "llm",
    cron: "0 8 * * *",
    timezone: "UTC",
    workspaceId: "workspace-1",
    prompt: "Summarize the workspace",
    originChatId: "chat-private-1",
  });
  const base = fixture().application;
  const service = new AidenRemoteScheduleService({
    application: {
      ...base,
      list: () => store.list(),
      get: async (id: string) => (await store.list()).find((task) => task.id === id)!,
      save: async (input: ScheduledTaskInput, options: { expectedRevision?: string } = {}) => {
        const existing = (await store.list()).find((task) => task.id === input.id);
        if (
          options.expectedRevision &&
          (!existing || options.expectedRevision !== scheduledTaskRevision(existing))
        ) {
          throw new Error("This automation changed.");
        }
        return store.save(input);
      },
    },
    models: {
      resolve: async () => ({
        providerId: "provider-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
  });

  const projected = await service.get("device-1", seeded.id);
  const edited = await service.update("device-1", seeded.id, projected.revision, {
    ...llmMutation,
    name: "Evening review",
    schedule: "0 18 * * *",
    workspaceId: "workspace-1",
  });
  assert.equal(edited.name, "Evening review");
  assert.doesNotMatch(JSON.stringify(edited), /chat-private-1|originChatId/u);
  const stored = (await store.list()).find((task) => task.id === seeded.id);
  assert.equal(stored?.originChatId, "chat-private-1");
  assert.equal(stored?.cron, "0 18 * * *");

  await assert.rejects(
    service.update("device-1", seeded.id, edited.revision, {
      ...llmMutation,
      workspaceId: "workspace-1",
      originChatId: "chat-2",
    }),
    "a phone cannot name the chat",
  );
  await assert.rejects(
    service.update("device-1", seeded.id, edited.revision, {
      ...llmMutation,
      workspaceId: "workspace-1",
      schedule: "*/5 * * * *",
    }),
    /15 minutes/u,
    "a phone cannot speed a chat task past the floor",
  );
  assert.equal(
    (await store.list()).find((task) => task.id === seeded.id)?.originChatId,
    "chat-private-1",
  );
});

test("phones read and write only the scheduled-task settings the Remote contract names", async () => {
  const value = fixture();
  const expected = {
    enabled: true,
    defaultMode: "llm",
    defaultPermission: "read-only",
    defaultMcpEnabled: false,
    defaultNotify: true,
    defaultTimezone: "UTC",
  };
  // The desktop-only switches stay off the wire, whose schema allows no other keys.
  const { revision, ...read } = await value.service.settings();
  assert.deepEqual(read, expected);
  const { revision: next, ...saved } = await value.service.updateSettings(revision, {
    confirmedForeground: true,
    defaultNotify: false,
  });
  assert.deepEqual(saved, { ...expected, defaultNotify: false });
  assert.notEqual(next, revision);
  await assert.rejects(
    value.service.updateSettings(next, { confirmedForeground: true, chatCheckBacks: false }),
    /foreground confirmation/u,
  );
});

test("phones never see or change the desktop-only keep-awake setting", async () => {
  const value = fixture();
  const read = await value.service.settings();
  assert.equal("keepAwakeWhileWorking" in read, false);
  assert.deepEqual(Object.keys(read).sort(), [
    "defaultMcpEnabled",
    "defaultMode",
    "defaultNotify",
    "defaultPermission",
    "defaultTimezone",
    "enabled",
    "revision",
  ]);
  await assert.rejects(
    value.service.updateSettings(read.revision, {
      confirmedForeground: true,
      keepAwakeWhileWorking: true,
    }),
    /foreground confirmation/u,
  );
  const saved = await value.service.updateSettings(read.revision, {
    confirmedForeground: true,
    defaultNotify: false,
  });
  assert.equal(saved.defaultNotify, false);
  assert.equal("keepAwakeWhileWorking" in saved, false);
  assert.equal(
    (await value.application.settings()).value.keepAwakeWhileWorking,
    false,
    "the desktop's choice is untouched",
  );
});

test("a run skipped because its chat was busy or over its hourly share never notifies a phone", async () => {
  const value = fixture();
  const created = await value.service.create("device-1", "create-key-123456", llmMutation);
  value.histories.set(created.id, [
    {
      id: "run-busy",
      taskId: created.id,
      startedAt: 10,
      finishedAt: 11,
      result: "skipped",
      reason: "chat_busy",
      output: "Skipped: the chat stayed busy for 10 minutes.",
    },
    {
      id: "run-budget",
      taskId: created.id,
      startedAt: 12,
      finishedAt: 13,
      result: "skipped",
      reason: "chat_budget",
      output: "Skipped: this chat already ran 6 scheduled tasks in the last hour.",
    },
    {
      id: "run-ok",
      taskId: created.id,
      startedAt: 14,
      finishedAt: 15,
      result: "success",
      output: "All green.",
    },
  ]);
  const feed = await value.service.notifications();
  assert.deepEqual(
    feed.notifications.map((item) => item.id),
    ["run-ok"],
  );
});

test("a desktop-only toggle doesn't make a phone's settings edit fail as changed", async () => {
  let stored: Record<string, unknown> = {};
  const application = createScheduledTaskApplicationService({
    store: {
      list: async () => [],
      get: async () => undefined,
      runs: async () => [],
      clearOriginChat: async () => undefined,
    },
    service: {
      save: async () => {
        throw new Error("unused");
      },
      remove: async () => undefined,
      pause: async () => {
        throw new Error("unused");
      },
      resume: async () => {
        throw new Error("unused");
      },
      runNow: async () => undefined,
      setGlobalEnabled: async () => undefined,
      isRunning: () => false,
    },
    getSettings: async () => stored,
    setSettings: async (patch: Record<string, unknown>) => (stored = { ...stored, ...patch }),
    getWorkspace: async () => undefined,
    listMcpServers: async () => [],
    validateMcpSelection: () => undefined,
    listScripts: async () => [],
    nextRuns: () => [],
    systemTimezone: () => "UTC",
    validateTimezone: (zone: string) => zone,
    settingsPatch: (input: Record<string, unknown>) =>
      scheduledSettingsPatch(input, (zone) => zone),
    notifyChanged: () => undefined,
  } as unknown as Parameters<typeof createScheduledTaskApplicationService>[0]);
  const service = new AidenRemoteScheduleService({
    application,
    models: {
      resolve: async () => ({
        providerId: "provider-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
  });
  const phone = await service.settings();
  const desktop = await application.settings();
  // The person turns keep-awake off on the desktop while the phone's form is open.
  await application.updateSettings(desktop.revision, { keepAwakeWhileWorking: false });
  const saved = await service.updateSettings(phone.revision, {
    confirmedForeground: true,
    defaultNotify: false,
  });
  assert.equal(saved.defaultNotify, false);
  assert.equal(
    (await application.settings()).value.keepAwakeWhileWorking,
    false,
    "the desktop's choice is kept",
  );
  // A change the phone can see still conflicts.
  await assert.rejects(
    service.updateSettings(phone.revision, { confirmedForeground: true, defaultNotify: true }),
    /changed/u,
  );
  // And the desktop's revision still covers its own switches.
  const before = await application.settings();
  await service.updateSettings(saved.revision, { confirmedForeground: true, defaultNotify: true });
  await assert.rejects(
    application.updateSettings(before.revision, { keepAwakeWhileWorking: true }),
    /changed/u,
  );
});

test("phones never see a task that runs when something changes, its runs, or a way to change or run it", async () => {
  const value = fixture();
  const visible = await value.service.create("device-1", "create-key-123456", llmMutation);
  const watched = await value.service.create("device-1", "create-key-654321", {
    ...llmMutation,
    name: "Status page",
  });
  // The desktop turns the second task into a watch: no cron, a trigger instead.
  value.tasks.set(watched.id, {
    ...value.tasks.get(watched.id)!,
    cron: "",
    trigger: {
      kind: "watch",
      source: { type: "url", url: "https://example.com/status" },
      everyMinutes: 15,
    },
  });
  value.histories.set(watched.id, [
    {
      id: "run-watch",
      taskId: watched.id,
      startedAt: 10,
      finishedAt: 11,
      result: "success",
      output: "The status page changed.",
    },
  ]);
  value.histories.set(visible.id, [
    {
      id: "run-ok",
      taskId: visible.id,
      startedAt: 12,
      finishedAt: 13,
      result: "success",
      output: "All green.",
    },
  ]);
  const revision = scheduledTaskRevision(value.tasks.get(watched.id)!);

  assert.deepEqual(
    (await value.service.list("device-1")).tasks.map((task) => task.id),
    [visible.id],
  );
  assert.deepEqual(
    (await value.service.notifications()).notifications.map((item) => item.id),
    ["run-ok"],
  );
  const hidden = (work: Promise<unknown>) =>
    assert.rejects(work, (error: { status?: number }) => error.status === 404);
  await hidden(value.service.get("device-1", watched.id));
  await hidden(value.service.runs(watched.id));
  await hidden(value.service.update("device-1", watched.id, revision, llmMutation));
  await hidden(value.service.pause("device-1", watched.id, revision, "pause-key-1234567"));
  await hidden(value.service.resume("device-1", watched.id, revision, "resume-key-123456"));
  await hidden(value.service.run("device-1", watched.id, revision, "run-key-12345678"));
  await hidden(value.service.remove(watched.id, revision));

  const kept = value.tasks.get(watched.id)!;
  assert.equal(kept.enabled, true);
  assert.equal(kept.trigger?.kind, "watch");
  assert.equal(value.runStarts(), 0);
});

test("one-shot runAt tasks stay hidden without includeTriggers and redact secrets when opted in", async () => {
  const value = fixture();
  const recurring = await value.service.create("device-1", "create-key-111111", llmMutation);
  const oneShot = await value.service.create("device-1", "create-key-222222", {
    ...llmMutation,
    name: "Renewal reminder",
  });
  const runAt = Date.UTC(2026, 6, 1, 14, 0, 0);
  value.tasks.set(oneShot.id, {
    ...value.tasks.get(oneShot.id)!,
    cron: "",
    runAt,
    precheck: {
      code: "return { wake: true, prompt: 'token sk-12345678901234567890123456' };",
      args: { apiKey: "sk-12345678901234567890123456" },
    },
  });

  // Legacy rev-74 callers (iOS/Android without includeTriggers) never see empty-cron runAt tasks.
  assert.deepEqual(
    (await value.service.list("device-1")).tasks.map((task) => task.id),
    [recurring.id],
  );
  await assert.rejects(
    value.service.get("device-1", oneShot.id),
    (error: { status?: number }) => error.status === 404,
  );

  // Callers opting into includeTriggers see one-shot tasks with redacted precheck data.
  const optedIn = await value.service.list("device-1", { includeTriggers: true });
  const projected = optedIn.tasks.find((task) => task.id === oneShot.id);
  assert.ok(projected);
  assert.equal(projected.runAt, new Date(runAt).toISOString());
  assert.ok(projected.precheck);
  assert.doesNotMatch(JSON.stringify(projected.precheck), /sk-12345678901234567890123456/u);
});

test("notifications uses single runsFinishedSince query without per-task runs(), preserves oldest-100 overflow, and excludes triggers", async () => {
  const value = fixture();
  const visibleA = await value.service.create("device-1", "create-key-notif-a", {
    ...llmMutation,
    name: "Digest A",
  });
  const visibleB = await value.service.create("device-1", "create-key-notif-b", {
    ...llmMutation,
    name: "Digest B",
  });
  const triggered = await value.service.create("device-1", "create-key-notif-t", {
    ...llmMutation,
    name: "Watch trigger",
  });
  value.tasks.set(triggered.id, {
    ...value.tasks.get(triggered.id)!,
    cron: "",
    trigger: {
      kind: "watch",
      source: { type: "url", url: "https://example.com/feed" },
      everyMinutes: 15,
    },
  });

  // Populate 120 eligible runs across visibleA and visibleB plus trigger/silent/skipped runs.
  const allRuns: ScheduledRun[] = [];
  for (let i = 1; i <= 120; i += 1) {
    const taskId = i % 2 === 0 ? visibleB.id : visibleA.id;
    allRuns.push({
      id: `run-${String(i).padStart(3, "0")}`,
      taskId,
      startedAt: i * 10,
      finishedAt: i * 10 + 5,
      result: i % 10 === 0 ? "error" : "success",
      output: i % 10 === 0 ? "" : `summary-${i}`,
      ...(i % 10 === 0 ? { error: `failed-${i}` } : {}),
    });
  }
  allRuns.push(
    {
      id: "run-trigger",
      taskId: triggered.id,
      startedAt: 1,
      finishedAt: 5,
      result: "success",
      output: "trigger fired",
    },
    {
      id: "run-silent",
      taskId: visibleA.id,
      startedAt: 2,
      finishedAt: 6,
      result: "silent",
      output: "",
    },
    {
      id: "run-skipped",
      taskId: visibleA.id,
      startedAt: 3,
      finishedAt: 7,
      result: "skipped",
      reason: "chat_busy",
      output: "busy",
    },
  );

  let perTaskRunsCalls = 0;
  let rangeQueryCalls = 0;
  const service = new AidenRemoteScheduleService({
    application: {
      ...value.application,
      runs: async (id: string) => {
        perTaskRunsCalls += 1;
        return value.histories.get(id) ?? [];
      },
      runsFinishedSince: async (options) => {
        rangeQueryCalls += 1;
        const excluded = new Set(options.excludeResults ?? []);
        return allRuns
          .filter(
            (run) =>
              (options.since === undefined || run.finishedAt >= options.since) &&
              !excluded.has(run.result) &&
              (options.taskIds === undefined || options.taskIds.has(run.taskId)),
          )
          .sort((a, b) => a.finishedAt - b.finishedAt)
          .slice(0, options.limit);
      },
    },
    models: {
      resolve: async () => ({
        providerId: "provider-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
    now: () => 9_999_999,
  });

  const feed = await service.notifications(15);
  assert.equal(perTaskRunsCalls, 0, "notifications must not call per-task runs(taskId)");
  assert.equal(rangeQueryCalls, 1, "notifications must issue one runsFinishedSince query");
  assert.equal(feed.notifications.length, 100);
  assert.equal(feed.now, 9_999_999);
  // Oldest 100 runs at/after 15 (run-001..run-100) returned newest-first (run-100..run-001).
  assert.equal(feed.notifications[0]?.id, "run-100");
  assert.equal(feed.notifications[0]?.status, "failed");
  assert.equal(feed.notifications[0]?.errorCode, "execution_failed");
  assert.equal(feed.notifications[99]?.id, "run-001");
  assert.ok(
    feed.notifications.every(
      (item) => item.id !== "run-trigger" && item.id !== "run-silent" && item.id !== "run-skipped",
    ),
  );
});
