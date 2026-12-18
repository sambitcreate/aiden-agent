import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { scheduledMcpServerBinding } from "./schedule-mcp-binding.js";
import {
  createScheduledTaskApplicationService,
  scheduledTaskRevision,
  type ScheduledTaskApplicationDependencies,
} from "./scheduled-task-application-service.js";
import { scheduledSettingsPatch } from "./scheduled-settings-core.js";
import type {
  AppSettings,
  McpServer,
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
} from "./types.js";

function fixture(
  mcpServers: McpServer[] = [],
  settingsPatch: (input: Record<string, unknown>) => Partial<AppSettings> = (input) => ({
    ...(typeof input.enabled === "boolean" ? { scheduledTasksEnabled: input.enabled } : {}),
  }),
  workspaceRoot = "/safe",
  overrides: Partial<ScheduledTaskApplicationDependencies> = {},
) {
  let clock = 10;
  let settings: AppSettings = {};
  const tasks = new Map<string, ScheduledTask>();
  const runs = new Map<string, ScheduledRun[]>();
  const savedOptions: Array<{ expectedUpdatedAt?: number; runId?: string }> = [];
  const checkBackSwitches: boolean[] = [];
  const service = createScheduledTaskApplicationService({
    store: {
      list: async () => [...tasks.values()],
      get: async (id) => tasks.get(id),
      runs: async (id) => runs.get(id) ?? [],
      clearOriginChat: async (id, options = {}) => {
        const existing = tasks.get(id);
        if (
          options.expectedUpdatedAt !== undefined &&
          existing?.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("This automation changed.");
        }
        if (!existing?.originChatId) return undefined;
        clock += 1;
        const { originChatId: _dropped, ...rest } = existing;
        const task: ScheduledTask = { ...rest, updatedAt: clock };
        tasks.set(id, task);
        return task;
      },
    },
    service: {
      save: async (input: ScheduledTaskInput, options = {}) => {
        savedOptions.push({ expectedUpdatedAt: options.expectedUpdatedAt });
        const existing = input.id ? tasks.get(input.id) : undefined;
        if (
          options.expectedUpdatedAt !== undefined &&
          existing?.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("revision");
        }
        clock += 1;
        const task: ScheduledTask = {
          id: existing?.id ?? "task-1",
          name: input.name,
          enabled: input.enabled ?? true,
          mode: input.mode,
          cron: input.cron,
          timezone: input.timezone ?? "UTC",
          workspaceId: input.workspaceId,
          providerId: input.providerId,
          model: input.model,
          prompt: input.prompt,
          script: input.script,
          ...(input.scriptBinding ? { scriptBinding: input.scriptBinding } : {}),
          ...(input.trigger ? { trigger: input.trigger } : {}),
          permission: input.permission ?? "read-only",
          mcpServerIds: input.mcpServerIds,
          notify: input.notify ?? true,
          createdAt: existing?.createdAt ?? clock,
          updatedAt: clock,
        };
        tasks.set(task.id, task);
        return task;
      },
      remove: async (id, options = {}) => {
        savedOptions.push({ expectedUpdatedAt: options.expectedUpdatedAt });
        if (tasks.get(id)?.updatedAt !== options.expectedUpdatedAt) throw new Error("revision");
        tasks.delete(id);
      },
      pause: async (id, options = {}) => {
        savedOptions.push({ expectedUpdatedAt: options.expectedUpdatedAt });
        const task = tasks.get(id)!;
        if (task.updatedAt !== options.expectedUpdatedAt) throw new Error("revision");
        const next = { ...task, enabled: false, updatedAt: ++clock };
        tasks.set(id, next);
        return next;
      },
      resume: async (id, options = {}) => {
        const task = tasks.get(id)!;
        if (task.updatedAt !== options.expectedUpdatedAt) throw new Error("revision");
        const next = { ...task, enabled: true, updatedAt: ++clock };
        tasks.set(id, next);
        return next;
      },
      runNow: async (id, options = {}) => {
        savedOptions.push({ runId: options.runId, expectedUpdatedAt: options.expectedUpdatedAt });
        if (
          options.expectedUpdatedAt !== undefined &&
          tasks.get(id)?.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("revision");
        }
        const run: ScheduledRun = {
          id: options.runId ?? "run-local",
          taskId: id,
          startedAt: 1,
          finishedAt: 2,
          result: "success",
          output: "ok",
        };
        runs.set(id, [run]);
        return run;
      },
      setGlobalEnabled: async () => undefined,
      isRunning: () => false,
    },
    getSettings: async () => settings,
    setSettings: async (patch) => (settings = { ...settings, ...patch }),
    getWorkspace: async (id) =>
      id === "workspace-1"
        ? {
            id,
            name: "One",
            permission: "full",
            folderPath: workspaceRoot,
            createdAt: 1,
            updatedAt: 1,
          }
        : undefined,
    listMcpServers: async () => mcpServers,
    validateMcpSelection: () => undefined,
    listScripts: async () => ["safe.sh"],
    nextRuns: (_cron, _timezone, count) => Array.from({ length: count }, (_, index) => index + 1),
    systemTimezone: () => "UTC",
    validateTimezone: (value) => value,
    settingsPatch,
    notifyChanged: () => undefined,
    chatCheckBacksChanged: (enabled) => {
      checkBackSwitches.push(enabled);
    },
    ...overrides,
  });
  return { service, tasks, savedOptions, checkBackSwitches, storedSettings: () => settings };
}

