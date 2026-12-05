import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import http, { type ServerResponse } from "node:http";
import net, { type AddressInfo } from "node:net";
import test from "node:test";
import {
  markTrustedSubagentRunSnapshotList,
  type SubagentRunSnapshot,
  type SubagentRunSnapshotV1,
  type SubagentRunSnapshotV2,
} from "../../renderer/shared/subagent-runs.js";
import type { TodoSnapshotViewV1 } from "../../renderer/shared/todo.js";
import { boundedUnicodePrefix } from "../../renderer/shared/unicode-prefix.js";
import { AidenRemoteChatProgressService } from "./aiden-remote-chat-progress.js";
import { createChatProgressAuthorizer } from "./aiden-remote-chat-progress-authorize.js";
import { ChatProgressEvents } from "./chat-progress-events.js";
import { parseAidenRemoteChatAgentRoster } from "./aiden-remote-protocol.js";

const todo: TodoSnapshotViewV1 = {
  version: 1,
  chatId: "chat-1",
  availability: "ready",
  tasks: [{ id: 1, subject: "Verify changes", status: "pending" }],
};
const run: SubagentRunSnapshotV1 = {
  version: 1,
  runId: "private-run",
  groupId: "private-group",
  childId: "private-child",
  generationId: "generation-1",
  chatId: "chat-1",
  workspaceId: "workspace-1",
  revision: 1,
  role: "reviewer",
  label: "Review changes",
  taskPreview: "Private child instruction",
  state: "completed",
  startedAt: 10,
  updatedAt: 20,
  finishedAt: 20,
  modelId: "test-model",
  turns: 1,
  tools: 2,
  tokens: 30,
  warnings: [],
  terminalMarkdown: "Private child result",
};

function fixture(
  overrides: Partial<ConstructorParameters<typeof AidenRemoteChatProgressService>[0]> = {},
) {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "instance-1",
    events,
    now: () => 1000,
    authorize: async (deviceId, chatId) => {
      assert.equal(deviceId, "device-1");
      assert.equal(chatId, "chat-1");
      return { id: chatId, latestGenerationId: "generation-1" };
    },
    readTodo: async () => structuredClone(todo),
    readAgents: async () => [structuredClone(run)],
    ...overrides,
  });
  return { service, events };
}

class Response extends EventEmitter {
  chunks: string[] = [];
  ended = false;
  destroyed = false;
  get writableEnded() {
    return this.ended;
  }
  writeHead() {}
  flushHeaders() {}
  write(chunk: string) {
    this.chunks.push(chunk);
    this.emit("chunk", chunk);
    return true;
  }
  end() {
    this.ended = true;
  }
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.emit("close");
  }
  get wire() {
    return this as unknown as ServerResponse;
  }
}

test("idle task reads replay durable state and unchanged reads retain revisions", async () => {
  const { service } = fixture();
  const first = await service.taskSnapshot("device-1", "chat-1");
  assert.deepEqual(first.tasks, todo.tasks);
  assert.deepEqual(await service.taskSnapshot("device-1", "chat-1"), first);
});

test("remote-issued public turn identities round-trip through roster selection", async () => {
  const { service } = fixture({
    publicTurnId: (chatId, generationId) =>
      chatId === "chat-1" && generationId === "generation-1" ? "turn_public_01" : undefined,
  });
  const roster = await service.agentRoster("device-1", "chat-1");
  // The roster echoes the protocol's public turn identity (turnStart/streamStatus),
  // not a projection-minted surrogate, so clients can correlate by turnId.
  assert.equal(roster.turnId, "turn_public_01");
  const selected = await service.agentRoster("device-1", "chat-1", "turn_public_01");
  assert.equal(selected.turnId, "turn_public_01");
  await assert.rejects(service.agentRoster("device-1", "chat-1", "turn_missing_01"), /unavailable/);
});

test("roster dedupes milestone kinds and projects closed producer notices", async () => {
  const { service } = fixture({
    readAgents: async () => [
      {
        ...run,
        // The upstream journal only skips consecutive duplicates; the public
        // contract requires unique kinds, so the projection must dedupe.
        milestones: ["reading", "searching", "reading"],
        projectionNotices: ["task_truncated", "report_truncated"],
      },
    ],
  });
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.deepEqual(roster.agents[0]?.milestones, ["reading", "searching"]);
  assert.deepEqual(roster.agents[0]?.notices, ["task_truncated", "report_truncated"]);
});

test("generations without an issued public turn get a stable minted identity", async () => {
  const { service } = fixture();
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.match(roster.turnId ?? "", /^turn_[A-Za-z0-9._:-]+$/u);
  // The minted identity still round-trips through the selector so earlier
  // turns remain inspectable without leaking the private generation id.
  const selected = await service.agentRoster("device-1", "chat-1", roster.turnId!);
  assert.equal(selected.turnId, roster.turnId);
  assert.equal(selected.agents.length, roster.agents.length);
});

test("inactive background coordinator runs do not appear in foreground mobile rosters", async () => {
  const { service } = fixture({
    readAgents: async () => [
      {
        ...run,
        version: 2,
        execution: "background",
        context: "fresh",
        depth: 1,
        authorityRevision: 1,
      },
    ],
  });
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.deepEqual(roster.agents, []);
  assert.equal(roster.previousTurns, undefined);
});

test("escaped task text and dense dependencies cannot exceed native frame budgets", async () => {
  const ids = Array.from({ length: 256 }, (_, index) => Number.MAX_SAFE_INTEGER - index);
  const { service } = fixture({
    readTodo: async () => ({
      ...todo,
      tasks: ids.map((id, index) => ({
        id,
        subject: '"'.repeat(512),
        activeForm: '"'.repeat(512),
        status: "pending",
        blockedBy: ids.slice(0, index),
      })),
    }),
  });
  const snapshot = await service.taskSnapshot("device-1", "chat-1");
  assert.equal(snapshot.availability, "unavailable");
  assert.equal(snapshot.unavailableReason, "invalid_snapshot");
  assert.deepEqual(snapshot.tasks, []);
});

test("running task state is exposed only by a durable publication, not in-memory journal reads", async () => {
  let reads = 0;
  const { service, events } = fixture({
    readTodo: async () => {
      reads++;
      return todo;
    },
  });
  events.begin("chat-1", "generation-1");
  assert.equal((await service.taskSnapshot("device-1", "chat-1")).availability, "unavailable");
  events.durableTodo("chat-1", "generation-1", todo);
  assert.deepEqual((await service.taskSnapshot("device-1", "chat-1")).tasks, todo.tasks);
  assert.equal(reads, 0);
  events.settle("chat-1", "generation-1");
  await service.taskSnapshot("device-1", "chat-1");
  assert.equal(reads, 1);
});

test("a slow idle read cannot replace a newly started turn's durable task state", async () => {
  let resolve!: (value: TodoSnapshotViewV1) => void;
  const { service, events } = fixture({
    readTodo: () =>
      new Promise((done) => {
        resolve = done;
      }),
  });
  const pending = service.taskSnapshot("device-1", "chat-1");
  await new Promise((done) => setImmediate(done));
  events.begin("chat-1", "generation-2");
  events.durableTodo("chat-1", "generation-2", { ...todo, tasks: [] });
  resolve(todo);
  assert.deepEqual((await pending).tasks, []);
});

test("public agents retain display facts but omit private identities, instructions and results", async () => {
  const { service } = fixture();
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.equal(roster.agents[0]?.label, run.label);
  assert.equal(roster.agents[0]?.state, "completed");
  assert.match(roster.agents[0]!.agentId, /^agent_/);
  assert.match(roster.turnId!, /^turn_/);
  const json = JSON.stringify(roster);
  for (const value of [
    run.runId,
    run.childId,
    run.groupId,
    run.generationId,
    run.workspaceId,
    run.taskPreview,
    run.terminalMarkdown!,
  ])
    assert.ok(!json.includes(value), value);
  assert.deepEqual(await service.agentRoster("device-1", "chat-1", roster.turnId), {
    ...roster,
    revision: roster.revision + 1,
  });
  await assert.rejects(service.agentRoster("device-1", "chat-1", "turn_other"), /unavailable/);
});

