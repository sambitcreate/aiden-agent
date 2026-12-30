import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ServerResponse } from "node:http";
import test from "node:test";
import {
  AidenRemoteHostFeedService,
  type AidenRemoteHostFeedState,
} from "./aiden-remote-host-feed.js";
import type { AidenRemoteChatSummaryProjection } from "./aiden-remote-chats.js";
import type { HostRunSummary } from "./host-run-registry.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";
import { sseFrame } from "./aiden-remote-sse.js";
import { PeerEventFrames, PeerTransportError } from "./peer-transport.js";
import { parsePeerSseFrame, parsePeerStreamEnvelope } from "./peer-sse.js";
import { PEER_FEED_MAX_CHATS, PeerHostFeedCache } from "./peer-host-feed-cache.js";
import type { PeerHostFeedChange } from "../../renderer/shared/peer-host.js";

/** Minimal in-memory SSE response the real host feed writes into. */
class Wire extends EventEmitter {
  body = "";
  read = 0;
  destroyed = false;
  writableEnded = false;
  writeHead(): this {
    return this;
  }
  write(chunk: string): boolean {
    this.body += chunk;
    return true;
  }
  end(): this {
    this.writableEnded = true;
    return this;
  }
  destroy(): this {
    this.destroyed = true;
    this.emit("close");
    return this;
  }
  /** Frames written since the last call, through the real peer SSE reader. */
  drain(): string[] {
    const frames: string[] = [];
    new PeerEventFrames().push(
      Buffer.from(this.body.slice(this.read)),
      (frame) => frames.push(frame),
      () => {},
    );
    this.read = this.body.length;
    return frames;
  }
}

