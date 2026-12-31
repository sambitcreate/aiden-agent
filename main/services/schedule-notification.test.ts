import assert from "node:assert/strict";
import test from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import * as analyticsFeatureReports from "./analytics/analytics-feature-reports.js";
import * as analyticsIds from "./analytics/analytics-ids.js";
import * as analyticsReport from "./analytics/analytics-report.js";
import { build } from "esbuild";
import { fileURLToPath } from "node:url";
import * as crypto from "node:crypto";
import * as nodeModule from "node:module";
import { mkdtempSync, promises as fsPromises, rmSync } from "node:fs";
import os from "node:os";
import * as path from "node:path";
import { showScheduledNotification } from "./schedule-notification.js";
import * as scheduleChatDelivery from "./schedule-chat-delivery.js";
import * as scheduledTaskPresentation from "../../renderer/shared/scheduled-task-presentation.js";
import type { ScheduledRun, ScheduledTask } from "./types.js";

function task(patch: Partial<ScheduledTask> = {}): ScheduledTask {
  return {
    id: "task-1",
    name: "Daily brief",
    enabled: true,
    mode: "llm",
    scriptBinding: {
      version: 1,
      environment: "agent-shell-v1",
      location: "global",
      selection: "/synthetic/script.sh",
      root: { path: "/synthetic", device: "1", inode: "2" },
      file: { path: "/synthetic/script.sh", device: "1", inode: "3" },
    },
    cron: "0 9 * * *",
    timezone: "UTC",
    permission: "read-only",
    notify: true,
    createdAt: 1,
    updatedAt: 1,
    ...patch,
  };
}

test("notification truncates output and opens the dedicated chat on click", async () => {
  let click: (() => void) | undefined;
  let options: { title: string; body: string } | undefined;
  const opened: string[] = [];
  const shown = showScheduledNotification(task(), `  ${"result ".repeat(30)}  `, "chat-1", {
    isSupported: () => true,
    create: (input) => {
      options = input;
      return {
        on: (_event, listener) => {
          click = listener;
        },
        show: () => undefined,
      };
    },
    openChat: async (chatId) => {
      opened.push(chatId);
    },
  });
  assert.equal(shown, true);
  assert.equal(options?.title, "Daily brief");
  assert.ok((options?.body.length ?? 0) <= 120);
  assert.ok(
    options?.body.endsWith("result…"),
    `expected word-boundary clip, got: ${options?.body}`,
  );
  click?.();
  await Promise.resolve();
  assert.deepEqual(opened, ["chat-1"]);
});

test("notification hides body text when previewsEnabled is false", () => {
  let options: { title: string; body: string } | undefined;
  const shown = showScheduledNotification(
    task({ name: "Payroll sync" }),
    "Transferred $48,000 to account 9912",
    "chat-1",
    {
      isSupported: () => true,
      previewsEnabled: false,
      create: (input) => {
        options = input;
        return { on: () => undefined, show: () => undefined };
      },
      openChat: () => undefined,
    },
  );
  assert.equal(shown, true);
  assert.deepEqual(options, { title: "Payroll sync", body: "New update in chat" });
});

test("notification honors task opt-out and platform support", () => {
  let creates = 0;
  const dependencies = {
    isSupported: () => true,
    create: () => {
      creates += 1;
      return { on: () => undefined, show: () => undefined };
    },
    openChat: () => undefined,
  };
  assert.equal(
    showScheduledNotification(task({ notify: false }), "done", "chat-1", dependencies),
    false,
  );
  assert.equal(
    showScheduledNotification(task(), "done", "chat-1", {
      ...dependencies,
      isSupported: () => false,
    }),
    false,
  );
  assert.equal(creates, 0);
});

for (const stage of ["support", "create", "subscribe", "show"] as const) {
  test(`notification ${stage} failure cannot interrupt recorded run completion`, () => {
    const failure = new Error(`synthetic ${stage} failure`);
    const errors: unknown[] = [];
    const calls: string[] = [];
    const failAt = (step: typeof stage) => {
      calls.push(step);
      if (step === stage) throw failure;
    };
    const dependencies = {
      isSupported: () => {
        failAt("support");
        return true;
      },
      create: () => {
        failAt("create");
        return {
          on: () => failAt("subscribe"),
          show: () => failAt("show"),
        };
      },
      openChat: () => assert.fail("must not navigate without a click"),
      onError: (_stage: string, error: unknown) => errors.push(error),
    };
    assert.equal(showScheduledNotification(task(), "saved result", "chat-1", dependencies), false);
    assert.deepEqual(errors, [failure]);
    assert.equal(calls[calls.length - 1], stage);
  });
}

