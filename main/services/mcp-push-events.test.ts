import assert from "node:assert/strict";
import os from "node:os";
import test from "node:test";
import { JSON_RPC_ERROR_CODES, McpError, type ServerCapabilities } from "@earendil-works/pi-mcp";
import {
  MCP_PUSH_EVENT_MAX_DATA_BYTES,
  MCP_PUSH_EVENTS_MAX_RESOURCES,
  createListMcpEventsTool,
  listMcpPushEvents,
  subscribeMcpPushEvent,
  type McpLiveClientLike,
  type McpPushEventEnvelope,
} from "./mcp-push-events.js";
import {
  CODEMODE_LAST_LOGS_MAX_BYTES,
  createScheduledTaskTriggerStore,
  triggerFingerprint,
} from "./scheduled-task-triggers-store.js";
import { createScheduledTaskTriggers } from "./scheduled-task-triggers.js";
import { MemoryPersistence } from "./task-persistence-test-support.js";
import type { ScheduledRun, ScheduledTask } from "./types.js";
import type { ScheduledCodemodeOutcome } from "./scheduled-codemode.js";

interface RecordedRequest {
  method: string;
  params: Record<string, unknown> | undefined;
}

class FakeMcpClient implements McpLiveClientLike {
  connectionState: "idle" | "connecting" | "connected" | "closed" = "connected";
  serverCapabilities: ServerCapabilities;
  readonly requests: RecordedRequest[] = [];
  readonly notificationListeners = new Map<string, Set<(params: unknown) => void>>();
  readonly closeListeners = new Set<() => void>();
  private readonly handlers = new Map<
    string,
    (params: Record<string, unknown> | undefined) => unknown | Promise<unknown>
  >();

  constructor(capabilities: ServerCapabilities = {}) {
    this.serverCapabilities = capabilities;
  }

  onRequest(
    method: string,
    handler: (params: Record<string, unknown> | undefined) => unknown | Promise<unknown>,
  ): this {
    this.handlers.set(method, handler);
    return this;
  }

  async request<Result = unknown>(
    method: string,
    params?: Record<string, unknown>,
  ): Promise<Result> {
    this.requests.push({ method, params });
    const handler = this.handlers.get(method);
    if (!handler) {
      throw new McpError(JSON_RPC_ERROR_CODES.methodNotFound, `Method not found: ${method}`);
    }
    return (await handler(params)) as Result;
  }

  onNotification(method: string, listener: (params: unknown) => void): () => void {
    let set = this.notificationListeners.get(method);
    if (!set) {
      set = new Set();
      this.notificationListeners.set(method, set);
    }
    set.add(listener);
    return () => {
      set?.delete(listener);
      if (set && set.size === 0) this.notificationListeners.delete(method);
    };
  }

  onClose(listener: () => void): () => void {
    this.closeListeners.add(listener);
    return () => {
      this.closeListeners.delete(listener);
    };
  }

  emitNotification(method: string, params: unknown): void {
    const listeners = this.notificationListeners.get(method);
    if (!listeners) return;
    for (const listener of [...listeners]) {
      listener(params);
    }
  }

  emitClose(): void {
    this.connectionState = "closed";
    for (const listener of [...this.closeListeners]) {
      listener();
    }
  }

  listenerCount(method?: string): number {
    if (method !== undefined) return this.notificationListeners.get(method)?.size ?? 0;
    let total = 0;
    for (const set of this.notificationListeners.values()) total += set.size;
    return total;
  }
}

test("listMcpPushEvents lists subscribable resources (capped at 50), listChanged notifications, and custom events/list", async () => {
  const client = new FakeMcpClient({
    resources: { subscribe: true, listChanged: true },
    tools: { listChanged: true },
    prompts: { listChanged: true },
  });

  const page1 = Array.from({ length: 30 }, (_, i) => ({
    uri: `file:///item-${i}`,
    name: `Item ${i}`,
    description: `Resource ${i}`,
  }));
  const page2 = Array.from({ length: 30 }, (_, i) => ({
    uri: `file:///item-${30 + i}`,
    name: `Item ${30 + i}`,
  }));

  client.onRequest("resources/list", (params) =>
    params?.cursor === "p2" ? { resources: page2 } : { resources: page1, nextCursor: "p2" },
  );
  client.onRequest("events/list", () => ({
    events: [
      {
        name: "github.pr.opened",
        description: "Pull request opened",
        argsSchema: { type: "object", properties: { repo: { type: "string" } } },
      },
      {
        event: "github.check.failed",
        description: "CI check failed",
      },
    ],
  }));

  const events = await listMcpPushEvents("github", client);
  const resourceDescriptors = events.filter((e) => e.kind === "resource_updated");
  assert.equal(resourceDescriptors.length, MCP_PUSH_EVENTS_MAX_RESOURCES);
  assert.equal(resourceDescriptors[0]!.event, "notifications/resources/updated");
  assert.equal(resourceDescriptors[0]!.resourceUri, "file:///item-0");
  assert.equal(resourceDescriptors[49]!.resourceUri, "file:///item-49");

  const listChanged = events.filter((e) => e.kind === "list_changed").map((e) => e.event);
  assert.deepEqual(listChanged, [
    "notifications/tools/list_changed",
    "notifications/resources/list_changed",
    "notifications/prompts/list_changed",
  ]);

  const custom = events.filter((e) => e.kind === "custom");
  assert.equal(custom.length, 2);
  assert.equal(custom[0]!.event, "github.pr.opened");
  assert.deepEqual(custom[0]!.argsSchema, {
    type: "object",
    properties: { repo: { type: "string" } },
  });
  assert.equal(custom[1]!.event, "github.check.failed");
});