function summary(id: string, updatedAt = 2_000, title = `Chat ${id}`) {
  return {
    id,
    workspaceId: "workspace-1",
    title,
    titlePending: false,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(updatedAt).toISOString(),
    revision: `rev_${id}_${title.length}`,
    activity: "idle",
  } as AidenRemoteChatSummaryProjection;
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

function host(
  epoch: string,
  current: AidenRemoteHostFeedState,
  options: {
    maxEvents?: number;
    snapshotChunkBytes?: number;
    attentionSummary?: (runId: string) => string | undefined;
  } = {},
) {
  const state = { current };
  const feed = new AidenRemoteHostFeedService({
    source: { read: async () => state.current },
    now: () => 5_000,
    epoch,
    debounceMs: 60_000,
    ...options,
  });
  return { feed, state };
}

async function subscribe(
  feed: AidenRemoteHostFeedService,
  cursor?: string,
  extra: AidenRemoteCapability[] = [],
) {
  const wire = new Wire();
  await feed.open(
    { id: "desktop", capabilities: new Set<AidenRemoteCapability>(["host:events", ...extra]) },
    cursor,
    wire as unknown as ServerResponse,
  );
  return wire;
}

function feedInto(cache: PeerHostFeedCache, frames: string[]): PeerHostFeedChange[] {
  return frames.flatMap((frame) =>
    cache.apply(parsePeerStreamEnvelope(parsePeerSseFrame(frame), "host feed")),
  );
}

const initial = (): AidenRemoteHostFeedState => ({
  summaries: Array.from({ length: 30 }, (_, index) => summary(`chat-${index}`, 2_000 + index)),
  botChatIds: new Set(),
  workspaces: [
    {
      id: "workspace-1",
      name: "Project",
      permission: "ask",
      memoryEnabled: true,
      hasFolder: true,
      isManagedWorktree: false,
      createdAt: new Date(1_000).toISOString(),
      updatedAt: new Date(2_000).toISOString(),
      revision: "rev_ws",
    },
  ] as unknown as AidenRemoteHostFeedState["workspaces"],
  bots: [],
});

const ids = (rows: readonly { id: string }[]) => rows.map((row) => row.id).sort();

test("a chunked snapshot applies only when complete and then mirrors the host's live changes", async () => {
  const { feed, state } = host("epoch_a", initial(), { snapshotChunkBytes: 1_024 });
  const wire = await subscribe(feed);
  try {
    const cache = new PeerHostFeedCache("host-1");
    const frames = wire.drain();
    assert.ok(frames.length > 2, "the snapshot spans several frames");
    // Partial chunks hold rows back and never move the resume cursor.
    assert.deepEqual(feedInto(cache, frames.slice(0, -1)), []);
    assert.equal(cache.cursor(), undefined);
    assert.equal(cache.snapshot().summaries.length, 0);
    const [reset] = feedInto(cache, frames.slice(-1));
    assert.equal(reset?.type, "reset");
    assert.equal(cache.cursor(), "epoch_a:0");
    assert.deepEqual(ids(cache.snapshot().summaries), ids(state.current.summaries));
    feed.noteRun(run("run-0", "chat-3", "done"), false);
    await feed.refresh();
    feedInto(cache, wire.drain());
    assert.equal(cache.run("run-0")?.chatId, "chat-3");

    state.current = {
      ...state.current,
      summaries: [
        ...state.current.summaries.filter((item) => item.id !== "chat-3"),
        summary("chat-new", 9_000),
      ].map((item) => (item.id === "chat-1" ? summary("chat-1", 9_500, "Renamed") : item)),
      workspaces: [],
    };
    feed.noteRun(run("run-1", "chat-1"), false);
    feed.invalidate();
    await feed.refresh();
    const live = wire.drain();
    const changes = feedInto(cache, live);
    assert.deepEqual(changes.map((change) => change.type).sort(), [
      "chat.remove",
      "chat.upsert",
      "chat.upsert",
      "run.state",
      "workspace.remove",
    ]);
    const view = cache.snapshot();
    assert.deepEqual(ids(view.summaries), ids(state.current.summaries));
    assert.equal(view.summaries.find((item) => item.id === "chat-1")?.title, "Renamed");
    assert.deepEqual(view.workspaces, []);
    // The removed chat's run goes with it.
    assert.deepEqual(view.runs, [
      { chatId: "chat-1", runId: "run-1", state: "working", unread: false },
    ]);
    assert.equal(cache.runForChat("chat-3"), undefined);
    assert.equal(cache.runForChat("chat-1")?.runId, "run-1");
    assert.equal(cache.cursor(), `epoch_a:${feed.sequence}`);

    // A replay of already-applied entries (a resumed connection) changes nothing.
    assert.deepEqual(feedInto(cache, live), []);
  } finally {
    feed.close();
  }
});

test("an interrupted snapshot restarts whole and a same-epoch resync keeps known runs", async () => {
  const { feed, state } = host("epoch_a", initial(), { maxEvents: 1, snapshotChunkBytes: 1_024 });
  try {
    const cache = new PeerHostFeedCache("host-1");
    const first = await subscribe(feed);
    feedInto(cache, first.drain());
    feed.noteRun(run("run-1", "chat-1", "needs_approval"), false);
    await feed.refresh();
    feedInto(cache, first.drain());
    assert.equal(cache.run("run-1")?.state, "needs_approval");

    // The cursor falls behind retention while disconnected: the host resends a snapshot.
    for (const index of [40, 41, 42]) {
      state.current = {
        ...state.current,
        summaries: [...state.current.summaries, summary(`chat-${index}`, 3_000 + index)],
      };
      feed.invalidate();
      await feed.refresh();
    }
    const resumed = await subscribe(feed, cache.cursor());
    const frames = resumed.drain();
    assert.equal(frames.length > 1, true);
    // The connection drops mid-snapshot: the partial rows are discarded.
    feedInto(cache, frames.slice(0, 1));
    cache.abandonPartial();
    const retry = await subscribe(feed, cache.cursor());
    const [reset] = feedInto(cache, retry.drain());
    assert.equal(reset?.type, "reset");
    assert.deepEqual(ids(cache.snapshot().summaries), ids(state.current.summaries));
    assert.equal(cache.run("run-1")?.state, "needs_approval", "runs survive a same-epoch resync");
  } finally {
    feed.close();
  }
});

test("a restarted host (new epoch) replaces every row and forgets runs", async () => {
  const before = host("epoch_a", initial());
  const cache = new PeerHostFeedCache("host-1");
  try {
    feedInto(cache, (await subscribe(before.feed)).drain());
    const wire = await subscribe(before.feed);
    before.feed.noteRun(run("run-1", "chat-1"), false);
    await before.feed.refresh();
    feedInto(cache, wire.drain());
    assert.equal(cache.snapshot().runs.length, 1);
  } finally {
    before.feed.close();
  }
  const after = host("epoch_b", { ...initial(), summaries: [summary("chat-only")] });
  try {
    const [reset] = feedInto(cache, (await subscribe(after.feed, cache.cursor())).drain());
    assert.equal(reset?.type, "reset");
    assert.equal(cache.epoch, "epoch_b");
    assert.deepEqual(ids(cache.snapshot().summaries), ["chat-only"]);
    assert.deepEqual(cache.snapshot().runs, []);
  } finally {
    after.feed.close();
  }
});

test("the cache keeps the newest 2,000 chats and evicts the least recently updated", async () => {
  const many = Array.from({ length: PEER_FEED_MAX_CHATS + 50 }, (_, index) =>
    summary(`chat-${index}`, 10_000 + index),
  );
  const { feed, state } = host("epoch_a", { ...initial(), summaries: many });
  const wire = await subscribe(feed);
  try {
    const cache = new PeerHostFeedCache("host-1");
    feedInto(cache, wire.drain());
    const kept = cache.snapshot().summaries;
    assert.equal(kept.length, PEER_FEED_MAX_CHATS);
    assert.ok(!kept.some((item) => item.id === "chat-49"), "the oldest chats are not retained");
    assert.ok(kept.some((item) => item.id === "chat-50"));
    feed.noteRun(run("run-50", "chat-50", "done"), false);
    await feed.refresh();
    feedInto(cache, wire.drain());
    assert.equal(cache.run("run-50")?.chatId, "chat-50");

    state.current = { ...state.current, summaries: [...many, summary("fresh", 99_999)] };
    feed.invalidate();
    await feed.refresh();
    const changes = feedInto(cache, wire.drain());
    assert.deepEqual(changes, [
      { type: "chat.upsert", row: cache.snapshot().summaries.find((item) => item.id === "fresh") },
      { type: "chat.remove", id: "chat-50" },
    ]);
    assert.equal(cache.snapshot().summaries.length, PEER_FEED_MAX_CHATS);
    assert.deepEqual(cache.snapshot().runs, [], "an evicted chat's run is not kept");
  } finally {
    feed.close();
  }
});

/** What a window rebuilds from one snapshot plus every broadcast change. */
class WindowMirror {
  summaries = new Map<string, unknown>();
  runs = new Map<string, unknown>();
  apply(changes: PeerHostFeedChange[]): void {
    for (const change of changes) {
      if (change.type === "reset") {
        this.summaries = new Map(change.summaries.map((item) => [item.id, item]));
        this.runs = new Map(change.runs.map((item) => [item.runId, item]));
      } else if (change.type === "chat.upsert") {
        this.summaries.set(change.row.id, change.row);
      } else if (change.type === "chat.remove") {
        // A removed chat takes its runs with it.
        this.summaries.delete(change.id);
        for (const [runId, item] of this.runs)
          if ((item as { chatId: string }).chatId === change.id) this.runs.delete(runId);
      } else if (change.type === "run.state") {
        this.runs.set(change.run.runId, change.run);
      }
    }
  }
}

test("a window rebuilt from broadcast changes matches the cache when it drops runs of chats it never kept", async () => {
  const many = Array.from({ length: PEER_FEED_MAX_CHATS + 50 }, (_, index) =>
    summary(`chat-${index}`, 10_000 + index),
  );
  const { feed, state } = host("epoch_a", { ...initial(), summaries: many });
  const wire = await subscribe(feed);
  try {
    const cache = new PeerHostFeedCache("host-1");
    const window = new WindowMirror();
    const step = async () => {
      await feed.refresh();
      window.apply(feedInto(cache, wire.drain()));
      const view = cache.snapshot();
      assert.deepEqual([...window.summaries.keys()].sort(), ids(view.summaries));
      assert.deepEqual([...window.runs.values()], view.runs, "the window's runs match the cache's");
    };
    await step();
    // chat-10 and chat-20 are older than the newest 2,000, yet their runs are still learned.
    feed.noteRun(run("run-10", "chat-10"), false);
    feed.noteRun(run("run-20", "chat-20"), false);
    await step();
    assert.equal(cache.run("run-10")?.chatId, "chat-10");
    assert.equal(cache.run("run-20")?.chatId, "chat-20");

    // The host deletes chat-10.
    state.current = {
      ...state.current,
      summaries: state.current.summaries.filter((item) => item.id !== "chat-10"),
    };
    feed.invalidate();
    await step();
    assert.equal(cache.run("run-10"), undefined);

    // chat-20 changes but is still too old to keep.
    state.current = {
      ...state.current,
      summaries: state.current.summaries.map((item) =>
        item.id === "chat-20" ? summary("chat-20", 10_020, "Renamed chat") : item,
      ),
    };
    feed.invalidate();
    await step();
    assert.equal(cache.run("run-20"), undefined);
    assert.equal(cache.snapshot().summaries.length, PEER_FEED_MAX_CHATS);
  } finally {
    feed.close();
  }
});

test("future vocabulary is skipped in place and a different protocol version blocks", () => {
  const cache = new PeerHostFeedCache("host-1");
  const envelope = (sequence: number, type: string, payload: unknown, protocolVersion = 1) =>
    parsePeerStreamEnvelope(
      parsePeerSseFrame(
        sseFrame(`epoch_a:${sequence}`, type, {
          protocolVersion,
          streamId: "host",
          sequence,
          timestamp: new Date(0).toISOString(),
          type,
          terminal: false,
          payload,
        }),
      ),
      "host feed",
    );
  cache.apply(
    envelope(0, "snapshot", {
      epoch: "epoch_a",
      sequence: 0,
      summaries: [],
      workspaces: [],
      bots: [],
    }),
  );
  assert.deepEqual(cache.apply(envelope(4, "chat.pinned", { id: "chat-1" })), []);
  assert.equal(cache.cursor(), "epoch_a:4");
  assert.throws(
    () => envelope(5, "chat.upsert", { id: "x" }, 2),
    (error: unknown) =>
      error instanceof PeerTransportError && error.code === "unsupported_protocol",
  );
  assert.throws(
    () => cache.apply(envelope(6, "chat.upsert", { id: "../escape" })),
    (error: unknown) => error instanceof PeerTransportError && error.code === "invalid_response",
  );
  assert.throws(() =>
    parsePeerStreamEnvelope(
      parsePeerSseFrame('data: {"protocolVersion":1,"authorization":"x"}'),
      "host feed",
    ),
  );
});

test("a waiting run keeps the ask its host sent, and a malformed ask is dropped rather than refusing the frame", async () => {
  const { feed } = host("epoch_a", initial(), {
    attentionSummary: (runId) => (runId === "run-ask" ? "Allow writing to notes.md" : undefined),
  });
  const wire = await subscribe(feed, undefined, ["runs:observe"]);
  try {
    const cache = new PeerHostFeedCache("host-1");
    feedInto(cache, wire.drain());
    feed.noteRun(run("run-ask", "chat-1", "needs_approval"), false);
    feed.noteRun(run("run-busy", "chat-2", "working"), false);
    await feed.refresh();
    feedInto(cache, wire.drain());
    assert.equal(cache.run("run-ask")?.attentionSummary, "Allow writing to notes.md");
    assert.equal(cache.run("run-busy")?.attentionSummary, undefined);
  } finally {
    feed.close();
  }

  const cache = new PeerHostFeedCache("host-1");
  const envelope = (sequence: number, type: string, payload: unknown) =>
    parsePeerStreamEnvelope(
      parsePeerSseFrame(
        sseFrame(`epoch_b:${sequence}`, type, {
          protocolVersion: 1,
          streamId: "host",
          sequence,
          timestamp: new Date(0).toISOString(),
          type,
          terminal: false,
          payload,
        }),
      ),
      "host feed",
    );
  cache.apply(
    envelope(0, "snapshot", {
      epoch: "epoch_b",
      sequence: 0,
      summaries: [],
      workspaces: [],
      bots: [],
    }),
  );
  const base = { chatId: "chat-1", state: "needs_input", unread: false };
  cache.apply(
    envelope(1, "run.state", { ...base, runId: "run-odd", attentionSummary: { text: "x" } }),
  );
  cache.apply(
    envelope(2, "run.state", {
      ...base,
      runId: "run-long",
      attentionSummary: `Pick\n${"y".repeat(500)}`,
    }),
  );
  assert.equal(cache.run("run-odd")?.state, "needs_input");
  assert.equal(cache.run("run-odd")?.attentionSummary, undefined);
  const long = cache.run("run-long")?.attentionSummary ?? "";
  assert.ok(
    Array.from(long).length <= 200 && long.startsWith("Pick y"),
    "a long ask is clipped to one line",
  );
});

test("eviction tie-breaking, invalid/pre-epoch timestamps, and timestamp updates match reference ordering", () => {
  const envelope = (sequence: number, type: string, payload: Record<string, unknown>) =>
    parsePeerStreamEnvelope(
      parsePeerSseFrame(
        sseFrame(`epoch_tie:${sequence}`, type, {
          protocolVersion: 1,
          streamId: "host",
          sequence,
          timestamp: new Date(0).toISOString(),
          type,
          terminal: false,
          payload,
        }),
      ),
      "host feed",
    );

  const refUpdatedAt = (item: { updatedAt?: unknown }) => {
    const parsed = Date.parse(String(item.updatedAt ?? ""));
    return Number.isFinite(parsed) ? parsed : 0;
  };
  const refNewestFirst = (
    left: { id: string; updatedAt?: unknown },
    right: { id: string; updatedAt?: unknown },
  ) => refUpdatedAt(right) - refUpdatedAt(left) || (left.id < right.id ? -1 : 1);

  // Fill to exact cap with edge-case timestamps: pre-1970, invalid/missing (-> 0), epoch 0, and ties.
  const initialRows: Array<{ id: string; updatedAt?: unknown; title: string }> = [
    { id: "chat-pre1970-b", updatedAt: "1969-12-31T23:59:59.000Z", title: "Pre-epoch B" },
    { id: "chat-pre1970-a", updatedAt: "1969-12-31T23:59:59.000Z", title: "Pre-epoch A" },
    { id: "chat-invalid-z", updatedAt: "not-a-date", title: "Invalid Z" },
    { id: "chat-missing-m", title: "Missing M" },
    { id: "chat-empty-c", updatedAt: "", title: "Empty C" },
    { id: "chat-epoch0-a", updatedAt: "1970-01-01T00:00:00.000Z", title: "Epoch 0 A" },
    { id: "chat-tie-z", updatedAt: new Date(5_000).toISOString(), title: "Tie Z" },
    { id: "chat-tie-a", updatedAt: new Date(5_000).toISOString(), title: "Tie A" },
  ];
  for (let index = initialRows.length; index < PEER_FEED_MAX_CHATS; index += 1) {
    initialRows.push({
      id: `chat-${String(index).padStart(4, "0")}`,
      updatedAt: new Date(10_000 + index * 10).toISOString(),
      title: `Chat ${index}`,
    });
  }

  const cache = new PeerHostFeedCache("host-1");
  cache.apply(
    envelope(1, "snapshot", {
      epoch: "epoch_tie",
      sequence: 1,
      summaries: initialRows,
      workspaces: [],
      bots: [],
    }),
  );

  // Reference map mirrors the original O(N) comparator semantics.
  const ref = new Map(initialRows.map((item) => [item.id, item]));
  const applyBoth = (
    seq: number,
    type: "chat.upsert" | "chat.remove",
    payload: { id: string; updatedAt?: unknown; title?: string },
  ) => {
    const actual = cache.apply(envelope(seq, type, payload));
    let expected: PeerHostFeedChange[];
    if (type === "chat.remove") {
      expected = ref.delete(payload.id) ? [{ type: "chat.remove", id: payload.id }] : [];
    } else {
      ref.set(payload.id, payload as { id: string; updatedAt?: unknown; title: string });
      if (ref.size <= PEER_FEED_MAX_CHATS) {
        expected = [{ type: "chat.upsert", row: payload }];
      } else {
        let oldest: { id: string; updatedAt?: unknown } | undefined;
        for (const candidate of ref.values()) {
          if (!oldest || refNewestFirst(candidate, oldest) > 0) oldest = candidate;
        }
        ref.delete(oldest!.id);
        expected =
          oldest!.id === payload.id
            ? []
            : [
                { type: "chat.upsert", row: payload },
                { type: "chat.remove", id: oldest!.id },
              ];
      }
    }
    assert.deepEqual(actual, expected, `mismatch at sequence ${seq} (${type} ${payload.id})`);
  };

  let seq = 2;
  // 1. Pre-1970 ties: larger id ("chat-pre1970-b") evicts before "chat-pre1970-a".
  applyBoth(seq++, "chat.upsert", {
    id: "chat-new-1",
    updatedAt: new Date(900_000).toISOString(),
    title: "New 1",
  });
  // 2. Promote "chat-pre1970-a" to a recent timestamp so it is NOT evicted next.
  applyBoth(seq++, "chat.upsert", {
    id: "chat-pre1970-a",
    updatedAt: new Date(950_000).toISOString(),
    title: "Promoted",
  });
  // 3. Invalid/missing/empty/epoch-0 all normalize to 0 -> evict in descending id order:
  // "chat-missing-m", "chat-invalid-z", "chat-epoch0-a", "chat-empty-c".
  for (let i = 0; i < 4; i += 1) {
    applyBoth(seq++, "chat.upsert", {
      id: `chat-new-${i + 2}`,
      updatedAt: new Date(910_000 + i * 1_000).toISOString(),
      title: `New ${i + 2}`,
    });
  }
  // 4. Demote a newer chat back to an invalid timestamp so it becomes the next victim.
  applyBoth(seq++, "chat.upsert", {
    id: "chat-0050",
    updatedAt: "garbage-timestamp",
    title: "Demoted",
  });
  applyBoth(seq++, "chat.upsert", {
    id: "chat-new-demote-check",
    updatedAt: new Date(960_000).toISOString(),
    title: "Triggers demoted eviction",
  });
  // 5. Upsert a chat that ties the current oldest ("chat-tie-z" @ 5000):
  // - id "chat-tie-zz" > "chat-tie-z" -> incoming itself is evicted immediately.
  applyBoth(seq++, "chat.upsert", {
    id: "chat-tie-zz",
    updatedAt: new Date(5_000).toISOString(),
    title: "Self-evicting tie",
  });
  // - id "chat-tie-m" < "chat-tie-z" -> keeps "chat-tie-m" and evicts "chat-tie-z".
  applyBoth(seq++, "chat.upsert", {
    id: "chat-tie-m",
    updatedAt: new Date(5_000).toISOString(),
    title: "Wins tie over z",
  });
  // 6. Delete a chat to drop below cap, re-insert, then overflow again.
  applyBoth(seq++, "chat.remove", { id: "chat-tie-a" });
  applyBoth(seq++, "chat.upsert", {
    id: "chat-refill",
    updatedAt: new Date(970_000).toISOString(),
    title: "Refill",
  });
  applyBoth(seq++, "chat.upsert", {
    id: "chat-overflow-after-remove",
    updatedAt: new Date(980_000).toISOString(),
    title: "Overflow",
  });

  assert.deepEqual(ids(cache.snapshot().summaries), [...ref.keys()].sort());
  assert.equal(cache.snapshot().summaries.length, PEER_FEED_MAX_CHATS);
});

test("a 2,000-chat host stays consistent across chunked over-cap snapshots and 600 rapid interleaved mutations", () => {
  const envelope = (sequence: number, type: string, payload: Record<string, unknown>) =>
    parsePeerStreamEnvelope(
      parsePeerSseFrame(
        sseFrame(`epoch_burst:${sequence}`, type, {
          protocolVersion: 1,
          streamId: "host",
          sequence,
          timestamp: new Date(0).toISOString(),
          type,
          terminal: false,
          payload,
        }),
      ),
      "host feed",
    );

  // Deliver 4,300 chats across 3 snapshot chunks (> 2 * PEER_FEED_MAX_CHATS to trigger mid-chunk trimming).
  const allInitial = Array.from({ length: PEER_FEED_MAX_CHATS * 2 + 300 }, (_, i) => ({
    id: `chat-${String(i).padStart(5, "0")}`,
    updatedAt: new Date(100_000 + ((i * 7919) % 5000) * 100).toISOString(),
    title: `Init ${i}`,
  }));

  const cache = new PeerHostFeedCache("host-1");
  const chunkSize = 1_500;
  for (let offset = 0; offset < allInitial.length; offset += chunkSize) {
    const partial = offset + chunkSize < allInitial.length;
    cache.apply(
      envelope(1, "snapshot", {
        epoch: "epoch_burst",
        sequence: 1,
        ...(partial ? { partial: true } : {}),
        summaries: allInitial.slice(offset, offset + chunkSize),
        workspaces: [],
        bots: [],
      }),
    );
  }

  assert.equal(cache.snapshot().summaries.length, PEER_FEED_MAX_CHATS);

  const refUpdatedAt = (item: { id: string; updatedAt?: unknown }) => {
    const parsed = Date.parse(String(item.updatedAt ?? ""));
    return Number.isFinite(parsed) ? parsed : 0;
  };
  const ref = new Map(cache.snapshot().summaries.map((item) => [item.id, refUpdatedAt(item)]));

  for (let step = 0; step < 600; step += 1) {
    const seq = 2 + step;
    if (step % 15 === 0) {
      const victimId = [...ref.keys()][step % ref.size];
      cache.apply(envelope(seq, "chat.remove", { id: victimId }));
      ref.delete(victimId);
    } else {
      const existingUpdate = step % 5 === 0;
      const id = existingUpdate
        ? [...ref.keys()][(step * 13) % ref.size]
        : `chat-burst-${String(step).padStart(4, "0")}`;
      const ts = step % 7 === 0 ? 50_000 : 700_000 + step * 10;
      const item = {
        id,
        updatedAt: step % 19 === 0 ? "invalid" : new Date(ts).toISOString(),
        title: `Burst ${step}`,
      };
      cache.apply(envelope(seq, "chat.upsert", item));
      ref.set(id, refUpdatedAt(item));
      if (ref.size > PEER_FEED_MAX_CHATS) {
        let oldestId: string | undefined;
        let oldestTs = Infinity;
        for (const [candidateId, candidateTs] of ref) {
          if (
            oldestId === undefined ||
            oldestTs - candidateTs > 0 ||
            (oldestTs === candidateTs && candidateId > oldestId)
          ) {
            oldestId = candidateId;
            oldestTs = candidateTs;
          }
        }
        ref.delete(oldestId!);
      }
    }
  }

  assert.equal(cache.snapshot().summaries.length, ref.size);
  assert.deepEqual(ids(cache.snapshot().summaries), [...ref.keys()].sort());
});
