import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ServerResponse } from "node:http";
import test from "node:test";
import {
  AidenRemoteHostFeedService,
  createHostFeedBotSignalsCache,
  hostFeedBotSignals,
  type AidenRemoteHostFeedState,
} from "./aiden-remote-host-feed.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";
import { PeerEventFrames } from "./peer-transport.js";
import { PeerHostFeedCache } from "./peer-host-feed-cache.js";
import type { PeerRunEvent } from "../../renderer/shared/peer-host.js";
import type { AidenRemoteChatSummaryProjection } from "./aiden-remote-chats.js";
import type { HostRunSummary } from "./host-run-registry.js";
import type { BotSessionState } from "../../renderer/shared/bot-live.js";

/** In-memory SSE response: records frames and honours close/destroy. */
class RecordingResponse extends EventEmitter {
  status = 0;
  headers: Record<string, string> = {};
  body = "";
  destroyed = false;
  writableEnded = false;

  writeHead(status: number, headers: Record<string, string>): this {
    this.status = status;
    this.headers = headers;
    return this;
  }

  write(chunk: string): boolean {
    this.body += chunk;
    return true;
  }

  end(): this {
    this.writableEnded = true;
    this.emit("finish");
    return this;
  }

  destroy(): this {
    if (this.destroyed) return this;
    this.destroyed = true;
    this.emit("close");
    return this;
  }

  /** Every event frame; `id` is undefined for a frame that carries no SSE id. */
  frames(): Array<{ id: string | undefined; event: string; data: Record<string, unknown> }> {
    return this.body
      .split("\n\n")
      .filter((block) => block.length > 0 && !block.startsWith(":"))
      .map((block) => {
        const field = (name: string) =>
          block
            .split("\n")
            .find((line) => line.startsWith(`${name}: `))
            ?.slice(name.length + 2);
        return {
          id: field("id"),
          event: field("event")!,
          data: JSON.parse(field("data")!) as Record<string, unknown>,
        };
      });
  }

  asServerResponse(): ServerResponse {
    return this as unknown as ServerResponse;
  }
}

function summary(id: string, overrides: Partial<AidenRemoteChatSummaryProjection> = {}) {
  return {
    id,
    workspaceId: "workspace-1",
    title: `Chat ${id}`,
    titlePending: false,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(2_000).toISOString(),
    revision: `rev_${id}`,
    activity: "idle",
    ...overrides,
  } as AidenRemoteChatSummaryProjection;
}

function workspace(id: string, name = "Project") {
  return {
    id,
    name,
    permission: "ask" as const,
    memoryEnabled: true,
    hasFolder: true,
    isManagedWorktree: false,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(2_000).toISOString(),
    revision: `rev_${id}`,
    repository: { canonicalKey: "github.com/example/aiden", relativePath: "" },
  };
}

function run(
  runId: string,
  chatId: string,
  state: HostRunSummary["state"] = "working",
): HostRunSummary {
  return {
    runId,
    chatId,
    origin: "renderer",
    state,
    startedAt: new Date(1_000).toISOString(),
    updatedAt: new Date(1_000).toISOString(),
    lastSequence: 1,
    pendingApprovalIds: [],
    pendingQuestionIds: [],
  };
}

const desktop = (id: string, extra: AidenRemoteCapability[] = []) => ({
  id,
  capabilities: new Set<AidenRemoteCapability>(["host:events", ...extra]),
});

function harness(
  options: {
    maxEvents?: number;
    maxBytes?: number;
    heartbeatMs?: number;
    debounceMs?: number;
    snapshotChunkBytes?: number;
    attentionSummary?: (runId: string) => string | undefined;
    liveRuns?: () => readonly HostRunSummary[];
  } = {},
) {
  const state: { current: AidenRemoteHostFeedState; reads: number } = {
    current: {
      summaries: [summary("chat-1")],
      botChatIds: new Set(["bot-chat-1"]),
      workspaces: [workspace("workspace-1")],
      bots: [{ id: "bot-1", name: "Planner" }],
    },
    reads: 0,
  };
  /** When set, the next read captures the state, then waits for `release()`. */
  const gate: { hold: boolean; started?: () => void; release?: () => void } = { hold: false };
  const feed = new AidenRemoteHostFeedService({
    source: {
      read: async () => {
        state.reads += 1;
        const captured = state.current;
        if (gate.hold) {
          gate.hold = false;
          await new Promise<void>((resolve) => {
            gate.release = resolve;
            gate.started?.();
          });
        }
        return captured;
      },
    },
    now: () => 5_000,
    epoch: "epoch_feed_01",
    // Refreshes are driven explicitly; the debounce never fires inside a test.
    debounceMs: 60_000,
    ...options,
  });
  /** Hold the next source read; resolves once that read has captured its state. */
  const holdNextRead = () =>
    new Promise<void>((resolve) => {
      gate.hold = true;
      gate.started = resolve;
    });
  return { feed, state, holdNextRead, releaseRead: () => gate.release?.() };
}

async function open(
  feed: AidenRemoteHostFeedService,
  device: ReturnType<typeof desktop>,
  cursor?: string,
) {
  const response = new RecordingResponse();
  await feed.open(device, cursor, response.asServerResponse());
  return response;
}