for (const kind of ["throw", "reject"] as const) {
  test(`notification click contains navigation ${kind}`, async () => {
    const failure = new Error(`synthetic navigation ${kind}`);
    const errors: unknown[] = [];
    let click: (() => void) | undefined;
    const dependencies = {
      isSupported: () => true,
      create: () => ({
        on: (_event: "click", listener: () => void) => {
          click = listener;
        },
        show: () => undefined,
      }),
      openChat: () => {
        if (kind === "throw") throw failure;
        return Promise.reject(failure);
      },
      onError: (_stage: string, error: unknown) => errors.push(error),
    };
    assert.equal(showScheduledNotification(task(), "done", "chat-1", dependencies), true);
    assert.doesNotThrow(() => click?.());
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.deepEqual(errors, [failure]);
  });
}

test("notification diagnostics cannot turn delivery failure into a task failure", () => {
  const dependencies = {
    isSupported: () => true,
    create: () => {
      throw new Error("synthetic delivery failure");
    },
    openChat: () => undefined,
    onError: () => {
      throw new Error("synthetic logger failure");
    },
  };
  assert.equal(showScheduledNotification(task(), "done", "chat-1", dependencies), false);
});

test("opt-out does not probe platform support and missing chat does not register a click", () => {
  let probes = 0;
  let subscriptions = 0;
  let shown = 0;
  const dependencies = {
    isSupported: () => {
      probes += 1;
      return true;
    },
    create: () => ({
      on: () => {
        subscriptions += 1;
      },
      show: () => {
        shown += 1;
      },
    }),
    openChat: () => assert.fail("no target chat"),
  };
  assert.equal(
    showScheduledNotification(task({ notify: false }), "done", undefined, dependencies),
    false,
  );
  assert.equal(probes, 0);
  assert.equal(showScheduledNotification(task(), "done", undefined, dependencies), true);
  assert.equal(probes, 1);
  assert.equal(subscriptions, 0);
  assert.equal(shown, 1);
});