test("listMcpPushEvents silently ignores events/list method-not-found and skips disconnected clients", async () => {
  const client = new FakeMcpClient({
    resources: { subscribe: true },
    tools: { listChanged: true },
  });
  client.onRequest("resources/list", () => ({ resources: [] }));
  // No events/list handler => throws JSON-RPC -32601 methodNotFound.

  const events = await listMcpPushEvents("docs", client);
  assert.deepEqual(
    events.map((e) => ({
      event: e.event,
      kind: e.kind,
      requiresResourceUri: e.requiresResourceUri,
    })),
    [
      {
        event: "notifications/resources/updated",
        kind: "resource_updated",
        requiresResourceUri: true,
      },
      {
        event: "notifications/tools/list_changed",
        kind: "list_changed",
        requiresResourceUri: undefined,
      },
    ],
  );

  // Disconnected client returns [] without issuing any RPCs.
  const closedClient = new FakeMcpClient({ tools: { listChanged: true } });
  closedClient.connectionState = "closed";
  assert.deepEqual(await listMcpPushEvents("closed-srv", closedClient), []);
  assert.equal(closedClient.requests.length, 0);
});

test("subscribeMcpPushEvent handles resource subscription, URI filtering, and unsubscribe cleanup", async () => {
  const client = new FakeMcpClient({ resources: { subscribe: true } });
  client.onRequest("resources/subscribe", () => ({}));
  client.onRequest("resources/unsubscribe", () => ({}));

  const received: McpPushEventEnvelope[] = [];
  let now = 1_700_000_000_000;
  const sub = await subscribeMcpPushEvent({
    taskId: "task-res",
    trigger: {
      kind: "mcp_event",
      serverId: "notes",
      event: "notifications/resources/updated",
      resourceUri: "notes:///daily",
    },
    client,
    onEvent: (env) => {
      received.push(env);
    },
    now: () => now,
  });

  assert.deepEqual(client.requests, [
    { method: "resources/subscribe", params: { uri: "notes:///daily" } },
  ]);

  // Notification for a DIFFERENT URI is filtered out.
  client.emitNotification("notifications/resources/updated", { uri: "notes:///other" });
  assert.equal(received.length, 0);

  // Matching URI is normalized and delivered.
  now += 500;
  client.emitNotification("notifications/resources/updated", {
    uri: "notes:///daily",
    version: 3,
  });
  assert.equal(received.length, 1);
  assert.equal(received[0]!.serverId, "notes");
  assert.equal(received[0]!.method, "notifications/resources/updated");
  assert.equal(received[0]!.resourceUri, "notes:///daily");
  assert.equal(received[0]!.timestamp, 1_700_000_000_500);
  assert.deepEqual(received[0]!.data, { uri: "notes:///daily", version: 3 });

  // Unsubscribe detaches listeners and calls resources/unsubscribe once (idempotent).
  await sub.unsubscribe();
  await sub.unsubscribe();
  assert.equal(client.listenerCount(), 0);
  assert.equal(client.closeListeners.size, 0);
  assert.deepEqual(client.requests[1], {
    method: "resources/unsubscribe",
    params: { uri: "notes:///daily" },
  });
  assert.equal(client.requests.length, 2);

  // Notifications after unsubscribe are ignored.
  client.emitNotification("notifications/resources/updated", { uri: "notes:///daily" });
  assert.equal(received.length, 1);
});

