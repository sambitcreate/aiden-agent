import test from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ServerResponse } from "node:http";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AidenRemoteInboxHintService,
  canReceiveInboxHintDomain,
  createAidenRemoteInboxHintTracker,
} from "./aiden-remote-inbox-hints.js";
import {
  AIDEN_REMOTE_INBOX_HINT_DOMAINS,
  parseAidenRemoteInboxHintEvent,
  type AidenRemoteCapability,
  type AidenRemoteInboxHintDomain,
} from "./aiden-remote-protocol.js";

class FakeSseResponse extends EventEmitter {
  statusCode = 0;
  headers: Record<string, string> = {};
  chunks: string[] = [];
  destroyed = false;
  writableEnded = false;
  flushed = false;
  blockWrites = false;

  writeHead(status: number, headers: Record<string, string>): this {
    this.statusCode = status;
    this.headers = headers;
    return this;
  }

  flushHeaders(): void {
    this.flushed = true;
  }

  write(chunk: string): boolean {
    if (this.destroyed || this.writableEnded) {
      throw new Error("Stream already closed");
    }
    this.chunks.push(chunk);
    return !this.blockWrites;
  }

  end(): void {
    this.writableEnded = true;
    this.emit("finish");
  }

  destroy(): void {
    if (this.destroyed) return;
    this.destroyed = true;
    this.emit("close");
  }

  get text(): string {
    return this.chunks.join("");
  }

  parsedFrames(): Array<{ event: string; data: unknown }> {
    const results: Array<{ event: string; data: unknown }> = [];
    for (const block of this.text.split("\n\n")) {
      const trimmed = block.trim();
      if (!trimmed || trimmed.startsWith(":")) continue;
      let event = "";
      let dataLine = "";
      for (const line of trimmed.split("\n")) {
        if (line.startsWith("event:")) event = line.slice(6).trim();
        if (line.startsWith("data:")) dataLine = line.slice(5).trim();
      }
      if (event && dataLine) {
        results.push({ event, data: JSON.parse(dataLine) });
      }
    }
    return results;
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("open immediately emits a ready frame, sets SSE headers, and sends heartbeats", async () => {
  const service = new AidenRemoteInboxHintService({ heartbeatMs: 25, debounceMs: 10 });
  const response = new FakeSseResponse();
  service.open(
    { id: "phone-1", capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]) },
    response as unknown as ServerResponse,
  );
  try {
    assert.equal(response.statusCode, 200);
    assert.equal(response.headers["content-type"], "text/event-stream; charset=utf-8");
    assert.equal(response.headers["cache-control"], "no-store");
    assert.equal(response.flushed, true);
    assert.equal(
      response.chunks[0],
      'event: ready\ndata: {"protocolVersion":1,"type":"ready"}\n\n',
    );
    assert.deepEqual(parseAidenRemoteInboxHintEvent(response.parsedFrames()[0]!.data), {
      protocolVersion: 1,
      type: "ready",
    });

    await sleep(45);
    assert.ok(response.chunks.includes(": heartbeat\n\n"), "heartbeat comment should be sent");
  } finally {
    service.close();
  }
});