test("public agent text keeps surrogate pairs at the protocol bounds", async () => {
  const labelAtBoundary = `${"l".repeat(119)}😀`;
  const modelIdAtBoundary = `${"m".repeat(159)}🚀`;
  const boundedLabel = boundedUnicodePrefix(labelAtBoundary, 120);
  const boundedModelId = boundedUnicodePrefix(modelIdAtBoundary, 160);

  assert.equal(labelAtBoundary.length, 121);
  assert.equal(modelIdAtBoundary.length, 161);
  assert.equal([...boundedLabel].length, 120);
  assert.equal([...boundedModelId].length, 160);
  assert.equal(boundedLabel, labelAtBoundary);
  assert.equal(boundedModelId, modelIdAtBoundary);
  const wireRoster = {
    version: 1 as const,
    chatId: "chat-1",
    turnId: "turn_boundary",
    availability: "ready" as const,
    epoch: "epoch_boundary",
    revision: 1,
    updatedAt: "2026-09-14T00:00:00.000Z",
    agents: [
      {
        agentId: "agent_boundary",
        depth: 1,
        revision: 1,
        role: "reviewer" as const,
        label: boundedLabel,
        taskPreview: "Reviewer task",
        state: "completed" as const,
        startedAt: "2026-09-14T00:00:00.000Z",
        updatedAt: "2026-09-14T00:00:01.000Z",
        finishedAt: "2026-09-14T00:00:01.000Z",
        modelId: boundedModelId,
        turns: 1,
        tools: 1,
        tokens: 1,
      },
    ],
  };
  assert.throws(
    () =>
      parseAidenRemoteChatAgentRoster({
        ...wireRoster,
        agents: [{ ...wireRoster.agents[0]!, label: labelAtBoundary.slice(0, 120) }],
      }),
    /characters/u,
  );
  assert.throws(
    () =>
      parseAidenRemoteChatAgentRoster({
        ...wireRoster,
        agents: [{ ...wireRoster.agents[0]!, modelId: modelIdAtBoundary.slice(0, 160) }],
      }),
    /characters/u,
  );
  assert.doesNotThrow(() => parseAidenRemoteChatAgentRoster(wireRoster));

  const sourceLabel = `${"l".repeat(118)}😀`;
  const sourceModelId = `${"m".repeat(158)}🚀`;
  const { service } = fixture({
    readAgents: async () => [{ ...run, label: sourceLabel, modelId: sourceModelId }],
  });
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.equal(roster.agents[0]?.label, sourceLabel);
  assert.equal(roster.agents[0]?.modelId, sourceModelId);
  assert.doesNotThrow(() => parseAidenRemoteChatAgentRoster(roster));
});

test("new parent turns reset the roster instead of showing the prior agents", async () => {
  const { service, events } = fixture();
  const prior = await service.agentRoster("device-1", "chat-1");
  events.begin("chat-1", "generation-2");
  const current = await service.agentRoster("device-1", "chat-1");
  assert.notEqual(prior.turnId, current.turnId);
  assert.deepEqual(current.agents, []);
  assert.equal((await service.agentRoster("device-1", "chat-1", prior.turnId)).agents.length, 1);
});

test("a valid roster recovers with a newer revision after a corrupt read", async () => {
  let corrupt = false;
  const { service } = fixture({
    readAgents: async () => (corrupt ? [{ ...run, chatId: "other-chat" }] : [run]),
  });
  const before = await service.agentRoster("device-1", "chat-1");
  corrupt = true;
  const invalid = await service.agentRoster("device-1", "chat-1");
  assert.equal(invalid.availability, "unavailable");
  corrupt = false;
  const recovered = await service.agentRoster("device-1", "chat-1");
  assert.equal(recovered.availability, "ready");
  assert.ok(before.revision < invalid.revision && invalid.revision < recovered.revision);
});

test("public identities are scoped to the Mac and prior turns are discoverable after reopening", async () => {
  const prior = { ...run, generationId: "older-generation", runId: "older-run", startedAt: 1 };
  const first = fixture({ readAgents: async () => [run, prior] }).service;
  const otherMac = fixture({
    instanceId: "other-mac",
    readAgents: async () => [run, prior],
  }).service;
  const current = await first.agentRoster("device-1", "chat-1");
  const other = await otherMac.agentRoster("device-1", "chat-1");
  assert.notEqual(current.turnId, other.turnId);
  assert.notEqual(current.agents[0]?.agentId, other.agents[0]?.agentId);
  assert.equal(current.previousTurns?.length, 1);
  const previous = await first.agentRoster("device-1", "chat-1", current.previousTurns![0]!.turnId);
  assert.equal(previous.agents.length, 1);
  assert.notEqual(previous.agents[0]?.agentId, current.agents[0]?.agentId);
});

test("restart preserves terminal failures and marks abandoned active runs interrupted", async () => {
  const failed = {
    ...run,
    state: "failed" as const,
    error: "private provider error",
  };
  const { service } = fixture({
    readAgents: async () => [
      failed,
      {
        ...run,
        runId: "run-2",
        state: "running",
        finishedAt: undefined,
        terminalMarkdown: undefined,
      },
    ],
  });
  const roster = await service.agentRoster("device-1", "chat-1");
  assert.deepEqual(
    roster.agents.map(({ state }) => state),
    ["failed", "interrupted"],
  );
  assert.ok(!JSON.stringify(roster).includes("private provider error"));
  assert.notEqual(roster.epoch, (await fixture().service.agentRoster("device-1", "chat-1")).epoch);
});

test("authorization is rechecked after asynchronous storage before returning data", async () => {
  let revoked = false;
  const { service } = fixture({
    authorize: async () => {
      if (revoked) throw new Error("revoked");
      return { id: "chat-1" };
    },
    readTodo: async () => {
      revoked = true;
      return todo;
    },
  });
  await assert.rejects(service.taskSnapshot("device-1", "chat-1"), /revoked/);
});

test("SSE is scoped by read grants, publishes fresh state on reconnect, and closes on revocation", async () => {
  const { service, events } = fixture();
  const response = new Response();
  await service.openEvents("device-1", "chat-1", new Set(["tasks:read"]), 99999, response.wire);
  assert.match(response.chunks.join(""), /event: task_update/);
  assert.doesNotMatch(response.chunks.join(""), /agents_update/);
  const count = response.chunks.length;
  events.changed("chat-1");
  await new Promise((done) => setImmediate(done));
  assert.equal(response.chunks.length, count, "unchanged state does not emit duplicate snapshots");
  service.revokeDevice("device-1");
  assert.ok(response.destroyed, "revocation drops the socket instead of flushing to it");
  assert.equal(events.current("chat-1"), undefined);
  service.close();
});

test("a cursor from another host epoch hydrates despite colliding sequence numbers", async () => {
  const firstHost = fixture().service;
  const nextHost = fixture().service;
  const grants = new Set(["tasks:read", "agents:read"] as const);
  const before = new Response();
  await firstHost.openEvents("device-1", "chat-1", grants, 0, before.wire);
  const oldEpoch = (await firstHost.taskSnapshot("device-1", "chat-1")).epoch;
  const cursor = Number([...before.chunks.join("").matchAll(/^id: (\d+)$/gmu)].pop()![1]);
  before.emit("close");
  const collision = new Response();
  await nextHost.openEvents("device-1", "chat-1", grants, 0, collision.wire);
  collision.emit("close");
  const restored = new Response();
  await nextHost.openEvents("device-1", "chat-1", grants, cursor, restored.wire, oldEpoch);
  assert.equal(restored.chunks.length, 2, "a restart must deliver fresh task and roster state");
  restored.emit("close");
  const currentEpoch = (await nextHost.taskSnapshot("device-1", "chat-1")).epoch;
  const currentCursor = Number([...restored.chunks.join("").matchAll(/^id: (\d+)$/gmu)].pop()![1]);
  const resumed = new Response();
  await nextHost.openEvents(
    "device-1",
    "chat-1",
    grants,
    currentCursor,
    resumed.wire,
    currentEpoch,
  );
  assert.equal(resumed.chunks.length, 0, "a current epoch resumes unchanged snapshots");
  firstHost.close();
  nextHost.close();
});

test("a reconnect cursor resumes without resending snapshots the device already received", async () => {
  const { service, events } = fixture({
    authorize: async (_deviceId, chatId) => ({
      id: chatId,
      latestGenerationId: "generation-1",
    }),
  });
  const grants = new Set(["tasks:read", "agents:read"] as const);
  const lastEventId = (response: Response) => {
    const ids = [...response.chunks.join("").matchAll(/^id: (\d+)$/gmu)];
    return Number(ids[ids.length - 1]![1]);
  };
  const first = new Response();
  await service.openEvents("device-1", "chat-1", grants, 0, first.wire);
  assert.equal(first.chunks.length, 2, "a fresh stream hydrates both projections");
  const cursor = lastEventId(first);
  first.emit("close");

  const resumed = new Response();
  await service.openEvents("device-1", "chat-1", grants, cursor, resumed.wire);
  assert.deepEqual(resumed.chunks, [], "unchanged snapshots are not resent");
  events.begin("chat-1", "generation-1");
  events.durableTodo("chat-1", "generation-1", {
    ...todo,
    tasks: [{ ...todo.tasks[0]!, status: "completed" }],
  });
  await new Promise((resolve) => setTimeout(resolve, 150));
  const delta = resumed.chunks.join("");
  assert.match(delta, /event: task_update/);
  assert.match(delta, /"status":"completed"/);
  resumed.emit("close");

  // A cursor is bound to the device and chat that received it.
  const otherDevice = new Response();
  await service.openEvents("device-2", "chat-1", grants, cursor, otherDevice.wire);
  assert.match(otherDevice.chunks.join(""), /event: task_update/);
  assert.match(otherDevice.chunks.join(""), /event: agents_update/);
  service.close();
});