test("subscribeMcpPushEvent handles custom events with cursor, data 32 KiB cap, and onClose", async () => {
  const client = new FakeMcpClient();
  client.onRequest("events/subscribe", () => ({ subscriptionId: "sub-42" }));
  client.onRequest("events/unsubscribe", () => ({}));

  const received: McpPushEventEnvelope[] = [];
  let closedReason: string | undefined;

  const sub = await subscribeMcpPushEvent({
    taskId: "task-custom",
    trigger: {
      kind: "mcp_event",
      serverId: "linear",
      event: "issue.updated",
      args: { team: "ENG" },
    },
    client,
    cursor: "cur-10",
    onEvent: (env) => {
      received.push(env);
    },
    onClosed: (reason) => {
      closedReason = reason;
    },
  });

  assert.deepEqual(client.requests, [
    {
      method: "events/subscribe",
      params: { event: "issue.updated", args: { team: "ENG" }, cursor: "cur-10" },
    },
  ]);

  // Direct event notification with cursor.
  client.emitNotification("issue.updated", {
    id: "evt-11",
    cursor: "cur-11",
    timestamp: 1_700_000_100_000,
    issue: { key: "ENG-9" },
  });
  assert.equal(received.length, 1);
  assert.equal(received[0]!.id, "evt-11");
  assert.equal(received[0]!.cursor, "cur-11");
  assert.equal(received[0]!.timestamp, 1_700_000_100_000);

  // Generic notifications/events/deliver envelope with oversized payload (> 32 KiB).
  const hugeText = "x".repeat(48 * 1024);
  client.emitNotification("notifications/events/deliver", {
    subscriptionId: "sub-42",
    event: "issue.updated",
    cursor: "cur-12",
    data: { body: hugeText },
  });
  assert.equal(received.length, 2);
  assert.equal(received[1]!.cursor, "cur-12");
  assert.equal(received[1]!.truncated, true);
  assert.ok(
    Buffer.byteLength(JSON.stringify(received[1]!.data), "utf8") <= MCP_PUSH_EVENT_MAX_DATA_BYTES,
    "envelope data must never exceed 32 KiB UTF-8",
  );

  // Unrelated subscriptionId on notifications/events/deliver is ignored.
  client.emitNotification("notifications/events/deliver", {
    subscriptionId: "sub-other",
    event: "issue.updated",
    data: { ignored: true },
  });
  assert.equal(received.length, 2);

  // Transport close invokes onClosed and cleans up listeners.
  client.emitClose();
  assert.ok(closedReason);
  assert.equal(client.listenerCount(), 0);
  assert.equal(client.closeListeners.size, 0);

  // Unsubscribe after close is a clean no-op (no RPC on closed client).
  await sub.unsubscribe();
  assert.equal(client.requests.length, 1);
});

test("subscribeMcpPushEvent cleans up listeners if subscribe RPC rejects", async () => {
  const client = new FakeMcpClient();
  client.onRequest("events/subscribe", () => {
    throw new Error("Unauthorized subscription");
  });

  await assert.rejects(
    () =>
      subscribeMcpPushEvent({
        taskId: "task-fail",
        trigger: { kind: "mcp_event", serverId: "srv", event: "secret.event" },
        client,
        onEvent: () => undefined,
      }),
    /Unauthorized subscription/u,
  );
  assert.equal(client.listenerCount(), 0);
  assert.equal(client.closeListeners.size, 0);
});

test("createListMcpEventsTool returns list_mcp_events AgentTool inspecting only connected servers", async () => {
  const srvA = new FakeMcpClient({ tools: { listChanged: true } });
  const srvB = new FakeMcpClient({ resources: { subscribe: true } });
  srvB.onRequest("resources/list", () => ({
    resources: [{ uri: "db://orders", name: "Orders" }],
  }));

  const tool = createListMcpEventsTool({
    listConnectedServers: async () => [
      { serverId: "alpha", name: "Alpha", client: srvA },
      { serverId: "beta", name: "Beta", client: srvB },
    ],
  });

  assert.equal(tool.name, "list_mcp_events");

  const allRes = await tool.execute("call-1", {}, undefined);
  const allJson = JSON.parse((allRes.content[0] as { text: string }).text) as {
    servers: Array<{ serverId: string }>;
    events: Array<{ serverId: string; event: string; resourceUri?: string }>;
  };
  assert.deepEqual(
    allJson.servers.map((s) => s.serverId),
    ["alpha", "beta"],
  );
  assert.equal(allJson.events.length, 2);
  assert.equal(allJson.events[0]!.event, "notifications/tools/list_changed");
  assert.equal(allJson.events[1]!.resourceUri, "db://orders");

  // Filtering to one connected server.
  const betaRes = await tool.execute("call-2", { serverId: "beta" }, undefined);
  const betaJson = JSON.parse((betaRes.content[0] as { text: string }).text) as {
    events: Array<{ serverId: string; resourceUri?: string }>;
  };
  assert.equal(betaJson.events.length, 1);
  assert.equal(betaJson.events[0]!.serverId, "beta");

  // Unconnected server reports cleanly without throwing or connecting.
  const missingRes = await tool.execute("call-3", { serverId: "gamma" }, undefined);
  const missingJson = JSON.parse((missingRes.content[0] as { text: string }).text) as {
    connected: boolean;
    events: unknown[];
  };
  assert.equal(missingJson.connected, false);
  assert.deepEqual(missingJson.events, []);
});