test("a new subscriber receives a snapshot, then upserts, removals and run states in order", async () => {
  const { feed, state } = harness();
  const response = await open(feed, desktop("device-a"));
  try {
    assert.equal(response.status, 200);
    const [snapshot] = response.frames();
    assert.equal(snapshot!.event, "snapshot");
    assert.equal(snapshot!.id, "epoch_feed_01:0");
    assert.deepEqual(
      { ...snapshot!.data, timestamp: undefined },
      {
        protocolVersion: 1,
        streamId: "host",
        sequence: 0,
        timestamp: undefined,
        type: "snapshot",
        terminal: false,
        payload: {
          epoch: "epoch_feed_01",
          sequence: 0,
          summaries: [summary("chat-1")],
          workspaces: [workspace("workspace-1")],
          bots: [],
        },
      },
    );

    state.current = {
      ...state.current,
      summaries: [summary("chat-1", { title: "Renamed", unread: true }), summary("chat-2")],
      workspaces: [],
    };
    feed.noteRun(run("run-1", "chat-1"), false);
    await feed.refresh();

    const live = response.frames().slice(1);
    assert.deepEqual(
      live.map((frame) => [frame.id, frame.event]),
      [
        ["epoch_feed_01:1", "chat.upsert"],
        ["epoch_feed_01:2", "chat.upsert"],
        ["epoch_feed_01:3", "workspace.remove"],
        ["epoch_feed_01:4", "run.state"],
      ],
    );
    assert.equal((live[0]!.data.payload as { title: string }).title, "Renamed");
    assert.deepEqual(live[2]!.data.payload, { id: "workspace-1" });
    assert.deepEqual(live[3]!.data.payload, {
      chatId: "chat-1",
      runId: "run-1",
      state: "working",
      unread: true,
    });
    assert.deepEqual(
      live.map((frame) => frame.data.sequence),
      [1, 2, 3, 4],
    );
  } finally {
    feed.close();
  }
});

test("Last-Event-ID resumes after the last delivered event without a snapshot", async () => {
  const { feed, state } = harness();
  try {
    await feed.refresh();
    for (const id of ["chat-2", "chat-3", "chat-4"]) {
      state.current = { ...state.current, summaries: [...state.current.summaries, summary(id)] };
      feed.invalidate();
      await feed.refresh();
    }
    assert.equal(feed.sequence, 3);

    const resumed = await open(feed, desktop("device-a"), "epoch_feed_01:1");
    assert.deepEqual(
      resumed
        .frames()
        .map((frame) => [frame.id, frame.event, (frame.data.payload as { id: string }).id]),
      [
        ["epoch_feed_01:2", "chat.upsert", "chat-3"],
        ["epoch_feed_01:3", "chat.upsert", "chat-4"],
      ],
    );

    const current = await open(feed, desktop("device-b"), "epoch_feed_01:3");
    assert.deepEqual(current.frames(), []);
  } finally {
    feed.close();
  }
});

test("a cursor behind retention, from another epoch, malformed or ahead gets a fresh snapshot", async () => {
  const { feed, state } = harness({ maxEvents: 2 });
  try {
    await feed.refresh();
    for (const id of ["chat-2", "chat-3", "chat-4", "chat-5"]) {
      state.current = { ...state.current, summaries: [...state.current.summaries, summary(id)] };
      feed.invalidate();
      await feed.refresh();
    }
    assert.equal(feed.sequence, 4);

    for (const cursor of ["epoch_feed_01:1", "other_epoch:3", "not-a-cursor", "epoch_feed_01:99"]) {
      const response = await open(feed, desktop(`device-${cursor}`), cursor);
      const frames = response.frames();
      assert.equal(frames.length, 1, cursor);
      assert.equal(frames[0]!.event, "snapshot", cursor);
      assert.equal(frames[0]!.id, "epoch_feed_01:4", cursor);
      assert.equal((frames[0]!.data.payload as { summaries: unknown[] }).summaries.length, 5);
    }

    // The oldest retained cursor still replays.
    const replay = await open(feed, desktop("device-replay"), "epoch_feed_01:2");
    assert.deepEqual(
      replay.frames().map((frame) => frame.event),
      ["chat.upsert", "chat.upsert"],
    );
  } finally {
    feed.close();
  }
});

test("a byte budget overflow also forces a snapshot instead of a partial replay", async () => {
  const { feed, state } = harness({ maxBytes: 2_000 });
  try {
    await feed.refresh();
    for (let index = 0; index < 6; index += 1) {
      state.current = {
        ...state.current,
        summaries: [summary("chat-1", { title: `${"x".repeat(400)}${index}` })],
      };
      feed.invalidate();
      await feed.refresh();
    }
    const response = await open(feed, desktop("device-a"), "epoch_feed_01:1");
    assert.deepEqual(
      response.frames().map((frame) => frame.event),
      ["snapshot"],
    );
  } finally {
    feed.close();
  }
});

test("a run-state backlog nobody drained moves every reader onto a snapshot", async () => {
  const { feed } = harness({ maxEvents: 3 });
  try {
    await feed.refresh();
    const before = feed.sequence;
    for (let index = 0; index < 5; index += 1) feed.noteRun(run(`run-${index}`, "chat-1"), false);
    const response = await open(feed, desktop("device-a"), `epoch_feed_01:${before}`);
    assert.equal(response.frames()[0]!.event, "snapshot");
  } finally {
    feed.close();
  }
});