test("disconnect removes the observer without ending Mac-owned work", async () => {
  const { service, events } = fixture();
  events.begin("chat-1", "generation-1");
  events.durableTodo("chat-1", "generation-1", todo);
  const response = new Response();
  await service.openEvents(
    "device-1",
    "chat-1",
    new Set(["tasks:read", "agents:read"]),
    0,
    response.wire,
  );
  response.emit("close");
  assert.equal(events.current("chat-1")?.generationId, "generation-1");
  service.close();
});

test("clients that disconnect before the stream opens do not hold progress connection slots", async () => {
  const { service } = fixture();
  const grants = new Set(["tasks:read"] as const);
  const opened: Array<Promise<void>> = [];
  let arrived = () => {};
  const server = http.createServer((_request, response) => {
    arrived();
    // The router authenticates and checks chat access before opening the
    // stream; a phone that backgrounds meanwhile has already dropped the socket.
    opened.push(
      once(response, "close").then(() =>
        service.openEvents("device-1", "chat-1", grants, 0, response),
      ),
    );
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;
  try {
    // Eight is the per-device cap: each early drop must release its slot.
    for (let attempt = 0; attempt < 8; attempt += 1) {
      const requested = new Promise<void>((resolve) => {
        arrived = resolve;
      });
      const socket = net.connect(port, "127.0.0.1");
      socket.write("GET /chats/chat-1/progress/events HTTP/1.1\r\nHost: localhost\r\n\r\n");
      await requested;
      socket.destroy();
      await opened[attempt];
    }
    const healthy = new Response();
    await service.openEvents("device-1", "chat-1", grants, 0, healthy.wire);
    assert.match(healthy.chunks.join(""), /event: task_update/);
  } finally {
    service.close();
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

test("late publications and old turn settlement cannot change the active chat", () => {
  const events = new ChatProgressEvents();
  events.begin("chat-1", "generation-2");
  events.durableTodo("chat-1", "generation-1", todo);
  events.settle("chat-1", "generation-1");
  assert.deepEqual(events.current("chat-1"), { generationId: "generation-2" });
});

test("a blocked subscriber stays open and receives only the newest snapshot once the socket drains", async () => {
  const { service, events } = fixture();
  events.begin("chat-1", "generation-1");
  events.durableTodo("chat-1", "generation-1", todo);
  const response = new Response();
  let blocked = true;
  response.write = (chunk) => {
    response.chunks.push(chunk);
    return !blocked;
  };
  await service.openEvents(
    "device-1",
    "chat-1",
    new Set(["tasks:read", "agents:read"]),
    0,
    response.wire,
  );
  assert.equal(response.destroyed, false);
  assert.equal(response.ended, false);
  assert.match(response.chunks.join(""), /agents_update/);
  const taskUpdates = () => response.chunks.filter((chunk) => chunk.includes("event: task_update"));
  assert.equal(taskUpdates().length, 1);
  for (const status of ["in_progress", "completed"] as const) {
    events.durableTodo("chat-1", "generation-1", {
      ...todo,
      tasks: [{ ...todo.tasks[0]!, status }],
    });
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  assert.equal(taskUpdates().length, 1, "nothing more is queued while the socket is blocked");
  blocked = false;
  response.emit("drain");
  const updates = taskUpdates();
  assert.equal(updates.length, 2, "intermediate snapshots coalesce into one frame");
  assert.match(updates[1]!, /"status":"completed"/);
  assert.equal(response.destroyed, false);
  service.close();
});

test("a device's newest progress stream replaces its oldest once it reaches its stream cap", async () => {
  const { service } = fixture();
  const grants = new Set(["tasks:read"] as const);
  const streams: Response[] = [];
  for (let index = 0; index < 9; index += 1) {
    const response = new Response();
    await service.openEvents("device-1", "chat-1", grants, 0, response.wire);
    streams.push(response);
  }
  assert.equal(streams[0]!.destroyed, true, "the stalest stream is dropped");
  assert.ok(streams.slice(1).every((response) => !response.destroyed));
  assert.match(streams[8]!.chunks.join(""), /event: task_update/);
  service.close();
});

test("a host at its total progress stream cap asks the client to retry shortly", async () => {
  const { service } = fixture({
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "generation-1" }),
  });
  const grants = new Set(["tasks:read"] as const);
  const streams: Response[] = [];
  for (let device = 0; device < 8; device += 1) {
    for (let index = 0; index < 8; index += 1) {
      const response = new Response();
      await service.openEvents(`device-${device}`, "chat-1", grants, 0, response.wire);
      streams.push(response);
    }
  }
  assert.ok(streams.every((response) => !response.destroyed));
  await assert.rejects(
    service.openEvents("device-8", "chat-1", grants, 0, new Response().wire),
    (error: unknown) => {
      const value = error as {
        code?: string;
        status?: number;
        retryable?: boolean;
        details?: { retryAfterSeconds?: number };
      };
      return (
        value.code === "rate_limited" &&
        value.status === 429 &&
        value.retryable === true &&
        (value.details?.retryAfterSeconds ?? 0) > 0
      );
    },
  );
  streams[0]!.emit("close");
  const afterRelease = new Response();
  await service.openEvents("device-8", "chat-1", grants, 0, afterRelease.wire);
  assert.match(afterRelease.chunks.join(""), /event: task_update/);
  service.close();
});

function liveV2Run(overrides: Partial<SubagentRunSnapshotV2> = {}): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: "private-live-run",
    groupId: "private-group",
    generationId: "generation-live",
    childId: "private-child",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    revision: 2,
    role: "implementer",
    label: "Implement the change",
    taskPreview: "Private child instruction",
    state: "running",
    startedAt: 10,
    updatedAt: 20,
    modelId: "test-model",
    turns: 1,
    tools: 1,
    tokens: 10,
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    ...overrides,
  };
}

function hasCode(code: string, status: number) {
  return (error: unknown) => {
    const value = error as { code?: string; status?: number };
    return value.code === code && value.status === status;
  };
}

test("interrupt resolves the public agent to its private run and returns the stopped roster", async () => {
  let current = liveV2Run();
  const stops: Array<{ chatId: string; runId: string }> = [];
  const { service, events } = fixture({
    readAgents: async () => [structuredClone(current)],
    stopAgent: async (target) => {
      stops.push(target);
      current = liveV2Run({ state: "stopped", revision: 3, updatedAt: 30, finishedAt: 30 });
      return true;
    },
  });
  events.begin("chat-1", "generation-live");
  assert.equal(service.supportsAgentInterrupt, true);
  const before = await service.agentRoster("device-1", "chat-1");
  const agentId = before.agents[0]!.agentId;
  assert.equal(before.agents[0]!.state, "running");

  const after = await service.interruptAgent("device-1", "chat-1", agentId);
  assert.deepEqual(stops, [{ chatId: "chat-1", runId: "private-live-run" }]);
  assert.equal(after.agents[0]!.agentId, agentId);
  assert.equal(after.agents[0]!.state, "stopped");
  assert.ok(after.revision > before.revision);
  assert.ok(!JSON.stringify(after).includes("private-live-run"));

  // A repeated interrupt of the now-finished agent is a no-op success.
  const repeated = await service.interruptAgent("device-1", "chat-1", agentId);
  assert.equal(repeated.agents[0]!.state, "stopped");
  assert.equal(stops.length, 1);
});

test("interrupt rejects unknown agents and runs whose control binding is gone", async () => {
  let calls = 0;
  const { service, events } = fixture({
    readAgents: async () => [liveV2Run()],
    stopAgent: async () => {
      calls += 1;
      return false;
    },
  });
  events.begin("chat-1", "generation-live");
  await assert.rejects(
    service.interruptAgent("device-1", "chat-1", "agent_not_in_this_chat"),
    hasCode("not_found", 404),
  );
  assert.equal(calls, 0);
  const agentId = (await service.agentRoster("device-1", "chat-1")).agents[0]!.agentId;
  await assert.rejects(
    service.interruptAgent("device-1", "chat-1", agentId),
    hasCode("operation_stale", 409),
  );
  assert.equal(calls, 1);
});

test("abandoned agents are reported without a stop and legacy runs are not controllable", async () => {
  let calls = 0;
  const legacy: SubagentRunSnapshotV1 = {
    ...run,
    runId: "legacy-run",
    generationId: "generation-live",
    state: "running",
    finishedAt: undefined,
    terminalMarkdown: undefined,
  };
  const { service, events } = fixture({
    authorize: async () => ({ id: "chat-1", latestGenerationId: "generation-old" }),
    readAgents: async () => [liveV2Run({ generationId: "generation-old" }), legacy],
    stopAgent: async () => {
      calls += 1;
      return true;
    },
  });
  // No active generation: the old turn's running child is projected as
  // interrupted, so interrupting it is an idempotent no-op.
  const idle = await service.agentRoster("device-1", "chat-1");
  assert.equal(idle.agents[0]!.state, "interrupted");
  const unchanged = await service.interruptAgent("device-1", "chat-1", idle.agents[0]!.agentId);
  assert.equal(unchanged.agents[0]!.state, "interrupted");
  assert.equal(calls, 0);

  events.begin("chat-1", "generation-live");
  const legacyId = (await service.agentRoster("device-1", "chat-1")).agents[0]!.agentId;
  await assert.rejects(
    service.interruptAgent("device-1", "chat-1", legacyId),
    hasCode("operation_stale", 409),
  );
  assert.equal(calls, 0);
});

test("interrupt is unavailable when the host does not wire subagent control", async () => {
  const { service } = fixture();
  assert.equal(service.supportsAgentInterrupt, false);
  await assert.rejects(
    service.interruptAgent("device-1", "chat-1", "agent_any"),
    hasCode("not_found", 404),
  );
});

test(
  "foreground control invalidations reach every subscribed client without exposing preferences",
  { timeout: 4000 },
  async (t) => {
    // The mock response has no socket to keep Node alive for the service's unref'd coalescer.
    const keepAlive = setInterval(() => {}, 1000);
    t.after(() => clearInterval(keepAlive));
    let allowed = true;
    const { service, events } = fixture({ appControlsEnabled: async () => allowed });
    t.after(() => service.close());
    const first = new Response(),
      second = new Response(),
      legacy = new Response();
    await service.openEvents("device-1", "chat-1", new Set(["app-controls:read"]), 0, first.wire);
    await service.openEvents("device-1", "chat-1", new Set(["app-controls:read"]), 0, second.wire);
    await service.openEvents("device-1", "chat-1", new Set(["tasks:read"]), 0, legacy.wire);
    assert.match(first.chunks.join(""), /app_controls_changed/u);
    const changed = (response: Response) =>
      new Promise<string>((resolve) => response.once("chunk", resolve));
    const nextFirst = changed(first),
      nextSecond = changed(second);
    events.appControlsChanged(); // same path used by normal Settings and another client
    const updates = await Promise.all([nextFirst, nextSecond]);
    assert.ok(updates.every((text) => text.includes('"revision":1')));
    assert.ok(updates.every((text) => !text.includes("memory") && !text.includes("value")));
    assert.doesNotMatch(legacy.chunks.join(""), /app_controls_changed/u);
    allowed = false;
    const closed = once(first, "close");
    events.appControlsChanged();
    await closed;
    assert.ok(first.destroyed);
    service.close();
  },
);

test("a warm reconnect re-announces controls so native cards cleared on disconnect reload", async (t) => {
  const keepAlive = setInterval(() => {}, 1000);
  t.after(() => clearInterval(keepAlive));
  const { service } = fixture({ appControlsEnabled: async () => true });
  t.after(() => service.close());
  const grants = new Set(["tasks:read", "app-controls:read"] as const);
  const first = new Response();
  await service.openEvents("device-1", "chat-1", grants, 0, first.wire);
  const ids = [...first.chunks.join("").matchAll(/^id: (\d+)$/gmu)];
  const cursor = Number(ids[ids.length - 1]![1]);
  first.emit("close");

  const resumed = new Response();
  await service.openEvents("device-1", "chat-1", grants, cursor, resumed.wire);
  const replay = resumed.chunks.join("");
  assert.doesNotMatch(replay, /event: task_update/u, "unchanged task snapshots stay deduplicated");
  assert.match(
    replay,
    /event: app_controls_changed/u,
    "an unchanged controls revision is re-announced",
  );
  service.close();
});

test("Bot progress remains live with an unrelated controls grant", { timeout: 4000 }, async (t) => {
  const keepAlive = setInterval(() => {}, 1000);
  t.after(() => clearInterval(keepAlive));
  const events = new ChatProgressEvents();
  const meta = {
    id: "chat-1",
    workspaceId: "workspace-1",
    title: "Bot",
    botId: "bot-1",
    createdAt: 1,
    updatedAt: 2,
  };
  const authorize = createChatProgressAuthorizer({
    events,
    acquireDeviceAuthorization: () => () => {},
    device: async () => ({
      id: "device-1",
      acceptsProgressCapabilities: true,
      capabilities: ["chat:read", "bot:read", "tasks:read", "agents:read", "app-controls:read"],
    }),
    chatMetadata: async () => [meta],
    readChat: async () => ({ ...meta, messages: [] }),
    authorizeRetainedBotChat: async () => true,
  });
  let subject = "Initial task",
    label = "Initial reviewer";
  const { service } = fixture({
    events,
    authorize,
    appControlsEnabled: async () => true,
    readTodo: async () => ({ ...todo, tasks: [{ id: 1, subject, status: "pending" }] }),
    readAgents: async () => [{ ...run, label }],
  });
  t.after(() => service.close());
  const response = new Response();
  await service.openEvents(
    "device-1",
    "chat-1",
    new Set(["tasks:read", "agents:read", "app-controls:read"]),
    0,
    response.wire,
  );
  assert.equal(response.ended, false);
  assert.doesNotMatch(response.chunks.join(""), /app_controls_changed/u);
  const updated = (type: string) =>
    new Promise<string>((resolve) =>
      response.on("chunk", (chunk: string) => {
        if (chunk.includes(`"type":"${type}"`)) resolve(chunk);
      }),
    );
  const nextTask = updated("task_update"),
    nextAgent = updated("agents_update");
  subject = "Updated task";
  label = "Updated reviewer";
  events.changed("chat-1");
  const [tasks, agents] = await Promise.all([nextTask, nextAgent]);
  assert.match(tasks, /Updated task/u);
  assert.match(agents, /Updated reviewer/u);
  assert.equal(response.ended, false);
  assert.doesNotMatch(response.chunks.join(""), /app_controls_changed/u);
});

test("trusted store projections skip redundant snapshot re-parsing once while enforcing chat ownership and untrusted validation", async () => {
  const controllable = liveV2Run();
  const stops: Array<{ chatId: string; runId: string }> = [];
  const reusableProjection: SubagentRunSnapshot[] = markTrustedSubagentRunSnapshotList([
    structuredClone(controllable),
  ]);
  let reads = 0;
  const { service, events } = fixture({
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "generation-live" }),
    readAgents: async () => {
      reads += 1;
      if (reads === 1) return reusableProjection;
      if (reads === 2) {
        return markTrustedSubagentRunSnapshotList([structuredClone(controllable)]);
      }
      if (reads === 3) {
        return markTrustedSubagentRunSnapshotList([
          liveV2Run({ state: "stopped", revision: 3, updatedAt: 30, finishedAt: 30 }),
        ]);
      }
      // Reusing an already-consumed array with an invalid field must re-run full validation and fail.
      (reusableProjection[0] as unknown as { state: string }).state = "not-a-valid-state";
      return reusableProjection;
    },
    stopAgent: async (target) => {
      stops.push(target);
      return true;
    },
  });
  events.begin("chat-1", "generation-live");

  const initial = await service.agentRoster("device-1", "chat-1");
  assert.equal(initial.agents.length, 1);
  assert.equal(initial.agents[0]?.state, "running");

  const interrupted = await service.interruptAgent(
    "device-1",
    "chat-1",
    initial.agents[0]!.agentId,
  );
  assert.deepEqual(stops, [{ chatId: "chat-1", runId: "private-live-run" }]);
  assert.equal(interrupted.agents[0]?.state, "stopped");

  const unvalidatedReuse = await service.agentRoster("device-1", "chat-1");
  assert.equal(unvalidatedReuse.availability, "unavailable");
  assert.deepEqual(unvalidatedReuse.agents, []);

  // Even a trusted list must still reject snapshots belonging to a different chatId.
  const mismatched = fixture({
    readAgents: async () =>
      markTrustedSubagentRunSnapshotList([{ ...structuredClone(run), chatId: "chat-other" }]),
  });
  const mismatchedRoster = await mismatched.service.agentRoster("device-1", "chat-1");
  assert.equal(mismatchedRoster.availability, "unavailable");
  assert.deepEqual(mismatchedRoster.agents, []);
});