test("createListMcpEventsTool queries 6 connected servers with bounded concurrency 4, preserves target order, isolates errors, and stops on abort", async () => {
  function deferred<T>() {
    let resolve!: (value: T) => void;
    let reject!: (reason?: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  }

  const serverIds = ["s0", "s1", "s2", "s3", "s4", "s5"];
  const gates = new Map(serverIds.map((id) => [id, deferred<void>()]));
  let inFlight = 0;
  let maxInFlight = 0;
  const started: string[] = [];

  const clients = serverIds.map((id) => {
    const client = new FakeMcpClient({ resources: { subscribe: true } });
    client.onRequest("resources/list", async () => {
      started.push(id);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      try {
        await gates.get(id)!.promise;
        return { resources: [{ uri: `res://${id}`, name: `Res ${id}` }] };
      } finally {
        inFlight -= 1;
      }
    });
    return { serverId: id, name: `Server ${id}`, client };
  });
  const failingClient = new FakeMcpClient({});
  Object.defineProperty(failingClient, "serverCapabilities", {
    get() {
      throw new Error("server-fail boom");
    },
  });
  const allTargets = [
    ...clients.slice(0, 4),
    { serverId: "s-fail", name: "Server fail", client: failingClient },
    ...clients.slice(4),
  ];

  const tool = createListMcpEventsTool({
    listConnectedServers: async () => allTargets,
  });

  const pending = tool.execute("call-concurrency", {}, undefined);

  // First 4 servers must overlap in flight (fails if execution reverts to serial).
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(inFlight, 4);
  assert.equal(maxInFlight, 4);
  assert.deepEqual(started, ["s0", "s1", "s2", "s3"]);

  // Resolve out of order so later servers finish before earlier ones.
  gates.get("s3")!.resolve();
  gates.get("s1")!.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, ["s0", "s1", "s2", "s3", "s4", "s5"]);
  assert.equal(maxInFlight, 4);

  gates.get("s5")!.resolve();
  gates.get("s4")!.resolve();
  gates.get("s2")!.resolve();
  gates.get("s0")!.resolve();

  const res = await pending;
  const json = JSON.parse((res.content[0] as { text: string }).text) as {
    servers: Array<{ serverId: string }>;
    events: Array<{ serverId: string; resourceUri?: string }>;
    errors?: Array<{ serverId: string; error: string }>;
  };

  assert.deepEqual(
    json.servers.map((s) => s.serverId),
    ["s0", "s1", "s2", "s3", "s-fail", "s4", "s5"],
  );
  // Output events must strictly follow input server order despite out-of-order completion.
  assert.deepEqual(
    json.events.map((e) => e.serverId),
    ["s0", "s1", "s2", "s3", "s4", "s5"],
  );
  assert.deepEqual(json.errors, [{ serverId: "s-fail", error: "server-fail boom" }]);

  // Verify abort rethrows immediately without starting remaining servers.
  const abortController = new AbortController();
  const abortStarted: string[] = [];
  const abortGates = new Map(serverIds.map((id) => [id, deferred<void>()]));
  const abortTool = createListMcpEventsTool({
    listConnectedServers: async () =>
      serverIds.map((id) => {
        const client = new FakeMcpClient({ resources: { subscribe: true } });
        client.onRequest("resources/list", async () => {
          abortStarted.push(id);
          await abortGates.get(id)!.promise;
          return { resources: [] };
        });
        return { serverId: id, client };
      }),
  });

  const abortPending = abortTool.execute("call-abort", {}, abortController.signal);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(abortStarted, ["s0", "s1", "s2", "s3"]);

  abortController.abort(new Error("aborted by caller"));
  for (const id of ["s0", "s1", "s2", "s3"]) {
    abortGates.get(id)!.resolve();
  }
  await assert.rejects(abortPending, /aborted by caller/u);
  assert.deepEqual(abortStarted, ["s0", "s1", "s2", "s3"]);
});

// ---------------------------------------------------------------------------
// Store + Trigger Runner behavioral tests for Codemode Watches & MCP Events
// ---------------------------------------------------------------------------

function makeTask(overrides: Partial<ScheduledTask>): ScheduledTask {
  return {
    id: "task-cm-1",
    name: "Codemode task",
    enabled: true,
    mode: "llm",
    cron: "",
    timezone: "UTC",
    prompt: "Report findings.",
    permission: "read-only",
    notify: true,
    webSearchEnabled: false,
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  } as ScheduledTask;
}