test("notify debounces rapid domain updates into one canonical hint frame and filters strictly by capability", async () => {
  const service = new AidenRemoteInboxHintService({ heartbeatMs: 60_000, debounceMs: 20 });
  const chatOnly = new FakeSseResponse();
  const botOnly = new FakeSseResponse();
  const runObserver = new FakeSseResponse();
  const runWithoutChat = new FakeSseResponse();
  const fullPhone = new FakeSseResponse();

  service.open(
    {
      id: "chat-only",
      capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]),
    },
    chatOnly as unknown as ServerResponse,
  );
  service.open(
    { id: "bot-only", capabilities: new Set<AidenRemoteCapability>(["inbox:events", "bot:read"]) },
    botOnly as unknown as ServerResponse,
  );
  service.open(
    {
      id: "run-obs",
      capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read", "runs:observe"]),
    },
    runObserver as unknown as ServerResponse,
  );
  service.open(
    {
      id: "run-no-chat",
      capabilities: new Set<AidenRemoteCapability>(["inbox:events", "runs:observe"]),
    },
    runWithoutChat as unknown as ServerResponse,
  );
  service.open(
    {
      id: "full-phone",
      capabilities: new Set<AidenRemoteCapability>([
        "inbox:events",
        "chat:read",
        "bot:read",
        "workspace:read",
        "runs:observe",
        "schedule:read",
      ]),
    },
    fullPhone as unknown as ServerResponse,
  );

  try {
    // Emit all domains in reverse order and with duplicates within one debounce window.
    for (const domain of [...AIDEN_REMOTE_INBOX_HINT_DOMAINS].reverse()) {
      service.notify(domain);
      service.notify(domain);
    }

    await sleep(55);

    const chatFrames = chatOnly.parsedFrames();
    assert.equal(chatFrames.length, 2, "ready + one coalesced hint");
    assert.deepEqual(chatFrames[1], {
      event: "hint",
      data: { protocolVersion: 1, type: "hint", domains: ["chats", "models"] },
    });

    const botFrames = botOnly.parsedFrames();
    assert.equal(botFrames.length, 2);
    assert.deepEqual(botFrames[1], {
      event: "hint",
      data: { protocolVersion: 1, type: "hint", domains: ["bots", "routine_feed"] },
    });

    const runObsFrames = runObserver.parsedFrames();
    assert.equal(runObsFrames.length, 2);
    assert.deepEqual(runObsFrames[1], {
      event: "hint",
      data: { protocolVersion: 1, type: "hint", domains: ["chats", "runs", "models"] },
    });

    // runs:observe without chat:read must receive ZERO hints.
    assert.equal(runWithoutChat.parsedFrames().length, 1);

    // Full phone receives every domain in canonical order in a single coalesced frame.
    const fullFrames = fullPhone.parsedFrames();
    assert.equal(fullFrames.length, 2);
    assert.deepEqual(fullFrames[1], {
      event: "hint",
      data: { protocolVersion: 1, type: "hint", domains: [...AIDEN_REMOTE_INBOX_HINT_DOMAINS] },
    });
    assert.deepEqual(parseAidenRemoteInboxHintEvent(fullFrames[1]!.data), {
      protocolVersion: 1,
      type: "hint",
      domains: [...AIDEN_REMOTE_INBOX_HINT_DOMAINS],
    });
  } finally {
    service.close();
  }
});

test("canReceiveInboxHintDomain enforces every domain capability grant", () => {
  const expected: Record<AidenRemoteInboxHintDomain, AidenRemoteCapability[]> = {
    chats: ["chat:read"],
    bots: ["bot:read"],
    workspaces: ["workspace:read"],
    runs: ["runs:observe", "chat:read"],
    models: ["chat:read"],
    schedules: ["schedule:read"],
    keep_awake: ["schedule:read"],
    routine_feed: ["bot:read"],
  };
  for (const domain of AIDEN_REMOTE_INBOX_HINT_DOMAINS) {
    assert.equal(canReceiveInboxHintDomain(new Set(), domain), false, `${domain} requires grant`);
    assert.equal(
      canReceiveInboxHintDomain(new Set(expected[domain]), domain),
      true,
      `${domain} allowed with required grants`,
    );
    if (expected[domain].length > 1) {
      for (const single of expected[domain]) {
        assert.equal(
          canReceiveInboxHintDomain(new Set([single]), domain),
          false,
          `${domain} requires all grants, not just ${single}`,
        );
      }
    }
  }
});