test("revision 71: worktree summary is projected only for agents:worktrees holders and never thrashes legacy revisions", async () => {
  const withWorktree: SubagentRunSnapshot = {
    version: 2,
    runId: "run-wt-1",
    groupId: "group-wt-1",
    generationId: "generation-1",
    childId: "child-wt-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    revision: 4,
    role: "implementer",
    label: "Isolated writer",
    taskPreview: "Edit files",
    state: "completed",
    startedAt: 1000,
    updatedAt: 2000,
    finishedAt: 2000,
    modelId: "model-1",
    turns: 2,
    tools: 3,
    tokens: 900,
    warnings: [],
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    worktreeSummary: {
      branch: "aiden/subagent-wt-1",
      disposition: "retained_dirty",
      changedFileCount: 2,
      aheadCommitCount: 0,
      changedFiles: ["src/a.ts", "src/b.ts"],
      statLine: "2 files changed, 8 insertions(+)",
    },
  };
  const { service } = fixture({
    readAgents: async () => [withWorktree],
  });

  const legacyFirst = await service.agentRoster("device-1", "chat-1");
  assert.equal(legacyFirst.agents[0]?.worktree, undefined);
  assert.equal("worktree" in legacyFirst.agents[0]!, false);

  const modern = await service.agentRoster("device-1", "chat-1", undefined, {
    includeWorktrees: true,
  });
  assert.deepEqual(modern.agents[0]?.worktree, {
    branch: "aiden/subagent-wt-1",
    disposition: "retained_dirty",
    changedFileCount: 2,
    aheadCommitCount: 0,
    changedFiles: ["src/a.ts", "src/b.ts"],
    truncated: false,
    statLine: "2 files changed, 8 insertions(+)",
  });

  const legacySecond = await service.agentRoster("device-1", "chat-1");
  assert.equal(
    legacySecond.revision,
    legacyFirst.revision,
    "modern reads must not thrash legacy roster revision",
  );
});