// Bundle the real execution module and notification helper, replacing only its
// external service ports. No Electron process, script, provider or user data is used.
async function executionHarness(
  options: {
    notificationFailure?: "create" | "show";
    scriptFailure?: boolean;
    output?: string;
    peerOwnsFinal?: boolean;
    notificationPreviews?: boolean;
    duringScript?: () => void;
  } = {},
) {
  const records: ScheduledRun[] = [];
  const postedNotifications: Array<{ title: string; body: string }> = [];
  const clicks: Array<() => void> = [];
  const navigations: string[] = [];
  const broadcasts: Array<{ channel: string; payload: unknown }> = [];
  const warnings: unknown[][] = [];
  const chat = { id: "chat-1", title: "Daily brief", updatedAt: 1 };
  const output = options.output ?? "completed output";
  const notificationFailure = new Error("synthetic notification failure: PRIVATE_DETAIL");
  // Only a Bot delivery reads userData; the directory is created on first use.
  let profile: string | undefined;
  const peerOwnershipChecks: Array<{ botId: string; requestId: string }> = [];
  const syntheticSinks: string[] = [];
  const ports: Record<string, unknown> = {
    "node:path": path,
    "node:crypto": crypto,
    "node:fs": { promises: fsPromises },
    "node:fs/promises": fsPromises,
    "../platform.js": {
      // The delivery log lives under the app's userData, as in production.
      app: {
        getPath: () =>
          (profile ??= mkdtempSync(path.join(os.tmpdir(), "aiden-schedule-notification-"))),
      },
      Notification: class {
        static isSupported() {
          return true;
        }
        constructor(payload: { title: string; body: string }) {
          if (options.notificationFailure === "create") throw notificationFailure;
          postedNotifications.push(payload);
        }
        on(_event: string, listener: () => void) {
          clicks.push(listener);
          return this;
        }
        show() {
          if (options.notificationFailure === "show") throw notificationFailure;
        }
      },
      ipcMain: {
        broadcast: (channel: string, payload: unknown) => broadcasts.push({ channel, payload }),
      },
      logger: { warn: (...args: unknown[]) => warnings.push(args) },
    },
    "./chat-store.js": {
      chatStore: {
        get: async () => chat,
        getMeta: async () => chat,
        appendMessage: async () => chat,
      },
    },
    "./config-store.js": {
      configStore: {
        getSettings: async () => ({
          ...(options.notificationPreviews !== undefined
            ? { notificationPreviews: options.notificationPreviews }
            : {}),
        }),
      },
    },
    "./llm-client.js": {
      llmClient: {
        beginChatTurn: () => ({ release() {}, settleAsyncWork() {} }),
      },
    },
    "./schedule-guard.js": { assertAssistantScheduleExecutionBoundary() {} },
    "./app-navigation.js": {
      requestAppPath: async (target: string) => void navigations.push(target),
    },

    "./schedule-script.js": {
      assertScheduledScriptBinding: async () => undefined,
      runBoundScheduledScript: async () => {
        options.duringScript?.();
        if (options.scriptFailure) throw new Error("synthetic script failure");
        return { stdout: output, stderr: "", exitCode: 0 };
      },
    },
  };
  // The funnel lives one directory deeper than the scheduler: esbuild keeps an
  // external relative specifier as written, so both spellings reach one port.
  ports["../../platform.js"] = ports["../platform.js"];
  ports["../app-navigation.js"] = ports["./app-navigation.js"];
  // Whether Aiden is in front: no Aiden window has focus in these runs.
  ports["../../windows/bot-bubbles-overlay-registry.js"] = { isAidenAppWindowFocused: () => false };
  // The delivery gate reads the Bot's interruption settings; quiet hours off
  // and a high limit keep these tests independent of the time of day.
  ports["../bot-store.js"] = {
    botStore: {
      get: async () => ({
        name: "Planner",
        interruptions: {
          quietHours: { enabled: false, start: "22:00", end: "07:00" },
          dailyLimit: 20,
        },
      }),
    },
  };
  ports["./schedule-chat-delivery.js"] = scheduleChatDelivery;
  ports["../../renderer/shared/scheduled-task-presentation.js"] = scheduledTaskPresentation;
  ports["./analytics/analytics-report.js"] = analyticsReport;
  ports["./analytics/analytics-ids.js"] = analyticsIds;
  ports["./analytics/analytics-feature-reports.js"] = analyticsFeatureReports;
  // Bot routines bundle the id helpers, whose sanitizer reads the module list on load.
  ports["node:module"] = nodeModule;
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL("./schedule-execution.ts", import.meta.url))],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    plugins: [
      {
        name: "synthetic-execution-ports",
        setup(builder) {
          // The Bot runtime is a dynamic import: a synthetic Bot that answers at once.
          builder.onResolve({ filter: /scheduled-bot-routines-main/ }, () => ({
            path: "bot-routine-ports",
            namespace: "synthetic",
          }));
          builder.onLoad({ filter: /.*/, namespace: "synthetic" }, () => ({
            loader: "js",
            contents: `export const botRoutinePorts = () => ({
              state: async () => ({ kind: "idle" }),
              send: async () => ({ submissionId: "7", deduped: false }),
              awaitReply: async () => ({ kind: "completed", text: "Your week looks calm." }),
              markSilent: async () => {},
            });`,
          }));
          // The ownership read is an external host-service port, not part of
          // scheduled delivery. Keep the real funnel but never bundle the
          // Electron application/runtime graph merely to answer this read.
          const peerSink = `__aidenPeerOwnership_${crypto.randomUUID().replace(/-/gu, "")}`;
          syntheticSinks.push(peerSink);
          (globalThis as Record<string, unknown>)[peerSink] = (
            botId: string,
            requestId: string,
          ) => {
            peerOwnershipChecks.push({ botId, requestId });
            return options.peerOwnsFinal === true;
          };
          builder.onResolve({ filter: /^\.\.\/bot-peers\/host-main\.js$/ }, (args) =>
            args.importer.endsWith("/bot-delivery/funnel-main.ts")
              ? { path: "peer-final-ownership", namespace: "synthetic-peer" }
              : undefined,
          );
          builder.onLoad({ filter: /^peer-final-ownership$/, namespace: "synthetic-peer" }, () => ({
            loader: "js",
            contents: `export const botPeerHost = new Proxy({
              ownsFinal: async (botId, requestId) => globalThis[${JSON.stringify(peerSink)}](botId, requestId),
            }, { get(target, name) {
              if (name === "ownsFinal") return target[name];
              throw new Error("Unexpected peer host operation in scheduled notification: " + String(name));
            }});`,
          }));
          builder.onResolve({ filter: /.*/ }, (args) => {
            if (
              args.importer.endsWith("/schedule-execution.ts") &&
              args.path !== "./schedule-notification.js" &&
              args.path !== "./os-notification-main.js" &&
              args.path !== "./scheduled-bot-routines.js" &&
              // The Bot delivery funnel is the code under test too.
              args.path !== "./bot-delivery/funnel-main.js"
            ) {
              return { path: args.path, external: true };
            }
            if (
              args.importer.endsWith("/os-notification-main.ts") &&
              (args.path === "../platform.js" || args.path === "./config-store.js")
            ) {
              return { path: args.path, external: true };
            }
            if (
              args.importer.endsWith("/bot-delivery/funnel-main.ts") &&
              (args.path === "../../platform.js" ||
                args.path === "../../windows/bot-bubbles-overlay-registry.js" ||
                args.path === "../app-navigation.js" ||
                args.path === "../bot-store.js")
            ) {
              return { path: args.path, external: true };
            }
            return undefined;
          });
        },
      },
    ],
  });
  const module = { exports: {} };
  new Function("require", "module", "exports", bundle.outputFiles[0].text)(
    (id: string) => ports[id] ?? {},
    module,
    module.exports,
  );
  const { createScheduleExecution } = module.exports as typeof import("./schedule-execution.js");
  const store = {
    ensureChatId: async () => chat.id,
    recordRun: async (run: Omit<ScheduledRun, "id"> & { id?: string }) => {
      const recorded = { ...run, id: run.id ?? "run-1" };
      records.push(recorded);
      return recorded;
    },
  };
  const execution = createScheduleExecution(
    store as unknown as Parameters<typeof createScheduleExecution>[0],
  );
  return {
    execution,
    records,
    postedNotifications,
    broadcasts,
    warnings,
    clicks,
    navigations,
    peerOwnershipChecks,
    profile: () => profile,
    cleanup: () => {
      for (const name of syntheticSinks) delete (globalThis as Record<string, unknown>)[name];
      if (profile) rmSync(profile, { recursive: true, force: true });
    },
  };
}