function triggerHarness(options: {
  tasks: ScheduledTask[];
  runCodemode?: (params: {
    task: ScheduledTask;
    code: string;
    args?: unknown;
    state: unknown;
    runs: number;
    event?: { id: string; method: string; timestamp: number; data: unknown };
    signal: AbortSignal;
  }) => Promise<ScheduledCodemodeOutcome>;
  runEvent?: (
    taskId: string,
    event: {
      kind: "event";
      eventId: string;
      source: "file_change" | "webhook" | "watch";
      payload: string;
    },
    runId: string,
  ) => Promise<ScheduledRun>;
  subscribeMcpEvent?: Parameters<typeof createScheduledTaskTriggers>[0]["subscribeMcpEvent"];
}) {
  let clock = 1_800_000_000_000;
  const tasks = [...options.tasks];
  const timers: Array<{ at: number; fn: () => void; cancelled: boolean }> = [];
  const pausedCards: Array<{ taskId: string; error: string; afterFailures: boolean }> = [];
  const completed: Array<{ taskId: string; reason: "expired" | "done" }> = [];
  const deliveredEvents: Array<{ taskId: string; payload: string; runId: string }> = [];
  const persistence = new MemoryPersistence<unknown>({ version: 1, tasks: {} });

  const store = createScheduledTaskTriggerStore({
    persistence,
    tasks: async () => structuredClone(tasks),
    pauseTask: async (taskId, reason) => {
      const idx = tasks.findIndex((t) => t.id === taskId);
      if (idx >= 0) {
        tasks[idx] = {
          ...tasks[idx]!,
          enabled: false,
          lastError: reason,
          updatedAt: tasks[idx]!.updatedAt + 1,
        };
      }
    },
    now: () => clock,
  });

  const triggers = createScheduledTaskTriggers({
    store,
    isActive: () => true,
    runEvent: async (taskId, event, runId) => {
      deliveredEvents.push({ taskId, payload: event.payload, runId });
      if (options.runEvent) return options.runEvent(taskId, event, runId);
      return {
        id: runId,
        taskId,
        startedAt: clock,
        finishedAt: clock,
        result: "success",
        output: "",
      };
    },
    findRun: async () => undefined,
    fetchUrl: async () => ({ ok: false, error: "unused" }),
    resolveScript: async () => {
      throw new Error("unused");
    },
    execScript: async () => {
      throw new Error("unused");
    },
    checkStateDir: async () => os.tmpdir(),
    linkSecret: async () => null,
    paused: async (task, error, afterFailures) => {
      pausedCards.push({ taskId: task.id, error, afterFailures });
    },
    completeTask: async (taskId, reason) => {
      completed.push({ taskId, reason });
      const idx = tasks.findIndex((t) => t.id === taskId);
      if (idx >= 0) {
        tasks[idx] = {
          ...tasks[idx]!,
          enabled: false,
          completedAt: clock,
          updatedAt: tasks[idx]!.updatedAt + 1,
        };
      }
    },
    ...(options.runCodemode ? { runCodemode: options.runCodemode } : {}),
    ...(options.subscribeMcpEvent ? { subscribeMcpEvent: options.subscribeMcpEvent } : {}),
    now: () => clock,
    timeZone: () => "UTC",
    setTimer: (fn, ms) => {
      const entry = { at: clock + ms, fn, cancelled: false };
      timers.push(entry);
      return {
        cancel: () => {
          entry.cancelled = true;
        },
      };
    },
  });

  return {
    tasks,
    store,
    triggers,
    timers,
    pausedCards,
    completed,
    deliveredEvents,
    now: () => clock,
    advance: (ms: number) => {
      clock += ms;
    },
    async fireTimers() {
      for (let pass = 0; pass < 10; pass += 1) {
        const due = timers.filter((t) => !t.cancelled && t.at <= clock);
        if (!due.length) break;
        for (const t of due) {
          t.cancelled = true;
          t.fn();
        }
        await new Promise((resolve) => setTimeout(resolve, 0));
        await triggers.idle();
      }
    },
  };
}