test("Bots and Bot-chat run states reach only devices that also hold bot:read", async () => {
  const { feed, state } = harness();
  const plain = await open(feed, desktop("device-plain"));
  const botAware = await open(feed, desktop("device-bots", ["bot:read"]));
  try {
    assert.deepEqual((plain.frames()[0]!.data.payload as { bots: unknown[] }).bots, []);
    assert.deepEqual((botAware.frames()[0]!.data.payload as { bots: unknown[] }).bots, [
      { id: "bot-1", name: "Planner" },
    ]);

    state.current = { ...state.current, bots: [{ id: "bot-1", name: "Renamed" }] };
    feed.noteRun(run("run-bot", "bot-chat-1", "needs_approval"), false);
    feed.noteRun(run("run-plain", "chat-1", "done"), false);
    // A chat outside every projection (assistant workspace, deleted) is never announced.
    feed.noteRun(run("run-hidden", "chat-unknown"), false);
    await feed.refresh();

    assert.deepEqual(
      plain
        .frames()
        .slice(1)
        .map((frame) => [frame.event, (frame.data.payload as { runId?: string }).runId]),
      [["run.state", "run-plain"]],
    );
    assert.deepEqual(
      botAware
        .frames()
        .slice(1)
        .map((frame) => [frame.event, (frame.data.payload as { runId?: string }).runId]),
      [
        ["bot.upsert", undefined],
        ["run.state", "run-bot"],
        ["run.state", "run-plain"],
      ],
    );
  } finally {
    feed.close();
  }
});

test("a paused Bot reads as paused only on desktops that hold bot:handoffs", async () => {
  const { feed, state } = harness();
  const idle = { id: "bot-1", name: "Planner", sessionState: "idle" };
  state.current = { ...state.current, bots: [idle], handoffBots: [idle] };
  const legacy = await open(feed, desktop("device-legacy", ["bot:read"]));
  const holderDevice = {
    ...desktop("device-holder", ["bot:read", "bot:handoffs"]),
    botHandoffs: true,
  };
  const holder = await open(feed, holderDevice);
  const botEvents = (response: RecordingResponse) =>
    response
      .frames()
      .slice(1)
      .map((frame) => [frame.event, frame.data.payload]);
  const lastId = (response: RecordingResponse) => response.frames().slice(-1)[0]!.id;
  try {
    const beforePause = lastId(holder);
    state.current = {
      ...state.current,
      bots: [{ ...idle, sessionState: "unavailable" }],
      handoffBots: [{ ...idle, sessionState: "paused", paused: true }],
    };
    feed.invalidate();
    await feed.refresh();
    assert.deepEqual(botEvents(legacy), [["bot.upsert", { ...idle, sessionState: "unavailable" }]]);
    assert.deepEqual(botEvents(holder), [
      ["bot.upsert", { ...idle, sessionState: "paused", paused: true }],
    ]);

    // A Bot both audiences read alike is one change for each, not two.
    const renamed = { ...idle, name: "Renamed" };
    state.current = { ...state.current, bots: [renamed], handoffBots: [renamed] };
    feed.invalidate();
    await feed.refresh();
    assert.deepEqual(botEvents(legacy).slice(1), [["bot.upsert", renamed]]);
    assert.deepEqual(botEvents(holder).slice(1), [["bot.upsert", renamed]]);

    // A holder resuming from before the pause replays only its own rows.
    const resumed = await open(feed, holderDevice, beforePause);
    assert.deepEqual(
      resumed.frames().map((frame) => [frame.event, frame.data.payload]),
      botEvents(holder),
    );

    state.current = {
      ...state.current,
      bots: [{ ...renamed, sessionState: "unavailable" }],
      handoffBots: [{ ...renamed, sessionState: "paused", paused: true }],
    };
    feed.invalidate();
    await feed.refresh();
    const snapshotBots = (response: RecordingResponse) =>
      (response.frames()[0]!.data.payload as { bots: unknown[] }).bots;
    assert.deepEqual(snapshotBots(await open(feed, holderDevice)), [
      { ...renamed, sessionState: "paused", paused: true },
    ]);
    assert.deepEqual(snapshotBots(await open(feed, desktop("device-legacy-2", ["bot:read"]))), [
      { ...renamed, sessionState: "unavailable" },
    ]);

    state.current = { ...state.current, bots: [], handoffBots: [] };
    feed.invalidate();
    await feed.refresh();
    assert.deepEqual(botEvents(legacy).slice(-1)[0], ["bot.remove", { id: "bot-1" }]);
    assert.deepEqual(botEvents(holder).slice(-1)[0], ["bot.remove", { id: "bot-1" }]);
    assert.equal(botEvents(holder).filter(([event]) => event === "bot.remove").length, 1);
  } finally {
    feed.close();
  }
});

test("a desktop that gains bot:handoffs on reconnect gets a fresh snapshot instead of replaying its old Bot rows", async () => {
  const { feed, state } = harness();
  const bot = { id: "bot-1", name: "Planner" };
  state.current = {
    ...state.current,
    bots: [{ ...bot, sessionState: "unavailable" }],
    handoffBots: [{ ...bot, sessionState: "paused", paused: true }],
  };
  const legacyDevice = desktop("device-1", ["bot:read"]);
  const first = await open(feed, legacyDevice);
  const cursor = first.frames().slice(-1)[0]!.id;
  try {
    // The same desktop reconnects holding bot:handoffs, with the cursor it kept; the Bot hasn't changed.
    const upgradedDevice = {
      ...desktop("device-1", ["bot:read", "bot:handoffs"]),
      botHandoffs: true,
    };
    const upgraded = await open(feed, upgradedDevice, cursor);
    const frames = upgraded.frames();
    assert.equal(frames[0]!.event, "snapshot");
    assert.deepEqual((frames[0]!.data.payload as { bots: unknown[] }).bots, [
      { ...bot, sessionState: "paused", paused: true },
    ]);

    // That snapshot never fully arrived, so the desktop kept its old cursor: trying again still snapshots.
    const retried = (await open(feed, upgradedDevice, cursor)).frames();
    assert.equal(retried[0]?.event, "snapshot");
    assert.deepEqual((retried[0]!.data.payload as { bots: unknown[] }).bots, [
      { ...bot, sessionState: "paused", paused: true },
    ]);

    // Back without it, the cursor from the holder's snapshot doesn't replay either.
    const back = await open(feed, legacyDevice, retried.slice(-1)[0]!.id);
    assert.deepEqual((back.frames()[0]!.data.payload as { bots: unknown[] }).bots, [
      { ...bot, sessionState: "unavailable" },
    ]);

    // A cursor kept on the same rows still resumes without a snapshot.
    const resumed = await open(feed, legacyDevice, back.frames().slice(-1)[0]!.id);
    assert.equal(
      resumed.frames().some((frame) => frame.event === "snapshot"),
      false,
    );
  } finally {
    feed.close();
  }
});