test("clicking a Bot routine's notification opens that Bot's chat", async (t) => {
  const h = await executionHarness();
  t.after(h.cleanup);
  const run = await h.execution.run(task({ botId: "bot:planner", prompt: "Check my week." }));
  assert.equal(run.result, "success", run.error);
  assert.equal(h.clicks.length, 1, "the notification opens something when clicked");
  assert.equal(h.peerOwnershipChecks.length, 1);
  assert.equal(h.peerOwnershipChecks[0]!.botId, "bot:planner");
  assert.match(h.peerOwnershipChecks[0]!.requestId, /^routine:task-1:manual-/u);
  h.clicks[0]!();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(h.navigations, ["/bots/bot%3Aplanner/chat"]);
});

for (const failure of ["create", "show"] as const) {
  test(`real execution preserves completed run and broadcast after notification ${failure} failure`, async (t) => {
    const h = await executionHarness({ notificationFailure: failure });
    t.after(h.cleanup);
    const run = await h.execution.run(
      task({ mode: "script", permission: "full", script: "/synthetic/script.sh" }),
    );
    assert.equal(run.result, "success");
    assert.equal(run.output, "completed output");
    assert.equal(h.records.length, 1);
    assert.deepEqual(
      h.broadcasts.filter(({ channel }) => channel === "schedule:updated"),
      [{ channel: "schedule:updated", payload: { taskId: "task-1", run } }],
    );
    assert.equal(h.warnings.length, 1);
    assert.deepEqual(h.warnings, [["schedule", "Scheduled notification delivery failed."]]);
    // A second run is admitted: the first run released its active controller.
    await h.execution.run(task({ mode: "script", permission: "full", notify: false }));
    assert.equal(h.records.length, 2);
    assert.equal(h.warnings.length, 1);
    assert.deepEqual(h.peerOwnershipChecks, []);
  });
}