test("revocation fence aborts before writing, revokeDevice drops open streams, and close rejects future opens", async () => {
  const service = new AidenRemoteInboxHintService({ heartbeatMs: 60_000, debounceMs: 40 });
  const rejected = new FakeSseResponse();
  assert.throws(
    () =>
      service.open(
        {
          id: "revoked-phone",
          capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]),
        },
        rejected as unknown as ServerResponse,
        () => {
          throw new AidenRemoteServiceError("credential_revoked", "Revoked", 403);
        },
      ),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "credential_revoked",
  );
  assert.equal(rejected.statusCode, 0);
  assert.equal(rejected.chunks.length, 0);

  const live = new FakeSseResponse();
  service.open(
    { id: "phone-a", capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]) },
    live as unknown as ServerResponse,
  );
  service.notify("chats");
  service.revokeDevice("phone-a");
  assert.equal(live.destroyed, true);
  assert.equal(service.hasSubscribersFor("chats"), false);
  // Waiting past debounce must not throw or write to the closed response.
  await sleep(60);
  assert.equal(live.parsedFrames().length, 1);

  // disconnectAll drops current connections but allows reconnecting.
  const transient = new FakeSseResponse();
  service.open(
    { id: "phone-b", capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]) },
    transient as unknown as ServerResponse,
  );
  service.disconnectAll();
  assert.equal(transient.destroyed, true);

  const reconnected = new FakeSseResponse();
  service.open(
    { id: "phone-b", capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]) },
    reconnected as unknown as ServerResponse,
  );
  assert.equal(reconnected.statusCode, 200);

  service.close();
  assert.equal(reconnected.destroyed, true);

  const afterClose = new FakeSseResponse();
  assert.throws(
    () =>
      service.open(
        {
          id: "phone-c",
          capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]),
        },
        afterClose as unknown as ServerResponse,
      ),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.status === 503,
  );
});

test("bounded pending queue drops a stalled subscriber without affecting healthy subscribers", async () => {
  const service = new AidenRemoteInboxHintService({
    heartbeatMs: 60_000,
    debounceMs: 5,
    maxPendingFrames: 2,
    drainTimeoutMs: 60_000,
  });
  const stalled = new FakeSseResponse();
  stalled.blockWrites = true;
  const healthy = new FakeSseResponse();

  service.open(
    {
      id: "stalled-phone",
      capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]),
    },
    stalled as unknown as ServerResponse,
  );
  service.open(
    {
      id: "healthy-phone",
      capabilities: new Set<AidenRemoteCapability>(["inbox:events", "chat:read"]),
    },
    healthy as unknown as ServerResponse,
  );

  try {
    // 3 separate debounced flushes exceed maxPendingFrames (2) on the blocked subscriber.
    for (let i = 0; i < 3; i += 1) {
      service.notify("chats");
      await sleep(18);
    }
    assert.equal(
      stalled.destroyed,
      true,
      "stalled subscriber must be dropped once pending queue overflows",
    );
    assert.equal(healthy.destroyed, false, "healthy subscriber stays open");
    assert.equal(healthy.parsedFrames().length, 4, "healthy subscriber got ready + 3 hints");
  } finally {
    service.close();
  }
});