test("revision 72: background agents stay live after parent turn ends, project execution only for agents:background-v1, and support remote interrupt", async () => {
  const stoppedCalls: Array<{ chatId: string; runId: string }> = [];
  let backgroundState: "running" | "stopped" = "running";
  const makeBackgroundRun = (): SubagentRunSnapshot => ({
    version: 2,
    runId: "run-bg-remote-1",
    groupId: "group-bg-remote-1",
    generationId: "generation-1",
    childId: "child-bg-remote-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    revision: backgroundState === "running" ? 2 : 3,
    role: "implementer",
    label: "Background refactor",
    taskPreview: "Refactor in background",
    state: backgroundState,
    startedAt: 1000,
    updatedAt: backgroundState === "running" ? 1500 : 2500,
    ...(backgroundState === "stopped" ? { finishedAt: 2500 } : {}),
    modelId: "model-1",
    turns: 1,
    tools: 2,
    tokens: 500,
    warnings: [],
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
  });
  const olderLiveBackgroundRun: SubagentRunSnapshot = {
    version: 2,
    runId: "run-bg-older-live",
    groupId: "group-bg-older",
    generationId: "generation-old",
    childId: "child-bg-older",
    chatId: "chat-1",
    workspaceId: "ws-1",
    revision: 2,
    role: "scout",
    label: "Older background scan",
    taskPreview: "Scan older turn",
    state: "running",
    startedAt: 900,
    updatedAt: 1600,
    modelId: "model-1",
    turns: 1,
    tools: 1,
    tokens: 200,
    warnings: [],
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
  };

  const { service } = fixture({
    readAgents: async () => [makeBackgroundRun(), olderLiveBackgroundRun],
    stopAgent: async (target) => {
      stoppedCalls.push(target);
      backgroundState = "stopped";
      return true;
    },
  });

  // Legacy rev-<=71 client never sees background runs or `execution`
  const legacyFirst = await service.agentRoster("device-1", "chat-1");
  assert.deepEqual(legacyFirst.agents, []);

  // Rev-72 client holding agents:background-v1 sees both current-turn and older-turn live background runs after parent turn ended
  const modern = await service.agentRoster("device-1", "chat-1", undefined, {
    includeBackground: true,
  });
  assert.equal(modern.agents.length, 2);
  const currentBg = modern.agents.find((a) => a.label === "Background refactor");
  const olderBg = modern.agents.find((a) => a.label === "Older background scan");
  assert.equal(currentBg?.state, "running");
  assert.equal(currentBg?.execution, "background");
  assert.equal(olderBg?.state, "running");
  assert.equal(olderBg?.execution, "background");

  // Legacy rev-<=71 client without agents:background-v1 cannot interrupt hidden background runs (404)
  await assert.rejects(
    () => service.interruptAgent("device-1", "chat-1", currentBg!.agentId),
    hasCode("not_found", 404),
  );
  assert.deepEqual(stoppedCalls, []);

  // Remote interrupt stops the live background run even with no active parent turn
  const interrupted = await service.interruptAgent("device-1", "chat-1", currentBg!.agentId, {
    includeBackground: true,
  });
  assert.deepEqual(stoppedCalls, [{ chatId: "chat-1", runId: "run-bg-remote-1" }]);
  const stoppedBg = interrupted.agents.find((a) => a.label === "Background refactor");
  assert.equal(stoppedBg?.state, "stopped");
  assert.equal(stoppedBg?.execution, "background");

  // Legacy revision cache stayed isolated from modern background reads
  const legacySecond = await service.agentRoster("device-1", "chat-1");
  assert.equal(legacySecond.revision, legacyFirst.revision);
});

test("revision 73: steerAgent, retryAgent, detachAgent, and discardAgentWorktree enforce public agentId, preconditions, and pre-side-effect re-authorization", async () => {
  const calls: string[] = [];
  let authorizeCalls = 0;
  let revokeOnSecondAuth = false;
  let wtDisposition: "retained_dirty" | "discarded" = "retained_dirty";

  const fgRun: SubagentRunSnapshot = {
    version: 2,
    runId: "run-fg-ctrl",
    groupId: "group-ctrl",
    generationId: "gen-ctrl",
    childId: "child-fg",
    chatId: "chat-1",
    workspaceId: "ws-1",
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 1,
    revision: 2,
    role: "scout",
    label: "Live foreground scout",
    taskPreview: "Scan repo",
    state: "running",
    activity: "Searching",
    startedAt: 1_000,
    updatedAt: 2_000,
    modelId: "model-1",
    turns: 1,
    tools: 1,
    tokens: 100,
    warnings: [],
  };
  const terminalBgRun = (): SubagentRunSnapshot => ({
    version: 2,
    runId: "run-bg-ctrl",
    groupId: "group-ctrl",
    generationId: "gen-ctrl",
    childId: "child-bg",
    chatId: "chat-1",
    workspaceId: "ws-1",
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    revision: wtDisposition === "discarded" ? 4 : 3,
    role: "implementer",
    label: "Finished background writer",
    taskPreview: "Refactor auth",
    state: "completed",
    startedAt: 1_000,
    updatedAt: 3_000,
    finishedAt: 3_000,
    modelId: "model-1",
    turns: 2,
    tools: 4,
    tokens: 500,
    warnings: [],
    worktreeSummary: {
      branch: "aiden/subagent-ctrl",
      disposition: wtDisposition,
      changedFileCount: wtDisposition === "discarded" ? 0 : 1,
      aheadCommitCount: 0,
      changedFiles: wtDisposition === "discarded" ? [] : ["src/auth.ts"],
    },
  });

  const authorizedCaps: string[] = [];
  const { events, service } = fixture({
    authorize: async (_deviceId, chatId, capability) => {
      authorizeCalls += 1;
      authorizedCaps.push(capability);
      if (revokeOnSecondAuth && authorizeCalls >= 2) {
        const err = new Error("Revoked mid-flight.") as Error & { code: string; status: number };
        err.code = "capability_denied";
        err.status = 403;
        throw err;
      }
      return { id: chatId, workspaceId: "ws-1", title: "Control chat" };
    },
    readAgents: async () => [fgRun, terminalBgRun()],
    steerAgent: async (input) => {
      calls.push(`steer:${input.runId}:${input.instruction}`);
      return true;
    },
    retryAgent: async (input) => {
      calls.push(`retry:${input.runId}`);
      return true;
    },
    detachAgent: async (input) => {
      calls.push(`detach:${input.runId}`);
      return true;
    },
    discardAgentWorktree: async (input) => {
      calls.push(`discard:${input.runId}:${String(input.confirmed)}`);
      wtDisposition = "discarded";
      return true;
    },
  });
  events.begin("chat-1", "gen-ctrl");

  assert.equal(service.supportsAgentControl, true);
  const roster = await service.agentRoster("device-1", "chat-1", undefined, {
    includeBackground: true,
    includeWorktrees: true,
  });
  const fgAgent = roster.agents.find((a) => a.label === "Live foreground scout")!;
  const bgAgent = roster.agents.find((a) => a.label === "Finished background writer")!;

  // Steer & Detach succeed on active foreground agent by public agentId.
  await service.steerAgent("device-1", "chat-1", fgAgent.agentId, "Check edge cases", {
    includeBackground: true,
  });
  await service.detachAgent("device-1", "chat-1", fgAgent.agentId, { includeBackground: true });
  // Retry & Discard worktree succeed on terminal background agent.
  await service.retryAgent("device-1", "chat-1", bgAgent.agentId, {
    includeBackground: true,
    includeWorktrees: true,
  });
  const afterDiscard = await service.discardAgentWorktree(
    "device-1",
    "chat-1",
    bgAgent.agentId,
    true,
    { includeBackground: true, includeWorktrees: true },
  );
  assert.equal(
    afterDiscard.agents.find((a) => a.agentId === bgAgent.agentId)?.worktree?.disposition,
    "discarded",
  );
  assert.deepEqual(calls, [
    "steer:run-fg-ctrl:Check edge cases",
    "detach:run-fg-ctrl",
    "retry:run-bg-ctrl",
    "discard:run-bg-ctrl:true",
  ]);

  // Refuses steering a finished run (409) and refuses retrying an active run (409).
  await assert.rejects(
    () =>
      service.steerAgent("device-1", "chat-1", bgAgent.agentId, "Too late", {
        includeBackground: true,
      }),
    hasCode("operation_stale", 409),
  );
  await assert.rejects(
    () => service.retryAgent("device-1", "chat-1", fgAgent.agentId, { includeBackground: true }),
    hasCode("operation_stale", 409),
  );

  // Pre-side-effect re-authorization checks "agents:control-v1" on every mutation.
  assert.equal(
    authorizedCaps.filter((cap) => cap === "agents:control-v1").length,
    4,
    "steer, detach, retry, and discard-worktree must each re-authorize agents:control-v1",
  );

  // Display-capability pairing: detach requires includeBackground; discard requires includeWorktrees.
  await assert.rejects(
    () => service.detachAgent("device-1", "chat-1", fgAgent.agentId, { includeBackground: false }),
    hasCode("capability_denied", 403),
  );
  await assert.rejects(
    () =>
      service.discardAgentWorktree("device-1", "chat-1", bgAgent.agentId, true, {
        includeBackground: true,
        includeWorktrees: false,
      }),
    hasCode("capability_denied", 403),
  );

  // Mid-flight revocation blocks side effect immediately before execution.
  authorizeCalls = 0;
  revokeOnSecondAuth = true;
  await assert.rejects(
    () =>
      service.steerAgent("device-1", "chat-1", fgAgent.agentId, "Should block", {
        includeBackground: true,
      }),
    hasCode("capability_denied", 403),
  );
  assert.equal(calls.length, 4);
});