test("shared scheduled-task service validates inventory and carries revisions into lifecycle commits", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-schedule-application-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  await fs.mkdir(path.join(root, ".aiden/scripts"), { recursive: true });
  await fs.writeFile(path.join(root, ".aiden/scripts/safe.sh"), "printf safe");
  const value = fixture([], undefined, root);
  await assert.rejects(
    value.service.save({
      name: "Unsafe",
      mode: "script",
      cron: "* * * * *",
      timezone: "UTC",
      permission: "full",
      script: "raw.sh",
    }),
    /inventory/u,
  );
  const selection = await value.service.prepareScript("safe.sh", "workspace-1");
  assert.match(selection.label, /Workspace/);
  const task = await value.service.save({
    scriptSelection: selection.selection,
    name: "Safe",
    mode: "script",
    cron: "* * * * *",
    timezone: "UTC",
    permission: "full",
    script: "safe.sh",
    workspaceId: "workspace-1",
  });
  const revision = scheduledTaskRevision(task);
  await assert.rejects(value.service.pause(task.id, "rev_stale"), /changed/u);
  const paused = await value.service.pause(task.id, revision);
  assert.equal(paused.enabled, false);
  assert.equal(
    value.savedOptions[value.savedOptions.length - 1]?.expectedUpdatedAt,
    task.updatedAt,
  );
});

test("foreground script consent rejects forged receipts and file replacement for script tasks and script watches", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-script-consent-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const file = path.join(root, ".aiden/scripts/safe.sh");
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, "printf approved");
  const value = fixture([], undefined, root);
  const input: ScheduledTaskInput = {
    name: "Safe",
    mode: "script",
    cron: "* * * * *",
    permission: "full",
    script: "safe.sh",
    workspaceId: "workspace-1",
  };
  await assert.rejects(
    value.service.save({ ...input, scriptSelection: "forged" }),
    /Review and save/,
  );
  const selected = await value.service.prepareScript("safe.sh", "workspace-1");
  await fs.rename(file, `${file}.old`);
  await fs.writeFile(file, "printf replaced");
  await assert.rejects(
    value.service.save({ ...input, scriptSelection: selected.selection }),
    /Review and save/,
  );
  assert.equal(value.tasks.size, 0);
  const reviewed = await value.service.prepareScript("safe.sh", "workspace-1");
  const saved = await value.service.save({ ...input, scriptSelection: reviewed.selection });
  assert.equal(saved.script, "safe.sh");

  const watchInput: ScheduledTaskInput = {
    name: "Watch safe",
    mode: "llm",
    cron: "",
    prompt: "Report changes",
    permission: "full",
    workspaceId: "workspace-1",
    trigger: { kind: "watch", source: { type: "script", script: "safe.sh" }, everyMinutes: 15 },
  };
  await assert.rejects(
    value.service.save({ ...watchInput, scriptSelection: "forged" }),
    /Review and save/,
  );
  const watchSelected = await value.service.prepareScript("safe.sh", "workspace-1");
  await fs.rename(file, `${file}.old2`);
  await fs.writeFile(file, "printf swapped-watch");
  await assert.rejects(
    value.service.save({ ...watchInput, scriptSelection: watchSelected.selection }),
    /Review and save/,
  );
  const watchReviewed = await value.service.prepareScript("safe.sh", "workspace-1");
  const savedWatch = await value.service.save({
    ...watchInput,
    scriptSelection: watchReviewed.selection,
  });
  assert.equal(savedWatch.scriptBinding?.location, "workspace");
});