test("createAidenRemoteInboxHintTracker suppresses Bot-only chat and run changes while emitting non-Bot hints", async () => {
  let summaries: Array<{ id: string; title: string; updatedAt: string }> = [
    { id: "chat-user-1", title: "User Chat", updatedAt: "2026-12-04T10:00:00.000Z" },
  ];
  const botChatIds = new Set(["chat-bot-1"]);
  const emitted: AidenRemoteInboxHintDomain[] = [];
  let hasChats = true;
  let hasRuns = true;

  const tracker = createAidenRemoteInboxHintTracker(
    {
      notify: (domain) => emitted.push(domain),
      hasSubscribersFor: (domain) =>
        domain === "chats" ? hasChats : domain === "runs" ? hasRuns : false,
    },
    {
      hostFeedChats: async () => ({
        summaries: summaries.map((row) => ({ ...row })),
        botChatIds: new Set(botChatIds),
      }),
    },
  );

  await tracker.seedBaseline();
  assert.deepEqual(emitted, [], "seeding baseline emits nothing");

  // Bot chat updated -> non-Bot summaries unchanged -> MUST NOT notify "chats".
  botChatIds.add("chat-bot-2");
  await tracker.noteChatsChanged();
  assert.deepEqual(emitted, [], "Bot-only chat change must never emit a chats hint");

  // Regular non-Bot chat updated -> emits "chats".
  summaries = [
    { id: "chat-user-1", title: "Renamed User Chat", updatedAt: "2026-12-04T10:05:00.000Z" },
  ];
  await tracker.noteChatsChanged();
  assert.deepEqual(emitted, ["chats"]);

  // Bot chat run and unknown/assistant chat run -> MUST NOT emit "runs".
  await tracker.noteRunChanged("chat-bot-1", false);
  await tracker.noteRunChanged("chat-assistant-hidden", false);
  await tracker.noteRunChanged("chat-user-1", true); // removed/evicted run
  assert.deepEqual(emitted, ["chats"]);

  // Visible non-Bot chat run -> emits "runs".
  await tracker.noteRunChanged("chat-user-1", false);
  assert.deepEqual(emitted, ["chats", "runs"]);

  // When no subscribers hold the grants, nothing is emitted.
  hasChats = false;
  hasRuns = false;
  summaries = [
    { id: "chat-user-1", title: "Changed While Idle", updatedAt: "2026-12-04T10:10:00.000Z" },
  ];
  await tracker.noteChatsChanged();
  await tracker.noteRunChanged("chat-user-1", false);
  assert.deepEqual(emitted, ["chats", "runs"]);
});

test("createAidenRemoteInboxHintTracker coalesces bursts and bounds in-flight hostFeedChats reads", async () => {
  let summaries = [{ id: "chat-user-1", title: "v1" }];
  const emitted: AidenRemoteInboxHintDomain[] = [];
  let reads = 0;
  let releaseFirstRead: (() => void) | undefined;

  const tracker = createAidenRemoteInboxHintTracker(
    {
      notify: (domain) => emitted.push(domain),
      hasSubscribersFor: () => true,
    },
    {
      hostFeedChats: async () => {
        reads += 1;
        const snapshot = summaries.map((row) => ({ ...row }));
        if (reads === 2) {
          await new Promise<void>((resolve) => {
            releaseFirstRead = resolve;
          });
        }
        return {
          summaries: snapshot,
          botChatIds: new Set(["chat-bot-1"]),
        };
      },
    },
    { debounceMs: 10 },
  );

  // Baseline read (#1).
  await tracker.seedBaseline();
  assert.equal(reads, 1);

  // Synchronous burst of 4 chat notifications + 3 run notifications collapses into ONE read (#2).
  summaries = [{ id: "chat-user-1", title: "v2" }];
  const burst1 = Promise.all([
    tracker.noteChatsChanged(),
    tracker.noteChatsChanged(),
    tracker.noteChatsChanged(),
    tracker.noteChatsChanged(),
    tracker.noteRunChanged("chat-bot-1", false),
    tracker.noteRunChanged("chat-user-1", false),
    tracker.noteRunChanged("chat-user-1", false),
  ]);

  // Wait until read #2 is in flight.
  while (!releaseFirstRead) await sleep(5);
  assert.equal(reads, 2);

  // While read #2 is in flight, fire another burst of 5 notifications:
  // all must collapse into at most ONE trailing read (#3).
  summaries = [{ id: "chat-user-1", title: "v3" }];
  const burst2 = Promise.all([
    tracker.noteChatsChanged(),
    tracker.noteChatsChanged(),
    tracker.noteChatsChanged(),
    tracker.noteRunChanged("chat-user-1", false),
    tracker.noteRunChanged("chat-user-1", false),
  ]);

  releaseFirstRead();
  await Promise.all([burst1, burst2]);

  assert.equal(
    reads,
    3,
    "two bursts (12 notifications total) must perform only 2 reads after baseline",
  );
  assert.deepEqual(emitted, ["chats", "runs", "chats", "runs"]);
});