test("store persists codemode state, caps logs to 4 KiB, tracks eventCursor, and fingerprints codemode & mcp_event", async () => {
  const cmTask = makeTask({
    id: "cm-1",
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "return { wake: false };", args: { limit: 5 } },
      everyMinutes: 1,
      everySeconds: 20,
    },
  });
  const mcpTask = makeTask({
    id: "mcp-1",
    trigger: {
      kind: "mcp_event",
      serverId: "github",
      event: "pr.opened",
      resourceUri: "github://repo/a",
      code: "return { wake: true };",
    },
  });

  // Fingerprint reacts to codemode code/args/everySeconds and mcp_event fields.
  const fp1 = triggerFingerprint(
    cmTask as ScheduledTask & { trigger: NonNullable<ScheduledTask["trigger"]> },
  );
  const fp2 = triggerFingerprint({
    ...cmTask,
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "return { wake: true };", args: { limit: 5 } },
      everyMinutes: 1,
      everySeconds: 20,
    },
  } as ScheduledTask & { trigger: NonNullable<ScheduledTask["trigger"]> });
  assert.notEqual(fp1, fp2);

  const mcpFp1 = triggerFingerprint(
    mcpTask as ScheduledTask & { trigger: NonNullable<ScheduledTask["trigger"]> },
  );
  const mcpFp2 = triggerFingerprint({
    ...mcpTask,
    trigger: {
      kind: "mcp_event",
      serverId: "github",
      event: "pr.closed",
      resourceUri: "github://repo/a",
      code: "return { wake: true };",
    },
  } as ScheduledTask & { trigger: NonNullable<ScheduledTask["trigger"]> });
  assert.notEqual(mcpFp1, mcpFp2);

  const h = triggerHarness({ tasks: [cmTask, mcpTask] });
  assert.deepEqual(
    (await h.store.listActiveCodemodeWatches()).map((r) => r.id),
    ["cm-1"],
  );
  assert.deepEqual(
    (await h.store.listActiveMcpEvents()).map((r) => r.id),
    ["mcp-1"],
  );

  // Commit state, oversized logs (capped to 4 KiB), and cursor.
  const bigLog = "L".repeat(6 * 1024);
  assert.equal(
    await h.store.commitCodemodeState("mcp-1", {
      hasState: true,
      state: { seen: ["a", "b"] },
      incrementRuns: true,
      lastLogs: [bigLog],
      eventCursor: "cur-99",
    }),
    true,
  );

  const snap = await h.store.getCodemodeState("mcp-1");
  assert.deepEqual(snap?.state, { seen: ["a", "b"] });
  assert.equal(snap?.runs, 1);
  assert.equal(snap?.eventCursor, "cur-99");
  assert.equal(Buffer.byteLength(snap?.lastLogs ?? "", "utf8"), CODEMODE_LAST_LOGS_MAX_BYTES);

  // Oversized state (> 32 KiB) is rejected.
  await assert.rejects(
    () =>
      h.store.commitCodemodeState("cm-1", {
        hasState: true,
        state: { blob: "z".repeat(40 * 1024) },
      }),
    /32 KB/u,
  );
});

test("codemode watch supports sub-minute cadence, 0-token quiet commit, transactional wake/done rollback, unavailable skip, 3-failure auto-pause, and expiresAt", async () => {
  const outcomes: ScheduledCodemodeOutcome[] = [
    // 1. Quiet 0-token run commits state { step: 1 } without calling runEvent.
    {
      ok: true,
      woke: false,
      state: { step: 1 },
      hasState: true,
      done: false,
      logs: ["quiet"],
      toolCalls: [],
      durationMs: 3,
    },
    // 2. Waking run with done:true, but runEvent FAILS => NO state commit, NO completeTask!
    {
      ok: true,
      woke: true,
      wakePrompt: "Alert step 2",
      state: { step: 2 },
      hasState: true,
      done: true,
      logs: ["woke-fail"],
      toolCalls: [],
      durationMs: 4,
    },
    // 3. Unavailable skip => NO failure increment!
    { ok: false, error: "QuickJS busy", unavailable: true, logs: [], toolCalls: [], durationMs: 1 },
    // 4. Waking run succeeds => commits state { step: 2 } AND calls completeTask("done")!
    {
      ok: true,
      woke: true,
      wakePrompt: "Alert step 2 retry",
      state: { step: 2 },
      hasState: true,
      done: true,
      logs: ["woke-ok"],
      toolCalls: [],
      durationMs: 5,
    },
  ];

  const seenStates: unknown[] = [];
  let failNextRunEvent = true;

  const task = makeTask({
    id: "cm-transactional",
    expiresAt: 1_800_000_000_000 + 300_000,
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "check()" },
      everyMinutes: 1,
      everySeconds: 15,
    },
  });

  const h = triggerHarness({
    tasks: [task],
    runCodemode: async (params) => {
      seenStates.push(params.state);
      return outcomes.shift()!;
    },
    runEvent: async (taskId, _event, runId) => {
      if (failNextRunEvent) {
        failNextRunEvent = false;
        return {
          id: runId,
          taskId,
          startedAt: 0,
          finishedAt: 0,
          result: "skipped",
          reason: "chat_busy",
          output: "",
        };
      }
      return { id: runId, taskId, startedAt: 0, finishedAt: 0, result: "success", output: "" };
    },
  });

  await h.triggers.start();
  // Fire initial due check (t = 0): quiet 0-token run.
  await h.fireTimers();
  assert.equal(h.deliveredEvents.length, 0);
  assert.deepEqual((await h.store.getCodemodeState("cm-transactional"))?.state, { step: 1 });
  assert.equal((await h.store.getCodemodeState("cm-transactional"))?.runs, 1);

  // Verify sub-minute 15s cadence timer was armed!
  h.advance(14_000);
  await h.fireTimers();
  assert.equal(seenStates.length, 1, "does not fire before 15s");
  h.advance(1_000);
  await h.fireTimers();
  // Run 2 woke, runEvent returned chat_busy => state MUST stay { step: 1 }, NOT done!
  assert.equal(h.deliveredEvents.length, 1);
  assert.deepEqual((await h.store.getCodemodeState("cm-transactional"))?.state, { step: 1 });
  assert.equal(h.completed.length, 0);

  // Run 3 (at +15s): unavailable skip => no failure count increment.
  h.advance(15_000);
  await h.fireTimers();
  const [afterUnavailable] = await h.store.list("cm-transactional");
  assert.equal(afterUnavailable?.watch?.failures, 0);
  assert.equal(h.pausedCards.length, 0);

  // Run 4 (at +15s): sees previous state { step: 1 }, wake succeeds => commits { step: 2 } and done!
  h.advance(15_000);
  await h.fireTimers();
  assert.deepEqual(seenStates, [undefined, { step: 1 }, { step: 1 }, { step: 1 }]);
  assert.deepEqual((await h.store.getCodemodeState("cm-transactional"))?.state, { step: 2 });
  assert.equal((await h.store.getCodemodeState("cm-transactional"))?.runs, 2);
  assert.deepEqual(h.completed, [{ taskId: "cm-transactional", reason: "done" }]);
  h.triggers.stop();
});