test("revision 74: pendingQuestion projects only for includeQuestions with opaque questionId, isolated versionKey, and single-winner answer", async () => {
  const events = new ChatProgressEvents();
  events.begin("chat-1", "gen-1");
  let pending: Array<{
    escalationId: string;
    runId: string;
    chatId: string;
    workspaceId: string;
    role: "implementer";
    label: string;
    execution: "background";
    kind: "interview_request";
    summary: string;
    activity: string;
    options: string[];
    createdAt: number;
    expiresAt: number;
  }> = [
    {
      escalationId: "esc-private-secret-id",
      runId: "run-bg-q1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      role: "implementer",
      label: "Migration helper",
      execution: "background",
      kind: "interview_request",
      summary: "Which target should I migrate?",
      activity: "Waiting: Which target should I migrate?",
      options: ["Staging", "Hold"],
      createdAt: 2_000,
      expiresAt: 1_802_000,
    },
  ];
  const authorizedCaps: string[] = [];
  const answeredReplies: string[] = [];

  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-q1",
    events,
    authorize: async (_deviceId, chatId, cap) => {
      authorizedCaps.push(cap);
      return { id: chatId, latestGenerationId: "gen-1" };
    },
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-bg-q1",
        groupId: "group-bg-q1",
        childId: "child-bg-q1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        generationId: "gen-1",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Migration helper",
        taskPreview: "Migrate",
        state: pending.length > 0 ? "needs_attention" : "running",
        activity: pending.length > 0 ? "Waiting for your answer" : "Running",
        modelId: "model-1",
        startedAt: 1_000,
        updatedAt: 2_000,
        revision: 2,
        turns: 2,
        tools: 3,
        tokens: 1000,
        warnings: [],
      },
    ],
    readAgentQuestions: async () => pending,
    answerAgentQuestion: async ({ escalationId, reply }) => {
      const idx = pending.findIndex((entry) => entry.escalationId === escalationId);
      if (idx === -1) return false;
      pending = [];
      answeredReplies.push(reply);
      return true;
    },
  });

  // Legacy rev <= 73 reader (includeQuestions omitted/false) NEVER sees pendingQuestion.
  const legacyRoster = await service.agentRoster("device-legacy", "chat-1", undefined, {
    includeBackground: true,
  });
  assert.equal(legacyRoster.agents[0]?.pendingQuestion, undefined);

  // Rev 74 reader sees pendingQuestion with opaque public questionId (never raw escalationId).
  const qRoster = await service.agentRoster("device-q", "chat-1", undefined, {
    includeBackground: true,
    includeQuestions: true,
  });
  const qAgent = qRoster.agents[0]!;
  assert.ok(qAgent.pendingQuestion);
  assert.notEqual(qAgent.pendingQuestion.questionId, "esc-private-secret-id");
  assert.match(qAgent.pendingQuestion.questionId, /^question_/u);
  assert.equal(qAgent.pendingQuestion.summary, "Which target should I migrate?");
  assert.deepEqual(qAgent.pendingQuestion.options, ["Staging", "Hold"]);

  // Legacy reader revision cache is isolated from rev 74 reader (re-reading keeps same revision).
  const legacyAgain = await service.agentRoster("device-legacy", "chat-1", undefined, {
    includeBackground: true,
  });
  assert.equal(legacyAgain.revision, legacyRoster.revision);
  assert.equal(legacyAgain.agents[0]?.pendingQuestion, undefined);

  // Answering resolves cleanly and returns refreshed roster without pendingQuestion.
  const afterAnswer = await service.answerAgentQuestion(
    "device-q",
    "chat-1",
    qAgent.agentId,
    qAgent.pendingQuestion.questionId,
    "Staging",
    { includeBackground: true, includeQuestions: true },
  );
  assert.deepEqual(answeredReplies, ["Staging"]);
  assert.equal(afterAnswer.agents[0]?.pendingQuestion, undefined);
  assert.ok(authorizedCaps.filter((c) => c === "agents:questions-v1").length >= 2);

  // Competing second answer fails with 409 operation_stale.
  await assert.rejects(
    () =>
      service.answerAgentQuestion(
        "device-q",
        "chat-1",
        qAgent.agentId,
        qAgent.pendingQuestion!.questionId,
        "Hold",
        { includeBackground: true, includeQuestions: true },
      ),
    hasCode("operation_stale", 409),
  );

  // Mismatched workspaceId escalation is neither projected nor answerable, while a
  // matching foreground V2 run projects state: "needs_attention" alongside pendingQuestion.
  let fgPending = [
    {
      escalationId: "esc-wrong-ws",
      runId: "run-fg-q2",
      chatId: "chat-1",
      workspaceId: "ws-other",
      role: "scout" as const,
      label: "Foreground scout",
      execution: "foreground" as const,
      kind: "interview_request" as const,
      summary: "Wrong workspace question",
      activity: "Waiting: Wrong workspace question",
      createdAt: 3_000,
      expiresAt: 1_803_000,
    },
  ];
  const fgService = new AidenRemoteChatProgressService({
    instanceId: "inst-q2",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-1" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-fg-q2",
        groupId: "group-fg-q2",
        childId: "child-fg-q2",
        chatId: "chat-1",
        workspaceId: "ws-1",
        generationId: "gen-1",
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
        role: "scout",
        label: "Foreground scout",
        taskPreview: "Inspect repo",
        state: "running",
        activity: "Inspecting",
        modelId: "model-1",
        startedAt: 1_000,
        updatedAt: 2_000,
        revision: 2,
        turns: 1,
        tools: 2,
        tokens: 500,
        warnings: [],
      },
    ],
    readAgentQuestions: async () => fgPending,
    answerAgentQuestion: async () => true,
  });
  const mismatchedRoster = await fgService.agentRoster("device-q", "chat-1", undefined, {
    includeQuestions: true,
  });
  const fgAgent = mismatchedRoster.agents[0]!;
  assert.equal(fgAgent.pendingQuestion, undefined);
  assert.equal(fgAgent.state, "running");

  // Even knowing the minted questionId for the mismatched workspace must fail with 409.
  const wrongWsQuestionId = (
    fgService as unknown as { publicId(kind: string, chatId: string, id: string): string }
  ).publicId("question", "chat-1", "esc-wrong-ws");
  await assert.rejects(
    () =>
      fgService.answerAgentQuestion(
        "device-q",
        "chat-1",
        fgAgent.agentId,
        wrongWsQuestionId,
        "Yes",
        { includeQuestions: true },
      ),
    hasCode("operation_stale", 409),
  );

  // Matching workspaceId on the foreground run projects pendingQuestion + state: "needs_attention".
  fgPending = [{ ...fgPending[0]!, workspaceId: "ws-1", summary: "Keep v1 endpoint?" }];
  const matchedRoster = await fgService.agentRoster("device-q", "chat-1", undefined, {
    includeQuestions: true,
  });
  assert.equal(matchedRoster.agents[0]?.state, "needs_attention");
  assert.equal(matchedRoster.agents[0]?.pendingQuestion?.summary, "Keep v1 endpoint?");
});