test("shared scheduled-task service carries a caller-owned run ID, task revision, and revision-checks settings", async () => {
  const value = fixture();
  const task = await value.service.save({
    name: "Run",
    mode: "llm",
    cron: "* * * * *",
    timezone: "UTC",
    permission: "read-only",
    prompt: "hello",
  });
  await assert.rejects(value.service.runNow(task.id, undefined, "rev_stale"), /changed/u);
  await value.service.runNow(task.id, "run_remote", scheduledTaskRevision(task));
  assert.equal(value.savedOptions[value.savedOptions.length - 1]?.runId, "run_remote");
  assert.equal(
    value.savedOptions[value.savedOptions.length - 1]?.expectedUpdatedAt,
    task.updatedAt,
  );
  const current = await value.service.settings();
  await assert.rejects(value.service.updateSettings("rev_stale", { enabled: false }), /changed/u);
  const updated = await value.service.updateSettings(current.revision, { enabled: false });
  assert.equal(updated.value.enabled, false);
});

test("concurrent desktop and remote lifecycle edits admit only one revision", async () => {
  const value = fixture();
  const task = await value.service.save({
    name: "Concurrent",
    mode: "llm",
    cron: "* * * * *",
    timezone: "UTC",
    permission: "read-only",
    prompt: "hello",
  });
  const revision = scheduledTaskRevision(task);
  const results = await Promise.allSettled([
    value.service.pause(task.id, revision),
    value.service.pause(task.id, revision),
  ]);
  assert.equal(results.filter((result) => result.status === "fulfilled").length, 1);
  assert.equal(results.filter((result) => result.status === "rejected").length, 1);
});

test("Use its own chat drops a task's chat binding only on the current revision", async () => {
  const value = fixture();
  const task = await value.service.save({
    name: "Chat task",
    mode: "llm",
    cron: "0 9 * * *",
    timezone: "UTC",
    permission: "read-only",
    prompt: "hello",
  });
  value.tasks.set(task.id, { ...task, originChatId: "chat-1" });
  const bound = value.tasks.get(task.id)!;
  await assert.rejects(value.service.useOwnChat(task.id, "rev_stale"), /changed/u);
  assert.equal(value.tasks.get(task.id)?.originChatId, "chat-1");
  const moved = await value.service.useOwnChat(task.id, scheduledTaskRevision(bound));
  assert.equal(moved.originChatId, undefined);
  assert.equal(value.tasks.get(task.id)?.originChatId, undefined);
  assert.notEqual(
    scheduledTaskRevision(moved),
    scheduledTaskRevision(bound),
    "the move is a new revision",
  );
  const again = await value.service.useOwnChat(task.id, scheduledTaskRevision(moved));
  assert.equal(again.originChatId, undefined, "moving an unbound task is a no-op");
});

test("Bot routines stay out of the generic automation surfaces", async () => {
  const value = fixture();
  const ordinary = await value.service.save({
    name: "Ordinary",
    mode: "llm",
    cron: "* * * * *",
    timezone: "UTC",
    permission: "read-only",
    prompt: "hello",
  });
  value.tasks.set("routine-1", {
    ...ordinary,
    id: "routine-1",
    name: "Weekly meal prep",
    botId: "bot-chef",
    routineSchedule: { kind: "weekly", days: [0], time: "08:41" },
  });

  assert.deepEqual(
    (await value.service.list()).map((task) => task.id),
    [ordinary.id],
  );
  await assert.rejects(value.service.get("routine-1"), /not found/u);
  await assert.rejects(value.service.runs("routine-1"), /not found/u);
  await assert.rejects(value.service.pause("routine-1"), /not found/u);
  await assert.rejects(value.service.remove("routine-1"), /not found/u);
  await assert.rejects(value.service.runNow("routine-1"), /not found/u);
  await assert.rejects(
    value.service.save({
      id: "routine-1",
      name: "Hijack",
      mode: "llm",
      cron: "* * * * *",
      prompt: "x",
    }),
    /not found/u,
  );
  assert.equal(value.tasks.get("routine-1")?.name, "Weekly meal prep");
});

test("the schedule server picker (desktop and Remote) lists only servers a schedule can use", async () => {
  const remote = (id: string, patch: Partial<McpServer> = {}): McpServer => ({
    id,
    name: id,
    transport: "http",
    url: `https://${id}.test`,
    enabled: true,
    ...patch,
  });
  const value = fixture([
    remote("gmail"),
    remote("off", { enabled: false }),
    remote("hidden", { exposure: "hidden" }),
    remote("partial", { hiddenTools: ["send"] }),
  ]);
  assert.deepEqual(await value.service.mcpServers(), [
    { id: "gmail", name: "gmail" },
    { id: "partial", name: "partial" },
  ]);
});