test("real execution preserves task errors and silent results independently of delivery", async (t) => {
  const failed = await executionHarness({ scriptFailure: true, notificationFailure: "show" });
  t.after(failed.cleanup);
  const run = await failed.execution.run(task({ mode: "script", permission: "full" }));
  assert.equal(run.result, "error");
  assert.equal(run.error, "synthetic script failure");
  assert.equal(failed.records.length, 1);
  assert.equal(failed.warnings.length, 1);
  const silent = await executionHarness({ output: "", notificationFailure: "create" });
  t.after(silent.cleanup);
  const silentRun = await silent.execution.run(task({ mode: "script", permission: "full" }));
  assert.equal(silentRun.result, "silent");
  assert.equal(silent.records.length, 1);
  assert.equal(silent.warnings.length, 0);
  assert.equal(silent.broadcasts.filter(({ channel }) => channel === "schedule:updated").length, 1);
});

test("a peer-owned routine final preserves run completion without an initial notification or delivery-log read", async (t) => {
  const h = await executionHarness({ peerOwnsFinal: true });
  t.after(h.cleanup);
  assert.equal(h.profile(), undefined, "constructing the scheduler does not open a profile");
  assert.equal(h.peerOwnershipChecks.length, 0);
  const run = await h.execution.run(task({ botId: "bot:planner", prompt: "Check my week." }));
  assert.equal(run.result, "success", run.error);
  assert.equal(run.output, "Your week looks calm.");
  assert.equal(h.records.length, 1);
  assert.deepEqual(
    h.broadcasts.filter(({ channel }) => channel === "bots:changed"),
    [{ channel: "bots:changed", payload: { taskId: "task-1", botId: "bot:planner", run } }],
  );
  assert.equal(h.peerOwnershipChecks.length, 1);
  assert.equal(h.peerOwnershipChecks[0]!.botId, "bot:planner");
  assert.match(h.peerOwnershipChecks[0]!.requestId, /^routine:task-1:manual-/u);
  assert.deepEqual(h.clicks, []);
  assert.equal(
    h.profile(),
    undefined,
    "the reserved peer final suppresses delivery before reading its log",
  );
});

test("a finished task run counts once by its result and what started it", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const script = task({ mode: "script", permission: "full", script: "/synthetic/script.sh" });
  await (await executionHarness({})).execution.run(script);
  await (
    await executionHarness({ scriptFailure: true })
  ).execution.run(script, undefined, { kind: "automatic", fireTime: 1 });
  await (
    await executionHarness({ output: "" })
  ).execution.run(script, undefined, { kind: "manual", key: "run-3" });
  assert.deepEqual(sent, [
    { event: "scheduled_task_ran", props: { trigger: "manual", result: "success" } },
    { event: "scheduled_task_ran", props: { trigger: "automatic", result: "failed" } },
    { event: "scheduled_task_ran", props: { trigger: "manual", result: "silent" } },
  ]);
});

test("a cancelled task run is not counted", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const script = task({ mode: "script", permission: "full", script: "/synthetic/script.sh" });
  let cancel = () => {};
  const h = await executionHarness({ scriptFailure: true, duringScript: () => cancel() });
  cancel = () => void h.execution.cancel(script.id);
  const run = await h.execution.run(script);
  assert.equal(run.result, "blocked");
  assert.deepEqual(sent, []);
});

test("real execution redacts scheduled task and Bot routine OS banners when notificationPreviews is false", async (t) => {
  const scriptHarness = await executionHarness({
    notificationPreviews: false,
    output: "Private bank balance: $123,456",
  });
  t.after(scriptHarness.cleanup);
  await scriptHarness.execution.run(
    task({ mode: "script", permission: "full", script: "/synthetic/script.sh" }),
  );
  assert.deepEqual(scriptHarness.postedNotifications, [
    { title: "Daily brief", body: "New update in chat" },
  ]);

  const botHarness = await executionHarness({ notificationPreviews: false });
  t.after(botHarness.cleanup);
  await botHarness.execution.run(task({ botId: "bot:planner", prompt: "Check my week." }));
  assert.deepEqual(botHarness.postedNotifications, [
    { title: "Daily brief", body: "New update in chat" },
  ]);
});