test("revision 75: agents:acceptance-v1 gates verifying milestone, activity, acceptanceStatus, and isolates rev <= 74 versionKey cache", async () => {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-acc-75",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-acc" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-acc-1",
        groupId: "group-acc-1",
        childId: "child-acc-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        generationId: "gen-acc",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Verify changes",
        taskPreview: "Edit files",
        state: "completed",
        activity: "Verifying work",
        modelId: "model-1",
        startedAt: 1_000,
        updatedAt: 3_000,
        finishedAt: 3_000,
        revision: 4,
        turns: 2,
        tools: 3,
        tokens: 800,
        milestones: ["reading", "verifying"],
        warnings: [],
        acceptanceStatus: "accepted",
      },
      {
        version: 2,
        runId: "run-acc-only-verifying",
        groupId: "group-acc-1",
        childId: "child-acc-2",
        chatId: "chat-1",
        workspaceId: "ws-1",
        generationId: "gen-acc",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Only verifying",
        taskPreview: "Edit files",
        state: "running",
        activity: "Verifying work",
        modelId: "model-1",
        startedAt: 1_100,
        updatedAt: 2_500,
        revision: 2,
        turns: 1,
        tools: 1,
        tokens: 200,
        milestones: ["verifying"],
        warnings: [],
        acceptanceStatus: "pending_review",
      },
    ],
  });

  // Rev <= 74 reader (includeAcceptance: false) NEVER sees acceptanceStatus or "verifying".
  const legacy = await service.agentRoster("dev-74", "chat-1", undefined, {
    includeBackground: true,
  });
  const legacyCompleted = legacy.agents.find((a) => a.label === "Verify changes")!;
  assert.equal(legacyCompleted.acceptanceStatus, undefined);
  assert.deepEqual(legacyCompleted.milestones, ["reading"]);
  assert.equal(legacyCompleted.activity, "Reading");
  const legacyOnlyVerifying = legacy.agents.find((a) => a.label === "Only verifying")!;
  assert.equal(legacyOnlyVerifying.acceptanceStatus, undefined);
  assert.equal(legacyOnlyVerifying.milestones, undefined);
  assert.equal(legacyOnlyVerifying.activity, undefined);

  // Rev 75 reader (includeAcceptance: true) receives verifying milestone + closed acceptanceStatus.
  const modern = await service.agentRoster("dev-75", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
  });
  assert.notEqual(modern.revision, legacy.revision);
  const modernCompleted = modern.agents.find((a) => a.label === "Verify changes")!;
  assert.equal(modernCompleted.acceptanceStatus, "accepted");
  assert.deepEqual(modernCompleted.milestones, ["reading", "verifying"]);
  assert.equal(modernCompleted.activity, "Verifying work");
  const modernOnlyVerifying = modern.agents.find((a) => a.label === "Only verifying")!;
  assert.equal(modernOnlyVerifying.acceptanceStatus, "pending_review");
  assert.deepEqual(modernOnlyVerifying.milestones, ["verifying"]);
  assert.equal(modernOnlyVerifying.activity, "Verifying work");

  // Re-reading legacy roster preserves its cached revision (versionKey isolated by :acceptance).
  const legacyAgain = await service.agentRoster("dev-74", "chat-1", undefined, {
    includeBackground: true,
  });
  assert.equal(legacyAgain.revision, legacy.revision);
});

test("revision 76: agents:custom-v1 gates sanitized agentName and isolates rev <= 75 versionKey cache", async () => {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-custom-76",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-1" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-custom-1",
        groupId: "group-1",
        generationId: "gen-1",
        childId: "child-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "reviewer",
        label: "Audit auth boundaries",
        taskPreview: "Review auth",
        state: "running",
        modelId: "claude-sonnet-4-6",
        startedAt: 1_000,
        updatedAt: 2_000,
        revision: 2,
        turns: 1,
        tools: 2,
        tokens: 300,
        milestones: ["reading"],
        warnings: [],
        agentName: "security-auditor",
      },
    ],
  });

  // Rev <= 75 reader (includeCustomAgents: false) NEVER sees agentName.
  const legacy = await service.agentRoster("dev-75", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
  });
  assert.equal(legacy.agents[0]?.agentName, undefined);

  // Rev 76 reader (includeCustomAgents: true) receives sanitized agentName with isolated cache key.
  const modern = await service.agentRoster("dev-76", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeCustomAgents: true,
  });
  assert.notEqual(modern.revision, legacy.revision);
  assert.equal(modern.agents[0]?.agentName, "security-auditor");

  const legacyAgain = await service.agentRoster("dev-75", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
  });
  assert.equal(legacyAgain.revision, legacy.revision);
});

test("revision 77: agents:usage-v1 gates modelLabel, effort, and usage and isolates rev <= 76 versionKey cache", async () => {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-usage-77",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-1" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-usage-1",
        groupId: "group-1",
        generationId: "gen-1",
        childId: "child-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Apply auth fix",
        taskPreview: "Implementer task",
        state: "completed",
        modelId: "claude-sonnet-4-6",
        thinkingLevel: "high",
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        revision: 3,
        turns: 2,
        tools: 4,
        tokens: 14200,
        milestones: ["reading", "composing"],
        warnings: [],
        usage: {
          inputTokens: 4200,
          outputTokens: 1200,
          cacheReadTokens: 8400,
          cacheWriteTokens: 400,
          turns: 2,
          estimatedCostUsd: 0.0215,
        },
      },
    ],
  });

  // Rev <= 76 reader (includeUsage: false) NEVER sees modelLabel, effort, or usage.
  const legacy = await service.agentRoster("dev-76", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeCustomAgents: true,
  });
  assert.equal(legacy.agents[0]?.modelLabel, undefined);
  assert.equal(legacy.agents[0]?.effort, undefined);
  assert.equal(legacy.agents[0]?.usage, undefined);

  // Rev 77 reader (includeUsage: true) receives modelLabel, effort, and usage with isolated cache key.
  const modern = await service.agentRoster("dev-77", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeCustomAgents: true,
    includeUsage: true,
  });
  assert.notEqual(modern.revision, legacy.revision);
  assert.equal(modern.agents[0]?.modelLabel, "claude-sonnet-4-6");
  assert.equal(modern.agents[0]?.effort, "high");
  assert.equal(modern.agents[0]?.usage?.turns, 2);
  assert.equal(modern.agents[0]?.usage?.estimatedCostUsd, 0.0215);

  const legacyAgain = await service.agentRoster("dev-76", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeCustomAgents: true,
  });
  assert.equal(legacyAgain.revision, legacy.revision);
});

test("revision 78: agents:watchdog-v1 gates closed watchdogStatus and isolates rev <= 77 versionKey cache", async () => {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-watchdog-78",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-1" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-watchdog-1",
        groupId: "group-1",
        generationId: "gen-1",
        childId: "child-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Verify auth fix",
        taskPreview: "Implementer task",
        state: "completed",
        modelId: "claude-sonnet-4-6",
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        revision: 4,
        turns: 2,
        tools: 4,
        tokens: 8200,
        milestones: ["reading", "verifying", "composing"],
        warnings: [],
        acceptanceStatus: "accepted",
        watchdogStatus: "passed",
      },
    ],
  });

  // Rev <= 77 reader (includeWatchdog: false) NEVER sees watchdogStatus.
  const legacy = await service.agentRoster("dev-77", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
  });
  assert.equal(legacy.agents[0]?.watchdogStatus, undefined);

  // Rev 78 reader (includeWatchdog: true) receives watchdogStatus with isolated :watchdog cache key.
  const modern = await service.agentRoster("dev-78", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
    includeWatchdog: true,
  });
  assert.notEqual(modern.revision, legacy.revision);
  assert.equal(modern.agents[0]?.watchdogStatus, "passed");

  const legacyAgain = await service.agentRoster("dev-77", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
  });
  assert.equal(legacyAgain.revision, legacy.revision);
  assert.equal(legacyAgain.agents[0]?.watchdogStatus, undefined);
});