test("revocation closes only the revoked device's feeds", async () => {
  const { feed, state } = harness();
  const revoked = await open(feed, desktop("device-revoked"));
  const second = await open(feed, desktop("device-revoked"));
  const kept = await open(feed, desktop("device-kept"));
  try {
    feed.revokeDevice("device-revoked");
    assert.equal(revoked.destroyed, true);
    assert.equal(second.destroyed, true);
    assert.equal(kept.destroyed, false);

    state.current = { ...state.current, summaries: [summary("chat-1"), summary("chat-2")] };
    feed.invalidate();
    await feed.refresh();
    assert.deepEqual(
      kept
        .frames()
        .slice(1)
        .map((frame) => frame.event),
      ["chat.upsert"],
    );
    assert.equal(revoked.frames().length, 1);
  } finally {
    feed.close();
  }
});

test("an unchanged host costs one transcript-free read per refresh and emits nothing", async () => {
  const { feed, state } = harness();
  const response = await open(feed, desktop("device-a"));
  try {
    const reads = state.reads;
    feed.invalidate();
    await feed.refresh();
    assert.equal(state.reads, reads + 1);
    assert.equal(response.frames().length, 1);
    // Without an invalidation there is nothing to re-read.
    await feed.refresh();
    assert.equal(state.reads, reads + 1);
  } finally {
    feed.close();
  }
});

test("an idle feed sends heartbeat comments", async () => {
  const { feed } = harness({ heartbeatMs: 5 });
  const response = await open(feed, desktop("device-a"));
  try {
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.match(response.body, /\n\n: heartbeat\n\n/u);
  } finally {
    feed.close();
  }
});