test("codemode watch auto-pauses after 3 consecutive failures and stops on expiresAt", async () => {
  const failingTask = makeTask({
    id: "cm-fail",
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "throw new Error('boom')" },
      everyMinutes: 1,
    },
  });
  const expiringTask = makeTask({
    id: "cm-expire",
    expiresAt: 1_800_000_000_000 + 30_000,
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "return { wake: false }" },
      everyMinutes: 1,
    },
  });

  let expireChecks = 0;
  const h = triggerHarness({
    tasks: [failingTask, expiringTask],
    runCodemode: async (params) => {
      if (params.task.id === "cm-expire") {
        expireChecks += 1;
        return {
          ok: true,
          woke: false,
          hasState: false,
          done: false,
          logs: [],
          toolCalls: [],
          durationMs: 1,
        };
      }
      return {
        ok: false,
        error: "SyntaxError in check",
        logs: ["err"],
        toolCalls: [],
        durationMs: 2,
      };
    },
  });

  await h.triggers.start();
  assert.equal(await h.triggers.checkNow("cm-fail"), "error");
  h.advance(60_000);
  assert.equal(await h.triggers.checkNow("cm-fail"), "error");
  h.advance(60_000);
  assert.equal(await h.triggers.checkNow("cm-fail"), "paused");
  assert.equal(h.pausedCards.length, 1);
  assert.equal(h.pausedCards[0]!.afterFailures, true);
  assert.equal(h.tasks.find((t) => t.id === "cm-fail")?.enabled, false);

  // Now clock is past cm-expire's expiresAt (+120s > +30s): checkNow completes as expired without running codemode.
  assert.equal(await h.triggers.checkNow("cm-expire"), "skipped");
  assert.equal(expireChecks, 0);
  assert.deepEqual(h.completed, [{ taskId: "cm-expire", reason: "expired" }]);
  h.triggers.stop();
});