test("revision 79: agents:workflows-v1 gates closed workflow summary and 4 workflow milestones while isolating rev <= 78 cache", async () => {
  const events = new ChatProgressEvents();
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-workflows-79",
    events,
    authorize: async (_deviceId, chatId) => ({ id: chatId, latestGenerationId: "gen-1" }),
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-wf-stage-0",
        groupId: "group-wf-1",
        generationId: "gen-1",
        childId: "child-wf-0",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Build API",
        taskPreview: "Implementer task",
        state: "completed",
        modelId: "claude-sonnet-4-6",
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        revision: 3,
        turns: 2,
        tools: 3,
        tokens: 5_000,
        milestones: ["workflow_started", "reading", "stage_completed"],
        warnings: [],
        workflow: {
          workflowId: "wf-internal-secret-id",
          workflowLabel: "Release Pipeline",
          laneId: "lane-api",
          laneLabel: "API Lane",
          laneIndex: 0,
          stageKey: "implement",
          stageIndex: 0,
          stageCount: 2,
          laneStatus: "completed",
          isolation: "lane-worktree",
        },
      },
      {
        version: 2,
        runId: "run-wf-stage-1",
        groupId: "group-wf-1",
        generationId: "gen-1",
        childId: "child-wf-1",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 0,
        role: "reviewer",
        label: "Review API",
        taskPreview: "Reviewer task",
        state: "stopped",
        activity: "Skipped: blocked",
        modelId: "claude-sonnet-4-6",
        startedAt: 2_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        revision: 1,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: ["stage_skipped"],
        warnings: [],
        workflow: {
          workflowId: "wf-internal-secret-id",
          workflowLabel: "Release Pipeline",
          laneId: "lane-api",
          laneLabel: "API Lane",
          laneIndex: 0,
          stageKey: "review",
          stageIndex: 1,
          stageCount: 2,
          laneStatus: "skipped",
          blockedByStageKey: "implement",
          skipReason: "Private local error text that must never cross Remote",
          isolation: "lane-worktree",
        },
      },
    ],
  });

  // Rev <= 78 reader (includeWorkflows: false) NEVER receives `workflow` or any of the 4 workflow milestones.
  const legacy = await service.agentRoster("dev-78", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
    includeWatchdog: true,
  });
  assert.equal(legacy.agents[0]?.workflow, undefined);
  assert.deepEqual(legacy.agents[0]?.milestones, ["reading"]);
  assert.equal(legacy.agents[1]?.workflow, undefined);
  assert.equal(legacy.agents[1]?.milestones, undefined);

  // Rev 79 reader (includeWorkflows: true) receives opaque workflowId, closed workflow metadata (without skipReason), and workflow milestones.
  const modern = await service.agentRoster("dev-79", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
    includeWatchdog: true,
    includeWorkflows: true,
  });
  assert.notEqual(modern.revision, legacy.revision);
  assert.ok(modern.agents[0]?.workflow);
  assert.notEqual(modern.agents[0]?.workflow?.workflowId, "wf-internal-secret-id");
  assert.equal(modern.agents[0]?.workflow?.workflowId, modern.agents[1]?.workflow?.workflowId);
  assert.deepEqual(modern.agents[0]?.milestones, [
    "workflow_started",
    "reading",
    "stage_completed",
  ]);
  assert.equal(modern.agents[1]?.workflow?.laneStatus, "skipped");
  assert.equal(modern.agents[1]?.workflow?.blockedByStageKey, "implement");
  assert.equal("skipReason" in (modern.agents[1]?.workflow ?? {}), false);
  assert.deepEqual(modern.agents[1]?.milestones, ["stage_skipped"]);

  // Cache isolation: rev <= 78 reader still sees its clean legacy revision with zero leakage.
  const legacyAgain = await service.agentRoster("dev-78", "chat-1", undefined, {
    includeBackground: true,
    includeAcceptance: true,
    includeUsage: true,
    includeWatchdog: true,
  });
  assert.equal(legacyAgain.revision, legacy.revision);
  assert.equal(legacyAgain.agents[0]?.workflow, undefined);
  assert.deepEqual(legacyAgain.agents[0]?.milestones, ["reading"]);
});

test("revision 80: agents:workflow-resume-v1 gates stage_reused & canResumeWorkflow with isolated cache and enforces pre-mutation TOCTOU re-auth on resumeWorkflow", async () => {
  const events = new ChatProgressEvents();
  const authCaps: string[] = [];
  const resumedCalls: Array<{ chatId: string; workflowId: string }> = [];
  const service = new AidenRemoteChatProgressService({
    instanceId: "inst-workflow-resume-80",
    events,
    authorize: async (_deviceId, chatId, capability) => {
      authCaps.push(capability);
      return { id: chatId, latestGenerationId: "gen-1" };
    },
    readTodo: async (chatId) => ({
      version: 1,
      chatId,
      availability: "ready",
      epoch: "e1",
      revision: 1,
      updatedAt: new Date(1_000).toISOString(),
      tasks: [],
    }),
    readAgents: async () => [
      {
        version: 2,
        runId: "run-wf-res-0",
        groupId: "group-wf-res-1",
        generationId: "gen-1",
        childId: "child-wf-res-0",
        chatId: "chat-1",
        workspaceId: "ws-1",
        depth: 1,
        execution: "foreground",
        context: "fresh",
        authorityRevision: 1,
        role: "implementer",
        label: "Build API",
        taskPreview: "Implementer task",
        state: "interrupted",
        modelId: "claude-sonnet-4-6",
        startedAt: 1_000,
        updatedAt: 2_000,
        finishedAt: 2_000,
        revision: 2,
        turns: 1,
        tools: 2,
        tokens: 1_500,
        milestones: ["workflow_started", "stage_reused"],
        warnings: [],
        workflow: {
          workflowId: "wf-internal-real-id",
          workflowLabel: "Release Pipeline",
          laneId: "lane-api",
          laneLabel: "API Lane",
          laneIndex: 0,
          stageKey: "implement",
          stageIndex: 0,
          stageCount: 2,
          laneStatus: "completed",
          isolation: "lane-worktree",
        },
        canResumeWorkflow: true,
      },
    ],
    resumeWorkflow: async (input) => {
      resumedCalls.push(input);
      return true;
    },
  });

  // Rev 79 reader (includeWorkflows: true, includeWorkflowResume: false) NEVER sees stage_reused or canResumeWorkflow.
  const rev79 = await service.agentRoster("dev-79", "chat-1", undefined, {
    includeWorkflows: true,
  });
  assert.equal(rev79.agents[0]?.canResumeWorkflow, undefined);
  assert.deepEqual(rev79.agents[0]?.milestones, ["workflow_started"]);

  // Rev 80 reader (includeWorkflows: true, includeWorkflowResume: true) sees stage_reused, canResumeWorkflow, and distinct cache revision.
  const rev80 = await service.agentRoster("dev-80", "chat-1", undefined, {
    includeWorkflows: true,
    includeWorkflowResume: true,
  });
  assert.notEqual(rev80.revision, rev79.revision);
  assert.equal(rev80.agents[0]?.canResumeWorkflow, true);
  assert.deepEqual(rev80.agents[0]?.milestones, ["workflow_started", "stage_reused"]);
  const publicWorkflowId = rev80.agents[0]!.workflow!.workflowId;
  assert.notEqual(publicWorkflowId, "wf-internal-real-id");

  // Rev 79 cache remains completely isolated.
  const rev79Again = await service.agentRoster("dev-79", "chat-1", undefined, {
    includeWorkflows: true,
  });
  assert.equal(rev79Again.revision, rev79.revision);
  assert.equal(rev79Again.agents[0]?.canResumeWorkflow, undefined);

  // resumeWorkflow maps opaque publicWorkflowId -> real workflowId and re-authorizes BEFORE mutation (2x).
  authCaps.length = 0;
  await service.resumeWorkflow("dev-80", "chat-1", publicWorkflowId, {
    includeWorkflows: true,
    includeWorkflowResume: true,
  });
  assert.deepEqual(resumedCalls, [{ chatId: "chat-1", workflowId: "wf-internal-real-id" }]);
  assert.equal(
    authCaps.filter((c) => c === "agents:workflow-resume-v1").length,
    2,
    "resumeWorkflow must authorize on entry and immediately before mutation (TOCTOU)",
  );

  // Rejects raw internal workflowId (never bypasses publicId mapping).
  await assert.rejects(
    () =>
      service.resumeWorkflow("dev-80", "chat-1", "wf-internal-real-id", {
        includeWorkflows: true,
        includeWorkflowResume: true,
      }),
    /unavailable/iu,
  );
});