test("createAidenRemoteInboxHintTracker preserves chat hints when a change races initial or later baseline seeding", async () => {
  // Case 1: initial seedBaseline() is in flight when a visible chat changes and
  // the seed read resolves with the post-change summaries.
  {
    let summaries = [{ id: "chat-user-1", title: "v1" }];
    const emitted: AidenRemoteInboxHintDomain[] = [];
    let releaseSeed: (() => void) | undefined;

    const tracker = createAidenRemoteInboxHintTracker(
      {
        notify: (domain) => emitted.push(domain),
        hasSubscribersFor: () => true,
      },
      {
        hostFeedChats: async () => {
          if (!releaseSeed) {
            await new Promise<void>((resolve) => {
              releaseSeed = resolve;
            });
          }
          // Returns the post-change summaries when the seed resolves.
          return { summaries: summaries.map((row) => ({ ...row })), botChatIds: new Set() };
        },
      },
      { debounceMs: 5 },
    );

    const seedPromise = tracker.seedBaseline();
    while (!releaseSeed) await sleep(2);

    summaries = [{ id: "chat-user-1", title: "v2" }];
    const changePromise = tracker.noteChatsChanged();
    releaseSeed();

    await Promise.all([seedPromise, changePromise]);
    assert.deepEqual(
      emitted,
      ["chats"],
      "a chat change racing initial seedBaseline must not be swallowed when seed observes post-change state",
    );
  }

  // Case 2: an existing subscriber already has baseline v1; a second subscriber's
  // seedBaseline() is in flight when a visible chat changes to v2, and later a
  // Bot-only change races another seedBaseline() without emitting.
  {
    let summaries = [{ id: "chat-user-1", title: "v1" }];
    const botChatIds = new Set(["chat-bot-1"]);
    const emitted: AidenRemoteInboxHintDomain[] = [];
    let pendingGate: { entered: () => void; release: Promise<void> } | undefined;
    const armReadGate = (): { entered: Promise<void>; release: () => void } => {
      let markEntered = () => {};
      let releaseRead = () => {};
      const entered = new Promise<void>((resolve) => {
        markEntered = resolve;
      });
      const release = new Promise<void>((resolve) => {
        releaseRead = resolve;
      });
      pendingGate = { entered: markEntered, release };
      return { entered, release: releaseRead };
    };

    const tracker = createAidenRemoteInboxHintTracker(
      {
        notify: (domain) => emitted.push(domain),
        hasSubscribersFor: () => true,
      },
      {
        hostFeedChats: async () => {
          const gate = pendingGate;
          if (gate) {
            pendingGate = undefined;
            gate.entered();
            await gate.release;
          }
          return {
            summaries: summaries.map((row) => ({ ...row })),
            botChatIds: new Set(botChatIds),
          };
        },
      },
      { debounceMs: 5 },
    );

    await tracker.seedBaseline();
    assert.deepEqual(emitted, []);

    // Second subscriber's seed is in flight while a visible chat changes v1 -> v2.
    const secondGate = armReadGate();
    const secondSeed = tracker.seedBaseline();
    await secondGate.entered;
    summaries = [{ id: "chat-user-1", title: "v2" }];
    const racedChange = tracker.noteChatsChanged();
    secondGate.release();
    await Promise.all([secondSeed, racedChange]);
    assert.deepEqual(
      emitted,
      ["chats"],
      "later seedBaseline must emit when visible summaries changed",
    );

    // Third subscriber's seed is in flight while only a Bot chat changes -> still suppressed.
    const thirdGate = armReadGate();
    const thirdSeed = tracker.seedBaseline();
    await thirdGate.entered;
    botChatIds.add("chat-bot-2");
    const botOnlyChange = tracker.noteChatsChanged();
    thirdGate.release();
    await Promise.all([thirdSeed, botOnlyChange]);
    assert.deepEqual(
      emitted,
      ["chats"],
      "Bot-only change racing seedBaseline must never emit a chats hint",
    );
  }
});