test("check-backs are on by default, and only a change of the switch reaches follow-through", async () => {
  const value = fixture([], (input) => scheduledSettingsPatch(input, (zone) => zone));
  const initial = await value.service.settings();
  assert.equal(initial.value.chatCheckBacks, true);
  const off = await value.service.updateSettings(initial.revision, { chatCheckBacks: false });
  assert.equal(off.value.chatCheckBacks, false);
  assert.notEqual(off.revision, initial.revision);
  // An unrelated edit, and saving the same value again, cancel nothing more.
  const notify = await value.service.updateSettings(off.revision, { defaultNotify: false });
  await value.service.updateSettings(notify.revision, { chatCheckBacks: false });
  assert.deepEqual(value.checkBackSwitches, [false]);
  const latest = await value.service.settings();
  await value.service.updateSettings(latest.revision, { chatCheckBacks: true });
  assert.deepEqual(value.checkBackSwitches, [false, true]);
});

test("keep this computer awake is on by default and only an off choice is stored", async () => {
  const value = fixture([], (input) => scheduledSettingsPatch(input, (zone) => zone));
  const initial = await value.service.settings();
  assert.equal(initial.value.keepAwakeWhileWorking, true);

  const off = await value.service.updateSettings(initial.revision, {
    keepAwakeWhileWorking: false,
  });
  assert.equal(off.value.keepAwakeWhileWorking, false);
  assert.equal(value.storedSettings().keepAwakeWhileWorking, false);
  assert.notEqual(off.revision, initial.revision);

  const on = await value.service.updateSettings(off.revision, { keepAwakeWhileWorking: true });
  assert.equal(on.value.keepAwakeWhileWorking, true);
  // Back to the default: nothing is stored, so a saved file never says `true`.
  assert.equal(JSON.parse(JSON.stringify(value.storedSettings())).keepAwakeWhileWorking, undefined);
});

function makeAgentTool(
  name: string,
  execute: AgentTool["execute"] = async () => ({
    content: [{ type: "text", text: `ok:${name}` }],
    details: null,
  }),
  prepareArguments?: AgentTool["prepareArguments"],
): AgentTool {
  return {
    name,
    label: name,
    description: `Tool ${name}`,
    parameters: Type.Object({}),
    ...(prepareArguments ? { prepareArguments } : {}),
    execute,
  };
}

test("testCodemode short-circuits zero-tool scripts without touching workspace or MCP callbacks", async () => {
  let workspaceCalls = 0;
  let readinessCalls = 0;
  let buildWorkspaceCalls = 0;
  let mcpListCalls = 0;
  let mcpCollectCalls = 0;

  const value = fixture([], undefined, "/safe", {
    getWorkspace: async () => {
      workspaceCalls += 1;
      throw new Error("should not look up workspace");
    },
    assertWorkspaceReady: async () => {
      readinessCalls += 1;
      throw new Error("should not check readiness");
    },
    buildWorkspaceTools: async () => {
      buildWorkspaceCalls += 1;
      return [];
    },
    listMcpServers: async () => {
      mcpListCalls += 1;
      throw new Error("should not list MCP servers");
    },
    collectMcpTools: async () => {
      mcpCollectCalls += 1;
      throw new Error("should not connect MCP servers");
    },
  });

  const wsResult = await value.service.testCodemode({
    code: "return { state: { ok: true } };",
    workspaceId: "workspace-1",
    permission: "read-only",
  });
  assert.equal(wsResult.ok, true);
  assert.deepEqual(wsResult.nextState, { ok: true });

  const mcpResult = await value.service.testCodemode({
    code: "return { state: { runs: input.runs } };",
    mcpServerIds: ["srv-1"],
    permission: "full",
  });
  assert.equal(mcpResult.ok, true);
  assert.deepEqual(mcpResult.nextState, { runs: 0 });

  assert.equal(workspaceCalls, 0);
  assert.equal(readinessCalls, 0);
  assert.equal(buildWorkspaceCalls, 0);
  assert.equal(mcpListCalls, 0);
  assert.equal(mcpCollectCalls, 0);
});