test("mcp_event reconciles subscriptions with persisted cursor, supports 0-token filter and transactional direct delivery", async () => {
  const filteredClient = new FakeMcpClient();
  filteredClient.onRequest("events/subscribe", () => ({ subscriptionId: "sub-f" }));
  filteredClient.onRequest("events/unsubscribe", () => ({}));

  const directClient = new FakeMcpClient();
  directClient.onRequest("events/subscribe", () => ({ subscriptionId: "sub-d" }));
  directClient.onRequest("events/unsubscribe", () => ({}));

  const taskFiltered = makeTask({
    id: "mcp-filtered",
    trigger: {
      kind: "mcp_event",
      serverId: "srv-filtered",
      event: "deploy.event",
      code: "return input.event.data.urgent ? { wake: true, wakePrompt: 'Urgent!' } : { wake: false };",
    },
  });
  const taskDirect = makeTask({
    id: "mcp-direct",
    trigger: {
      kind: "mcp_event",
      serverId: "srv-direct",
      event: "alert.fired",
    },
  });

  let failDirectDelivery = true;
  const subscribeCursors: Array<{ taskId: string; cursor: string | null }> = [];

  const h = triggerHarness({
    tasks: [taskFiltered, taskDirect],
    runCodemode: async (params) => {
      const data = params.event?.data as { urgent?: boolean } | undefined;
      if (data?.urgent) {
        return {
          ok: true,
          woke: true,
          wakePrompt: "Urgent deploy failure!",
          state: { lastUrgentId: params.event?.id },
          hasState: true,
          done: false,
          logs: ["woke"],
          toolCalls: [],
          durationMs: 2,
        };
      }
      return {
        ok: true,
        woke: false,
        state: { lastQuietId: params.event?.id },
        hasState: true,
        done: false,
        logs: ["quiet"],
        toolCalls: [],
        durationMs: 1,
      };
    },
    runEvent: async (taskId, _event, runId) => {
      if (taskId === "mcp-direct" && failDirectDelivery) {
        failDirectDelivery = false;
        throw new Error("Transient delivery error");
      }
      return { id: runId, taskId, startedAt: 0, finishedAt: 0, result: "success", output: "" };
    },
    subscribeMcpEvent: async ({ task, trigger, cursor, onEvent, onClosed, signal }) => {
      subscribeCursors.push({ taskId: task.id, cursor });
      const client = trigger.serverId === "srv-filtered" ? filteredClient : directClient;
      return subscribeMcpPushEvent({
        taskId: task.id,
        trigger,
        client,
        cursor,
        onEvent,
        onClosed,
        signal,
      });
    },
  });

  // Pre-seed persisted cursor before start() to verify resumption cursor is passed to subscribeMcpEvent.
  await h.store.commitCodemodeState("mcp-filtered", { hasState: false, eventCursor: "cur-0" });

  await h.triggers.start();
  assert.deepEqual(subscribeCursors, [
    { taskId: "mcp-filtered", cursor: "cur-0" },
    { taskId: "mcp-direct", cursor: null },
  ]);

  // 1. Filtered task receives non-urgent event => 0-token quiet commit of state + cursor!
  filteredClient.emitNotification("deploy.event", { id: "e-1", cursor: "cur-1", urgent: false });
  await h.triggers.idle();
  assert.equal(h.deliveredEvents.length, 0);
  const filteredSnap1 = await h.store.getCodemodeState("mcp-filtered");
  assert.equal(filteredSnap1?.eventCursor, "cur-1");
  assert.deepEqual(filteredSnap1?.state, { lastQuietId: "e-1" });

  // 2. Filtered task receives urgent event => wakes and commits state + cursor!
  filteredClient.emitNotification("deploy.event", { id: "e-2", cursor: "cur-2", urgent: true });
  await h.triggers.idle();
  assert.equal(h.deliveredEvents.length, 1);
  assert.equal(h.deliveredEvents[0]!.payload, "Urgent deploy failure!");
  const filteredSnap2 = await h.store.getCodemodeState("mcp-filtered");
  assert.equal(filteredSnap2?.eventCursor, "cur-2");
  assert.deepEqual(filteredSnap2?.state, { lastUrgentId: "e-2" });

  // 3. Direct task: first event delivery throws => cursor MUST NOT commit!
  directClient.emitNotification("alert.fired", { id: "d-1", cursor: "d-cur-1", msg: "Disk 95%" });
  await h.triggers.idle();
  assert.equal((await h.store.getCodemodeState("mcp-direct"))?.eventCursor, undefined);

  // 4. Direct task: second event succeeds => delivers bounded payload and commits cursor!
  directClient.emitNotification("alert.fired", { id: "d-2", cursor: "d-cur-2", msg: "Disk 99%" });
  await h.triggers.idle();
  assert.equal((await h.store.getCodemodeState("mcp-direct"))?.eventCursor, "d-cur-2");
  assert.match(h.deliveredEvents[h.deliveredEvents.length - 1]!.payload, /Disk 99%/u);

  // 5. stop() unsubscribes all live MCP push subscriptions.
  h.triggers.stop();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(filteredClient.listenerCount(), 0);
  assert.equal(directClient.listenerCount(), 0);
});

test("codemode wakes enforce per-task 5-minute minGapMs and MCP notification bursts are bounded", async () => {
  const taskWatch = makeTask({
    id: "cm-gap",
    trigger: {
      kind: "watch",
      source: { type: "codemode", code: "return { wake: { prompt: 'ping' } };" },
      everyMinutes: 1,
      everySeconds: 15,
    },
    expiresAt: 1_800_000_000_000 + 60 * 60_000,
  });

  const h = triggerHarness({
    tasks: [taskWatch],
    runCodemode: async () => ({
      ok: true,
      woke: true,
      wakePrompt: "Urgent ping",
      hasState: true,
      state: { count: 1 },
      done: false,
      logs: [],
      toolCalls: [],
      durationMs: 1,
    }),
  });

  await h.triggers.start();
  // First wake delivers.
  assert.equal(await h.triggers.checkNow("cm-gap"), "changed");
  assert.equal(h.deliveredEvents.length, 1);

  // Second wake 15s later is rate-limited by the 5-minute minGapMs and does NOT deliver.
  h.advance(15_000);
  assert.equal(await h.triggers.checkNow("cm-gap"), "error");
  assert.equal(h.deliveredEvents.length, 1);

  // After 5 full minutes, the next wake delivers.
  h.advance(5 * 60_000);
  assert.equal(await h.triggers.checkNow("cm-gap"), "changed");
  assert.equal(h.deliveredEvents.length, 2);
  h.triggers.stop();
});