test("createAidenRemoteInboxHintTracker scales to 5,000 frozen summaries and handles structural equality fallback", async () => {
  // 1. 5,000 frozen summaries (same object references for unchanged rows, matching hostFeedChats()).
  {
    const summaries: Array<{ id: string; title: string; updatedAt: string }> = [];
    for (let i = 0; i < 5_000; i += 1) {
      summaries.push({
        id: `chat-${String(i).padStart(4, "0")}`,
        title: `Chat ${i}`,
        updatedAt: "2026-12-04T10:00:00.000Z",
      });
    }
    const botChatIds = new Set(["bot-chat-1"]);
    const emitted: AidenRemoteInboxHintDomain[] = [];
    const tracker = createAidenRemoteInboxHintTracker(
      {
        notify: (domain) => emitted.push(domain),
        hasSubscribersFor: () => true,
      },
      {
        hostFeedChats: async () => ({ summaries, botChatIds }),
      },
      { debounceMs: 0 },
    );

    await tracker.seedBaseline();
    assert.deepEqual(emitted, []);

    // Unchanged 5,000 rows (even when the same array is reused) -> no hint.
    botChatIds.add("bot-chat-2");
    await tracker.noteChatsChanged();
    assert.deepEqual(emitted, []);

    // Mutate only the very last row (replacing the row object in-place in the array).
    summaries[4_999] = { ...summaries[4_999]!, title: "Updated last chat" };
    await tracker.noteChatsChanged();
    assert.deepEqual(emitted, ["chats"]);

    // Run notifications: bot chat suppressed, visible non-bot chat emitted.
    await tracker.noteRunChanged("bot-chat-1", false);
    assert.deepEqual(emitted, ["chats"]);
    await tracker.noteRunChanged("chat-4999", false);
    assert.deepEqual(emitted, ["chats", "runs"]);
  }

  // 2. Structural equality fallback with freshly cloned nested objects and explicit undefined fields.
  {
    let rows: Array<Record<string, unknown>> = [
      {
        id: "chat-1",
        title: "Forked",
        forkedFrom: {
          chatId: "parent",
          messageId: "m-1",
          position: "after",
          at: "2026-01-01T00:00:00.000Z",
        },
        pinnedAt: undefined,
      },
    ];
    const emitted: AidenRemoteInboxHintDomain[] = [];
    const tracker = createAidenRemoteInboxHintTracker(
      {
        notify: (domain) => emitted.push(domain),
        hasSubscribersFor: () => true,
      },
      {
        hostFeedChats: async () => ({
          summaries: rows.map((row) => structuredClone(row)),
          botChatIds: new Set(),
        }),
      },
      { debounceMs: 0 },
    );

    await tracker.seedBaseline();
    // Same JSON value (with undefined key omitted) -> must NOT emit.
    rows = [
      {
        id: "chat-1",
        title: "Forked",
        forkedFrom: {
          chatId: "parent",
          messageId: "m-1",
          position: "after",
          at: "2026-01-01T00:00:00.000Z",
        },
      },
    ];
    await tracker.noteChatsChanged();
    assert.deepEqual(emitted, []);

    // Nested field change -> MUST emit.
    rows = [
      {
        id: "chat-1",
        title: "Forked",
        forkedFrom: {
          chatId: "parent",
          messageId: "m-1",
          position: "before",
          at: "2026-01-01T00:00:00.000Z",
        },
      },
    ];
    await tracker.noteChatsChanged();
    assert.deepEqual(emitted, ["chats"]);

    // Adding a row -> MUST emit.
    rows = [...rows, { id: "chat-2", title: "Second" }];
    await tracker.noteChatsChanged();
    assert.deepEqual(emitted, ["chats", "chats"]);
  }
});