test("testCodemode enforces workspace readiness, filters approval/forbidden tools, and dispatches via default executor", async () => {
  const checkedWorkspaces: string[] = [];
  const value = fixture([], undefined, "/safe", {
    assertWorkspaceReady: async (workspace) => {
      checkedWorkspaces.push(workspace.id);
    },
    buildWorkspaceTools: async () => [
      makeAgentTool(
        "read_file",
        async (_id, args) => ({
          content: [{ type: "text", text: JSON.stringify(args) }],
          details: null,
        }),
        (args) => ({ ...(args as Record<string, unknown>), prepared: true }),
      ),
      makeAgentTool("write_file"),
      makeAgentTool("subagent"),
      makeAgentTool("web_search"),
    ],
  });

  const okPreview = await value.service.testCodemode({
    code: 'const r = await tools.read_file({ path: "README.md" }); return { state: JSON.parse(r.content[0].text) };',
    workspaceId: "workspace-1",
    permission: "read-only",
  });
  assert.equal(okPreview.ok, true);
  assert.deepEqual(checkedWorkspaces, ["workspace-1"]);
  assert.deepEqual(okPreview.nextState, { path: "README.md", prepared: true });

  const approvalBlocked = await value.service.testCodemode({
    code: 'await tools.write_file({ path: "x" }); return null;',
    workspaceId: "workspace-1",
    permission: "full",
  });
  assert.equal(approvalBlocked.ok, false);
  assert.match(approvalBlocked.error ?? "", /unavailable/u);

  const webSearchBlocked = await value.service.testCodemode({
    code: 'await tools.web_search({ query: "news" }); return null;',
    workspaceId: "workspace-1",
    permission: "full",
  });
  assert.equal(webSearchBlocked.ok, false);
  assert.match(webSearchBlocked.error ?? "", /unavailable/u);

  const unready = fixture([], undefined, "/safe", {
    assertWorkspaceReady: async () => {
      throw new Error("Workspace folder is missing.");
    },
    buildWorkspaceTools: async () => [makeAgentTool("read_file")],
  });
  await assert.rejects(
    unready.service.testCodemode({
      code: 'await tools.read_file({ path: "README.md" }); return null;',
      workspaceId: "workspace-1",
      permission: "read-only",
    }),
    /Workspace folder is missing/u,
  );
});

test("testCodemode gates MCP access on Full permission, resolves ordered servers, and verifies bindings", async () => {
  const srvA: McpServer = {
    id: "srv-a",
    name: "Server A",
    transport: "http",
    url: "https://a.example.com",
    enabled: true,
  };
  const srvB: McpServer = {
    id: "srv-b",
    name: "Server B",
    transport: "http",
    url: "https://b.example.com",
    enabled: true,
  };
  const collectedServerOrders: string[][] = [];
  const value = fixture([srvA, srvB], undefined, "/safe", {
    collectMcpTools: async (servers) => {
      collectedServerOrders.push(servers.map((server) => server.id));
      return [
        makeAgentTool("srv_b_ping", async () => ({
          content: [{ type: "text", text: "pong" }],
          details: null,
        })),
      ];
    },
  });

  // Undefined permission fails closed via scheduledGenerationToolPolicy without connecting MCP.
  const undefinedPerm = await value.service.testCodemode({
    code: "await tools.srv_b_ping({}); return null;",
    mcpServerIds: ["srv-b"],
  });
  assert.equal(undefinedPerm.ok, false);
  assert.match(undefinedPerm.error ?? "", /unavailable/u);
  assert.deepEqual(collectedServerOrders, []);

  // Read-only permission also fails closed without connecting MCP.
  const readOnlyPerm = await value.service.testCodemode({
    code: "await tools.srv_b_ping({}); return null;",
    mcpServerIds: ["srv-b"],
    permission: "read-only",
  });
  assert.equal(readOnlyPerm.ok, false);
  assert.match(readOnlyPerm.error ?? "", /unavailable/u);
  assert.deepEqual(collectedServerOrders, []);

  // Full permission resolves servers in exact selected ID order and verifies bindings.
  const fullPerm = await value.service.testCodemode({
    code: "const res = await tools.srv_b_ping({}); return { state: res.content[0].text };",
    mcpServerIds: ["srv-b", "srv-a"],
    mcpServerBindings: [scheduledMcpServerBinding(srvB), scheduledMcpServerBinding(srvA)],
    permission: "full",
  });
  assert.equal(fullPerm.ok, true);
  assert.equal(fullPerm.nextState, "pong");
  assert.deepEqual(collectedServerOrders, [["srv-b", "srv-a"]]);

  // Mismatched bindings are rejected.
  await assert.rejects(
    value.service.testCodemode({
      code: "await tools.srv_b_ping({}); return null;",
      mcpServerIds: ["srv-b"],
      mcpServerBindings: [scheduledMcpServerBinding(srvA)],
      permission: "full",
    }),
    /MCP/iu,
  );

  // Workspace + MCP mutual exclusion is enforced for tool-using scripts.
  await assert.rejects(
    value.service.testCodemode({
      code: "await tools.srv_b_ping({}); return null;",
      workspaceId: "workspace-1",
      mcpServerIds: ["srv-b"],
      permission: "full",
    }),
    /either one project or MCP servers/u,
  );
});