async function eventually(check: () => boolean, label: string): Promise<void> {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (check()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  assert.fail(`timed out waiting for ${label}`);
}

test("a revocation that lands while a feed is opening refuses the subscription", async () => {
  const { feed, state, holdNextRead, releaseRead } = harness();
  let revoked = false;
  const admit = () => {
    if (revoked)
      throw new AidenRemoteServiceError("credential_revoked", "This device was revoked.", 403);
  };
  const response = new RecordingResponse();
  const reading = holdNextRead();
  const opening = feed.open(desktop("device-a"), undefined, response.asServerResponse(), admit);
  await reading;
  // Revocation completes, cleanup included, before the opening read returns.
  revoked = true;
  feed.revokeDevice("device-a");
  releaseRead();
  await assert.rejects(
    opening,
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "credential_revoked",
  );
  assert.equal(response.status, 0);
  assert.equal(response.body, "");

  state.current = { ...state.current, summaries: [summary("chat-1"), summary("chat-2")] };
  feed.invalidate();
  await feed.refresh();
  assert.equal(response.body, "");
});

test("a client that disconnects during the opening read leaves no subscriber reading the host", async () => {
  const { feed, state, holdNextRead, releaseRead } = harness({ debounceMs: 1 });
  try {
    const response = new RecordingResponse();
    const reading = holdNextRead();
    const opening = feed.open(desktop("device-a"), undefined, response.asServerResponse());
    await reading;
    response.destroy();
    releaseRead();
    await opening;
    assert.equal(response.status, 0, "nothing is written to the dropped client");
    const reads = state.reads;
    state.current = { ...state.current, summaries: [summary("chat-1"), summary("chat-2")] };
    feed.invalidate();
    await new Promise((resolve) => setTimeout(resolve, 30));
    assert.equal(state.reads, reads, "with no live subscriber, changes are not re-read");
  } finally {
    feed.close();
  }
});

test("a change signalled during the opening read reaches the new subscriber", async () => {
  const { feed, state, holdNextRead, releaseRead } = harness({ debounceMs: 1 });
  const response = new RecordingResponse();
  const reading = holdNextRead();
  const opening = feed.open(desktop("device-a"), undefined, response.asServerResponse());
  await reading;
  // The read already captured the old state; this change arrives while it is suspended.
  state.current = { ...state.current, summaries: [summary("chat-1", { title: "Renamed" })] };
  feed.invalidate();
  releaseRead();
  await opening;
  try {
    await eventually(
      () => response.frames().some((frame) => frame.event === "chat.upsert"),
      "chat.upsert",
    );
    const [snapshot, upsert] = response.frames();
    assert.equal(snapshot!.event, "snapshot");
    assert.equal(
      (snapshot!.data.payload as { summaries: Array<{ title: string }> }).summaries[0]!.title,
      "Chat chat-1",
    );
    assert.equal((upsert!.data.payload as { title: string }).title, "Renamed");
  } finally {
    feed.close();
  }
});

test("a large host snapshot arrives as bounded frames that reassemble every row", async () => {
  const { feed, state } = harness();
  const ids = Array.from({ length: 4_000 }, (_, index) => `chat-${String(index).padStart(4, "0")}`);
  state.current = {
    ...state.current,
    summaries: ids.map((id) =>
      summary(id, { title: `${id} `.padEnd(50, "t"), revision: "a".repeat(40) }),
    ),
  };
  const response = await open(feed, desktop("device-a", ["bot:read"]));
  try {
    assert.ok(
      Buffer.byteLength(response.body) > 1_048_576,
      "the host is larger than one SSE frame",
    );

    // The real peer reader enforces the 1 MiB frame limit and accepts every frame.
    const reader = new PeerEventFrames();
    const raw: string[] = [];
    reader.push(
      Buffer.from(response.body),
      (frame) => raw.push(frame),
      () => {},
    );
    const frames = response.frames();
    assert.equal(raw.length, frames.length);
    assert.ok(frames.length > 1);
    assert.ok(frames.every((frame) => frame.event === "snapshot"));

    const partial = frames.slice(0, -1);
    const final = frames[frames.length - 1]!;
    // Only the final frame moves Last-Event-ID, so an interrupted snapshot is retried whole.
    assert.ok(
      partial.every(
        (frame) =>
          frame.id === undefined && (frame.data.payload as { partial?: boolean }).partial === true,
      ),
    );
    assert.equal(final.id, "epoch_feed_01:0");
    assert.equal((final.data.payload as { partial?: boolean }).partial, undefined);

    const merged = {
      summaries: [] as Array<{ id: string }>,
      workspaces: [] as Array<{ id: string }>,
      bots: [] as Array<{ id: string }>,
    };
    for (const frame of frames) {
      const payload = frame.data.payload as typeof merged & { epoch: string; sequence: number };
      assert.equal(payload.epoch, "epoch_feed_01");
      assert.equal(payload.sequence, 0);
      merged.summaries.push(...payload.summaries);
      merged.workspaces.push(...payload.workspaces);
      merged.bots.push(...payload.bots);
    }
    assert.deepEqual(
      merged.summaries.map((item) => item.id),
      ids,
    );
    assert.deepEqual(
      merged.workspaces.map((item) => item.id),
      ["workspace-1"],
    );
    assert.deepEqual(
      merged.bots.map((item) => item.id),
      ["bot-1"],
    );
  } finally {
    feed.close();
  }
});

test("a waiting run's ask reaches only runs:observe desktops, clipped, and only while it waits", async () => {
  const asks = new Map<string, string>([
    ["run-ask", `Allow   writing\n${"x".repeat(400)}`],
    ["run-busy", "Should not leak"],
  ]);
  const { feed } = harness({ attentionSummary: (runId) => asks.get(runId) });
  const plain = await open(feed, desktop("device-plain"));
  const observer = await open(feed, desktop("device-observer", ["runs:observe"]));
  try {
    feed.noteRun(run("run-ask", "chat-1", "needs_approval"), false);
    feed.noteRun(run("run-busy", "chat-1", "working"), false);
    await feed.refresh();

    const runStates = (response: RecordingResponse) =>
      response
        .frames()
        .filter((frame) => frame.event === "run.state")
        .map((frame) => frame.data.payload as Record<string, unknown>);
    assert.deepEqual(
      runStates(plain).map((payload) => [payload.runId, "attentionSummary" in payload]),
      [
        ["run-ask", false],
        ["run-busy", false],
      ],
    );
    const [ask, busy] = runStates(observer);
    assert.equal(ask!.runId, "run-ask");
    const summaryText = ask!.attentionSummary as string;
    assert.ok(summaryText.length <= 200, `clipped to 200 characters, got ${summaryText.length}`);
    assert.ok(summaryText.startsWith("Allow writing x"), "whitespace collapses onto one line");
    assert.equal(busy!.runId, "run-busy");
    assert.equal("attentionSummary" in busy!, false);

    // A replay from the cursor before the ask keeps each device's own view.
    const cursor = observer.frames()[0]!.id;
    const replayPlain = await open(feed, desktop("device-plain"), cursor);
    const replayObserver = await open(feed, desktop("device-observer", ["runs:observe"]), cursor);
    assert.equal("attentionSummary" in runStates(replayPlain)[0]!, false);
    assert.equal(runStates(replayObserver)[0]!.attentionSummary, summaryText);
  } finally {
    feed.close();
  }
});

test("a run already waiting when an observer connects reaches it after the snapshot, and no other device", async () => {
  const live: HostRunSummary[] = [
    run("run-ask", "chat-1", "needs_approval"),
    run("run-busy", "chat-1", "working"),
    run("run-bot-ask", "bot-chat-1", "needs_input"),
    run("run-hidden", "chat-unknown", "needs_approval"),
  ];
  const asks = new Map([
    ["run-ask", "Allow writing notes.md"],
    ["run-bot-ask", "Which branch?"],
  ]);
  const { feed } = harness({ attentionSummary: (runId) => asks.get(runId), liveRuns: () => live });
  const runStates = (response: RecordingResponse) =>
    response
      .frames()
      .filter((frame) => frame.event === "run.state")
      .map((frame) => frame.data.payload as Record<string, unknown>);
  try {
    // The runs went waiting before anyone subscribed: no journal entry holds them.
    const plain = await open(feed, desktop("device-plain"));
    const observer = await open(feed, desktop("device-observer", ["runs:observe"]));
    const botObserver = await open(
      feed,
      desktop("device-bot-observer", ["runs:observe", "bot:read"]),
    );

    assert.deepEqual(runStates(plain), []);
    assert.equal(observer.frames()[0]!.event, "snapshot");
    assert.deepEqual(runStates(observer), [
      {
        chatId: "chat-1",
        runId: "run-ask",
        state: "needs_approval",
        unread: false,
        attentionSummary: "Allow writing notes.md",
      },
    ]);
    assert.deepEqual(
      runStates(botObserver).map((payload) => [payload.runId, payload.attentionSummary]),
      [
        ["run-ask", "Allow writing notes.md"],
        ["run-bot-ask", "Which branch?"],
      ],
    );

    // A paired desktop's feed cache applies them on top of the snapshot.
    const cache = new PeerHostFeedCache("host-1");
    for (const frame of observer.frames()) cache.apply(frame.data as unknown as PeerRunEvent);
    assert.equal(cache.runForChat("chat-1")?.attentionSummary, "Allow writing notes.md");

    // Another device resuming past those sequences never reads them, and its
    // own later events still arrive.
    const cursor = plain.frames()[0]!.id;
    feed.noteRun(run("run-busy", "chat-1", "done"), false);
    await feed.refresh();
    const resumed = await open(feed, desktop("device-plain"), cursor);
    assert.deepEqual(
      runStates(resumed).map((payload) => [
        payload.runId,
        payload.state,
        "attentionSummary" in payload,
      ]),
      [["run-busy", "done", false]],
    );
  } finally {
    feed.close();
  }
});

test("an observer's waiting-run announcements never push a cursor taken at the snapshot out of the journal", async () => {
  const live = Array.from({ length: 20 }, (_, index) =>
    run(`run-ask-${index}`, "chat-1", "needs_approval"),
  );
  const ask = "Allow writing the release notes and the migration guide for this change. ".repeat(3);
  const { feed } = harness({ maxBytes: 4_000, attentionSummary: () => ask, liveRuns: () => live });
  const runStates = (response: RecordingResponse) =>
    response.frames().filter((frame) => frame.event === "run.state");
  try {
    const plain = await open(feed, desktop("device-plain"));
    const cursor = plain.frames()[0]!.id;
    const observer = await open(feed, desktop("device-observer", ["runs:observe"]));

    // The observer learns of some waiting runs, but not so many bytes that
    // the shared journal has to drop anything.
    const announced = runStates(observer).length;
    assert.ok(announced > 0 && announced < live.length, `announced ${announced}`);

    // The other device resumes where it was instead of starting over.
    const resumed = await open(feed, desktop("device-plain"), cursor);
    assert.deepEqual(
      resumed.frames().filter((frame) => frame.event === "snapshot"),
      [],
    );
  } finally {
    feed.close();
  }
});

test("a Bot row's Inbox signals hold only what its live summary says", () => {
  const idle = {
    state: { kind: "idle" } as BotSessionState,
    needsYou: false,
    lastReplyAt: null as number | null,
  };
  const read = { summarized: true };
  assert.deepEqual(
    hostFeedBotSignals(undefined),
    {},
    "an unread summary says nothing, not even that the Bot is empty",
  );
  assert.deepEqual(
    hostFeedBotSignals(idle),
    read,
    "a Bot with no message yet is still marked summarized",
  );
  assert.deepEqual(hostFeedBotSignals({ ...idle, needsYou: true, lastReplyAt: 3_000 }), {
    needsYou: true,
    lastReplyAt: new Date(3_000).toISOString(),
    ...read,
  });
  for (const kind of ["interrupted", "model_error"]) {
    assert.deepEqual(
      hostFeedBotSignals({ ...idle, state: { kind } as BotSessionState }),
      { failed: true, ...read },
      kind,
    );
  }
  assert.deepEqual(
    hostFeedBotSignals({ ...idle, lastReplyAt: -1 }),
    read,
    "a negative time is unknown",
  );
  assert.deepEqual(
    hostFeedBotSignals({ ...idle, lastReplyAt: 1.5 }),
    read,
    "a fractional time is unknown",
  );
});

test("a refresh reads again only the Bots whose own change arrived, and never keeps a failed or overtaken read", async () => {
  const reads = new Map<string, number>();
  const replies = new Map<string, number>([
    ["a", 1_000],
    ["b", 2_000],
  ]);
  let failNext: string | undefined;
  let hold: { botId: string; release: () => void } | undefined;
  const cache = createHostFeedBotSignalsCache({
    summary: async (botId) => {
      reads.set(botId, (reads.get(botId) ?? 0) + 1);
      if (failNext === botId) {
        failNext = undefined;
        throw Object.assign(new Error("busy"), { code: "EBUSY" });
      }
      const lastReplyAt = replies.get(botId) ?? null;
      if (hold?.botId === botId)
        await new Promise<void>((resolve) => {
          hold!.release = resolve;
        });
      return { state: { kind: "idle" } as BotSessionState, needsYou: false, lastReplyAt };
    },
  });
  const bots = [{ id: "a" }, { id: "b" }];
  const replyOf = async (botId: string) => (await cache.signals(bots)).get(botId)?.lastReplyAt;

  assert.equal(await replyOf("a"), new Date(1_000).toISOString());
  await cache.signals(bots);
  await cache.signals(bots);
  assert.deepEqual(Object.fromEntries(reads), { a: 1, b: 1 }, "unchanged Bots are not read again");

  replies.set("a", 5_000);
  assert.equal(
    await replyOf("a"),
    new Date(1_000).toISOString(),
    "kept until the Bot itself changes",
  );
  cache.invalidate("a");
  assert.equal(await replyOf("a"), new Date(5_000).toISOString());
  assert.deepEqual(Object.fromEntries(reads), { a: 2, b: 1 }, "only the changed Bot is read again");

  cache.invalidate();
  await cache.signals(bots);
  assert.deepEqual(
    Object.fromEntries(reads),
    { a: 3, b: 2 },
    "a change naming no Bot reads every Bot",
  );

  cache.invalidate("b");
  failNext = "b";
  assert.deepEqual(
    (await cache.signals(bots)).get("b"),
    {},
    "a failed read sends the row without signals",
  );
  assert.equal(await replyOf("b"), new Date(2_000).toISOString(), "and is read again next refresh");

  cache.invalidate("a");
  hold = { botId: "a", release: () => undefined };
  const overtaken = cache.signals(bots);
  await new Promise((resolve) => setImmediate(resolve));
  replies.set("a", 9_000);
  cache.invalidate("a");
  hold.release();
  hold = undefined;
  assert.equal((await overtaken).get("a")?.lastReplyAt, new Date(5_000).toISOString());
  assert.equal(
    await replyOf("a"),
    new Date(9_000).toISOString(),
    "a read a change overtook is not kept",
  );
});

test("a Bot row's preview is the host's own row line, as one plain line a paired Mac can trust", async () => {
  const { parseAidenRemoteHostFeedBot } = await import("./aiden-remote-protocol.js");
  const idle = {
    state: { kind: "idle" } as BotSessionState,
    needsYou: false,
    lastReplyAt: null as number | null,
  };
  assert.deepEqual(
    hostFeedBotSignals({ ...idle, preview: null }),
    { summarized: true },
    "no preview, no key",
  );
  assert.deepEqual(
    hostFeedBotSignals({ ...idle, preview: "  \n " }),
    { summarized: true },
    "a blank preview sends no key",
  );
  assert.equal(
    hostFeedBotSignals({ ...idle, preview: "Release moved\nto Friday" }).preview,
    "Release moved to Friday",
  );
  const long = hostFeedBotSignals({ ...idle, preview: `${"word ".repeat(60)}\u202Eend` }).preview!;
  assert.equal(Array.from(long).length, 140);
  assert.ok(long.endsWith("…"));
  // Whatever the transcript held, the row it makes passes the contract's own check.
  const row = {
    id: "bot_1",
    name: "Scout",
    purpose: "",
    health: "ready",
    revision: "r1",
    avatar: { semantic: { version: 1, shape: "orb", color: "rose" } },
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: "2026-11-01T00:00:00.000Z",
  };
  for (const preview of [
    "\u0000\u0007bell",
    "tab\there",
    `${"😀".repeat(200)}`,
    "\u2028para\u2029graph",
    "\u200Bzero width",
  ]) {
    assert.doesNotThrow(
      () => parseAidenRemoteHostFeedBot({ ...row, ...hostFeedBotSignals({ ...idle, preview }) }),
      JSON.stringify(preview),
    );
  }
});

test("host feed diff skips serialization when identical summary object references repeat", async () => {
  const { feed, state } = harness();
  const rowA = summary("chat-a");
  const rowB = summary("chat-b");
  state.current = {
    summaries: [rowA, rowB],
    botChatIds: new Set(),
    workspaces: [workspace("workspace-1")],
    bots: [],
  };
  const client = await open(feed, desktop("device-a"));
  try {
    // Re-publish exact same row references and verify zero diff events are emitted.
    state.current = {
      ...state.current,
      summaries: [rowA, rowB],
    };
    feed.invalidate();
    await feed.refresh();
    assert.equal(client.frames().length, 1);

    // Mutating one row emits only its upsert, skipping the unchanged row reference.
    state.current = {
      ...state.current,
      summaries: [summary("chat-a", { title: "Updated A" }), rowB],
    };
    feed.invalidate();
    await feed.refresh();
    const upserts = client
      .frames()
      .slice(1)
      .filter((frame) => frame.event === "chat.upsert");
    assert.equal(upserts.length, 1);
    assert.equal((upserts[0]!.data.payload as { title: string }).title, "Updated A");
  } finally {
    feed.close();
  }
});

test("bot live summary cache serves signals, needsYou, and recency from one read per Bot and updates immediately on invalidation", async () => {
  const reads = new Map<string, number>();
  const state = new Map<
    string,
    {
      needsYou: boolean;
      updatedAt: number | null;
      lastReplyAt: number | null;
      lastTurnEnd?: "failed" | "stopped";
      preview: string | null;
    }
  >([
    [
      "bot-1",
      {
        needsYou: true,
        updatedAt: Date.UTC(2026, 7, 18, 12, 0, 0),
        lastReplyAt: Date.UTC(2026, 7, 18, 12, 0, 0),
        lastTurnEnd: "failed",
        preview: "Needs your approval",
      },
    ],
    [
      "bot-2",
      {
        needsYou: false,
        updatedAt: Date.UTC(2026, 7, 18, 11, 0, 0),
        lastReplyAt: Date.UTC(2026, 7, 18, 11, 0, 0),
        preview: "All checks passed",
      },
    ],
  ]);

  let failNext: string | undefined;
  let releaseHold: (() => void) | undefined;
  let holdBotId: string | undefined;

  const cache = createHostFeedBotSignalsCache({
    summary: async (botId) => {
      reads.set(botId, (reads.get(botId) ?? 0) + 1);
      if (failNext === botId) {
        failNext = undefined;
        throw new Error("disk busy");
      }
      if (holdBotId === botId) {
        await new Promise<void>((resolve) => {
          releaseHold = resolve;
        });
      }
      const row = state.get(botId);
      if (!row) return undefined;
      return {
        state: { kind: "idle" } as BotSessionState,
        needsYou: row.needsYou,
        updatedAt: row.updatedAt,
        lastReplyAt: row.lastReplyAt,
        ...(row.lastTurnEnd ? { lastTurnEnd: row.lastTurnEnd } : {}),
        preview: row.preview,
      };
    },
  });

  // Cold poll: needsYou followed by recency and hostFeed signals reads each Bot ONCE total.
  const waiting = await cache.needsYou(["bot-1", "bot-2"]);
  assert.deepEqual([...waiting], ["bot-1"]);
  const recency = await cache.recency(["bot-1", "bot-2"]);
  assert.deepEqual(recency.get("bot-1"), {
    lastActiveAt: Date.UTC(2026, 7, 18, 12, 0, 0),
    lastTurnEnd: "failed",
  });
  assert.deepEqual(recency.get("bot-2"), {
    lastActiveAt: Date.UTC(2026, 7, 18, 11, 0, 0),
  });
  const signals = await cache.signals([{ id: "bot-1" }, { id: "bot-2" }]);
  assert.equal(signals.get("bot-1")?.needsYou, true);
  assert.equal(signals.get("bot-1")?.preview, "Needs your approval");
  assert.deepEqual(
    Object.fromEntries(reads),
    { "bot-1": 1, "bot-2": 1 },
    "needsYou, recency, and signals share one cold summary read per Bot",
  );

  // Repeated warm polls execute zero summary reads.
  for (let i = 0; i < 5; i += 1) {
    assert.deepEqual([...(await cache.needsYou(["bot-1", "bot-2"]))], ["bot-1"]);
    assert.equal((await cache.recency(["bot-1", "bot-2"])).size, 2);
  }
  assert.deepEqual(Object.fromEntries(reads), { "bot-1": 1, "bot-2": 1 });

  // Empty lists return empty without reading.
  assert.equal((await cache.needsYou([])).size, 0);
  assert.equal((await cache.recency([])).size, 0);

  // bots:attention / handoff change invalidates only that Bot; needsYou + recency update immediately.
  state.set("bot-2", {
    needsYou: true,
    updatedAt: Date.UTC(2026, 7, 18, 13, 30, 0),
    lastReplyAt: Date.UTC(2026, 7, 18, 13, 30, 0),
    lastTurnEnd: "stopped",
    preview: "Waiting on handoff",
  });
  cache.invalidate("bot-2");
  assert.deepEqual([...(await cache.needsYou(["bot-1", "bot-2"]))].sort(), ["bot-1", "bot-2"]);
  assert.deepEqual((await cache.recency(["bot-1", "bot-2"])).get("bot-2"), {
    lastActiveAt: Date.UTC(2026, 7, 18, 13, 30, 0),
    lastTurnEnd: "stopped",
  });
  assert.deepEqual(
    Object.fromEntries(reads),
    { "bot-1": 1, "bot-2": 2 },
    "only the invalidated Bot is re-read",
  );

  // Failed reads are never cached for needsYou or recency and recover on the next poll.
  cache.invalidate("bot-1");
  failNext = "bot-1";
  assert.deepEqual([...(await cache.needsYou(["bot-1", "bot-2"]))], ["bot-2"]);
  assert.equal((await cache.recency(["bot-1", "bot-2"])).has("bot-1"), true);
  assert.deepEqual(
    Object.fromEntries(reads),
    { "bot-1": 3, "bot-2": 2 },
    "failed read during needsYou was not cached, so recency retried and populated cache",
  );

  // Concurrent cold reads for the same Bot coalesce into one summary read.
  cache.invalidate("bot-1");
  holdBotId = "bot-1";
  const [p1, p2] = [cache.needsYou(["bot-1"]), cache.recency(["bot-1"])];
  await new Promise((resolve) => setImmediate(resolve));
  holdBotId = undefined;
  releaseHold?.();
  releaseHold = undefined;
  const [concurrentWaiting, concurrentRecency] = await Promise.all([p1, p2]);
  assert.deepEqual([...concurrentWaiting], ["bot-1"]);
  assert.equal(concurrentRecency.get("bot-1")?.lastTurnEnd, "failed");
  assert.equal(reads.get("bot-1"), 4, "concurrent cold callers share one in-flight summary read");

  // Bot deletion + invalidate evicts its cached entry cleanly without touching remaining Bots.
  state.delete("bot-2");
  cache.invalidate("bot-2");
  assert.deepEqual([...(await cache.needsYou(["bot-1"]))], ["bot-1"]);
  assert.equal((await cache.recency(["bot-1", "bot-2"])).has("bot-2"), false);
  assert.deepEqual(Object.fromEntries(reads), { "bot-1": 4, "bot-2": 3 });
});

test("bot live summary cache supports synchronous needsYou override without re-reading summaries", async () => {
  let summaryReads = 0;
  let approvalPending = false;
  const cache = createHostFeedBotSignalsCache({
    summary: async () => {
      summaryReads += 1;
      return {
        state: { kind: "idle" } as BotSessionState,
        needsYou: approvalPending,
        updatedAt: Date.UTC(2026, 7, 18, 15, 0, 0),
        lastReplyAt: Date.UTC(2026, 7, 18, 15, 0, 0),
        preview: "Ready",
      };
    },
    needsYou: (_botId, summary) => summary.state.kind !== "unavailable" && approvalPending,
  });

  assert.deepEqual([...(await cache.needsYou(["bot-a"]))], []);
  assert.equal((await cache.signals([{ id: "bot-a" }])).get("bot-a")?.needsYou, undefined);
  assert.equal(summaryReads, 1);

  approvalPending = true;
  assert.deepEqual([...(await cache.needsYou(["bot-a"]))], ["bot-a"]);
  assert.equal((await cache.signals([{ id: "bot-a" }])).get("bot-a")?.needsYou, true);
  assert.equal(
    summaryReads,
    1,
    "live needsYou override reflects pending approval immediately without re-opening transcript",
  );
});
