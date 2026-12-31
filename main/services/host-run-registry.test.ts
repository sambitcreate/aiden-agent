import assert from "node:assert/strict";
import test from "node:test";
import {
  HostRunRegistry,
  type HostRunEvent,
  type HostRunRead,
  type HostRunRegistryOptions,
  type HostRunSummary,
} from "./host-run-registry.js";

function harness(options: Partial<HostRunRegistryOptions> = {}) {
  const clock = { now: 1_000 };
  const registry = new HostRunRegistry({ now: () => clock.now, epoch: "epoch-test", ...options });
  const changes: Array<{ summary: HostRunSummary; removed: boolean }> = [];
  registry.onChange((summary, removed) => changes.push({ summary, removed }));
  return { clock, registry, changes };
}

function last<T>(items: readonly T[]): T {
  assert.ok(items.length > 0);
  return items[items.length - 1]!;
}

function events(read: HostRunRead): HostRunEvent[] {
  assert.equal(read.kind, "events");
  return read.events;
}

const question = {
  question: "Which branch should I target?",
  header: "Branch",
  options: [
    { label: "main", description: "The default branch." },
    { label: "release", description: "The release branch." },
  ],
};

function questionnaire(promptId: string, runId: string) {
  return {
    version: 1,
    promptId,
    streamId: runId,
    toolCallId: "call-q",
    questions: [question],
    expiresAt: "2026-10-02T12:00:00.000Z",
  };
}

function approval(approvalId: string) {
  return { approvalId, summary: "Run npm test", toolCallId: "call-a", toolName: "run_command" };
}

/** A complete, valid scheduled-task approval detail with a chosen prompt. */
function scheduleDetails(prompt = "Summarize inbox changes.") {
  return {
    kind: "scheduled-task",
    action: "create",
    taskId: null,
    expectedUpdatedAt: null,
    enabled: true,
    name: "Inbox monitor",
    prompt,
    script: null,
    cron: "0 9 * * *",
    timezone: "UTC",
    nextRunAt: 2_000_000_000_000,
    notify: true,
    mode: "llm",
    permission: "full",
    workspaceId: null,
    workspaceName: null,
    mcpServerIds: ["gmail"],
    mcpServerNames: ["Gmail"],
    providerId: "local-provider",
    providerName: "Local Provider",
    model: "local-model",
    modelName: "Local Model",
    legacyGlobalMcp: false,
    schedulerEnabled: true,
  };
}

test("begin journals run_started once and announces the run", () => {
  const { registry, changes } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.begin({ runId: "run-1", chatId: "chat-other", origin: "remote" });

  const read = registry.read("run-1", 0);
  assert.deepEqual(events(read), [
    {
      runId: "run-1",
      sequence: 1,
      timestamp: new Date(1_000).toISOString(),
      type: "run_started",
      terminal: false,
      payload: { chatId: "chat-1", origin: "renderer" },
    },
  ]);
  assert.equal(read.epoch, "epoch-test");
  assert.equal(read.summary.state, "working");
  assert.equal(read.summary.chatId, "chat-1");
  assert.equal(read.summary.origin, "renderer");
  assert.equal(changes.length, 1);
  assert.equal(changes[0]!.removed, false);
  assert.equal(changes[0]!.summary.runId, "run-1");
});

test("unread deltas fold into one event without announcing a change", () => {
  const { registry, changes } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  for (const delta of ["Hel", "lo", " there"]) registry.publish("run-1", "chat:delta", { delta });

  const read = registry.read("run-1", 1);
  assert.deepEqual(
    events(read).map(({ sequence, type, payload }) => ({ sequence, type, payload })),
    [{ sequence: 2, type: "text_delta", payload: { text: "Hello there" } }],
  );
  assert.equal(read.summary.lastSequence, 2);
  assert.equal(changes.length, 1, "only begin announced a change");
});

test("a delta read by an observer is final, so later text takes the next sequence", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:delta", { delta: "Hel" });
  registry.publish("run-1", "chat:delta", { delta: "lo" });
  const seen = events(registry.read("run-1", 1));
  registry.publish("run-1", "chat:delta", { delta: " the" });
  registry.publish("run-1", "chat:delta", { delta: "re" });
  const next = events(registry.read("run-1", last(seen).sequence));

  assert.deepEqual(
    seen.map(({ sequence, payload }) => [sequence, payload.text]),
    [[2, "Hello"]],
  );
  assert.deepEqual(
    next.map(({ sequence, payload }) => [sequence, payload.text]),
    [[3, " there"]],
  );
  // A reader that resumes from the start still sees every character once.
  assert.equal(
    events(registry.read("run-1", 1))
      .map(({ payload }) => payload.text)
      .join(""),
    "Hello there",
  );
});

test("folding keeps deltas ordered around other events and closes after its window", () => {
  const { registry, clock } = harness({ deltaCoalesceMs: 250 });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:delta", { delta: "a" });
  registry.publish("run-1", "chat:delta", { delta: "b" });
  registry.publish("run-1", "chat:reasoning-delta", { delta: "think" });
  registry.publish("run-1", "chat:reasoning-delta", { delta: "ing" });
  registry.publish("run-1", "chat:delta", { delta: "c" });
  registry.publish("run-1", "chat:tool", { phase: "call", toolName: "read_file" });
  registry.publish("run-1", "chat:delta", { delta: "d" });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish("run-1", "chat:delta", { delta: "e" });
  clock.now += 249;
  registry.publish("run-1", "chat:delta", { delta: "f" });
  clock.now += 1;
  registry.publish("run-1", "chat:delta", { delta: "g" });
  registry.publish("run-1", "chat:done", {});

  assert.deepEqual(
    events(registry.read("run-1", 1)).map(({ type, payload }) =>
      typeof payload.text === "string" ? `${type}:${payload.text}` : type,
    ),
    [
      "text_delta:ab",
      "reasoning_delta:thinking",
      "text_delta:c",
      "tool_started",
      "text_delta:d",
      "approval_required",
      "text_delta:ef",
      "text_delta:g",
      "done",
    ],
  );
});

test("a folded delta stays within the text bound and a frame mobile clients accept", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const chunk = "x".repeat(150_000);
  registry.publish("run-1", "chat:delta", { delta: chunk });
  registry.publish("run-1", "chat:delta", { delta: chunk });
  // Control characters serialize as six-byte escapes.
  const escaped = "\u0001".repeat(20_000);
  for (let index = 0; index < 5; index += 1)
    registry.publish("run-1", "chat:delta", { delta: escaped });

  const texts = events(registry.read("run-1", 1));
  assert.deepEqual(
    texts.slice(0, 2).map(({ payload }) => (payload.text as string).length),
    [150_000, 150_000],
  );
  assert.equal(
    texts
      .slice(2)
      .map(({ payload }) => payload.text)
      .join(""),
    escaped.repeat(5),
  );
  assert.ok(texts.length > 3, "escaped text split before a frame grew too large");
  for (const event of texts) assert.ok(Buffer.byteLength(JSON.stringify(event)) <= 1_048_576);
});

test("a late observer replays a long answer instead of needing a snapshot", () => {
  const { registry, clock } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  // 10,000 tokens over 50 seconds, well past the 4,096-event journal cap.
  for (let token = 0; token < 10_000; token += 1) {
    clock.now += 5;
    registry.publish("run-1", "chat:delta", { delta: "t " });
  }
  registry.publish("run-1", "chat:done", {});

  const read = registry.read("run-1", 0);
  assert.equal(read.kind, "events");
  const replayed = read.events;
  assert.ok(replayed.length < 400, `journal holds ${replayed.length} events`);
  assert.equal(
    replayed
      .filter(({ type }) => type === "text_delta")
      .map(({ payload }) => payload.text)
      .join(""),
    "t ".repeat(10_000),
  );
  assert.equal(last(replayed).type, "done");
});

test("a run needs approval until its last pending approval resolves", () => {
  const { registry, changes } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "remote" });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish("run-1", "chat:approval", approval("approval-2"));
  registry.publish("run-1", "chat:delta", { delta: "still streaming" });

  let summary = registry.summary("run-1")!;
  assert.equal(summary.state, "needs_approval");
  assert.deepEqual(summary.pendingApprovalIds, ["approval-1", "approval-2"]);

  registry.resolveAttention("approval-1");
  summary = registry.summary("run-1")!;
  assert.equal(summary.state, "needs_approval");
  assert.deepEqual(summary.pendingApprovalIds, ["approval-2"]);

  registry.resolveAttention("approval-2");
  summary = registry.summary("run-1")!;
  assert.equal(summary.state, "working");
  assert.deepEqual(summary.pendingApprovalIds, []);

  const journal = events(registry.read("run-1", 1));
  assert.deepEqual(
    journal.map(({ type }) => type),
    [
      "approval_required",
      "approval_required",
      "text_delta",
      "approval_resolved",
      "approval_resolved",
    ],
  );
  assert.deepEqual(journal[0]!.payload, {
    approvalId: "approval-1",
    summary: "Run npm test",
    toolCallId: "call-a",
    toolName: "run_command",
  });
  assert.deepEqual(journal[4]!.payload, { approvalId: "approval-2" });
  // begin, two arrivals and two resolutions; the delta announced nothing.
  assert.equal(changes.length, 5);
});

test("a pending approval outranks a pending question, which then needs input", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:questionnaire", questionnaire("prompt-1", "run-1"));
  registry.publish("run-1", "chat:approval", approval("approval-1"));

  let summary = registry.summary("run-1")!;
  assert.equal(summary.state, "needs_approval");
  assert.deepEqual(summary.pendingQuestionIds, ["prompt-1"]);

  registry.resolveAttention("approval-1");
  summary = registry.summary("run-1")!;
  assert.equal(summary.state, "needs_input");
  assert.deepEqual(summary.pendingApprovalIds, []);
  assert.deepEqual(summary.pendingQuestionIds, ["prompt-1"]);

  registry.resolveAttention("prompt-1");
  assert.equal(registry.summary("run-1")!.state, "working");
  const journal = events(registry.read("run-1", 1));
  assert.deepEqual(journal[0]!.payload, {
    promptId: "prompt-1",
    questions: [{ ...question, multiSelect: false }],
    toolCallId: "call-q",
    expiresAt: "2026-10-02T12:00:00.000Z",
  });
  assert.deepEqual(last(journal).payload, { promptId: "prompt-1" });
});

test("chat:done ends the run, clears pending prompts and freezes the journal", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  registry.publish("run-1", "chat:done", {
    chat: {
      messages: [
        { id: "user-1", role: "user" },
        { id: "assistant-1", role: "assistant" },
      ],
    },
  });

  const summary = registry.summary("run-1")!;
  assert.equal(summary.state, "done");
  assert.deepEqual(summary.pendingApprovalIds, []);
  const outcome = last(events(registry.read("run-1", 0)));
  assert.equal(outcome.type, "done");
  assert.equal(outcome.terminal, true);
  assert.deepEqual(outcome.payload, { messageId: "assistant-1" });

  registry.publish("run-1", "chat:delta", { delta: "late" });
  registry.publish("run-1", "chat:approval", approval("approval-2"));
  registry.resolveAttention("approval-1");
  assert.equal(registry.summary("run-1")!.lastSequence, summary.lastSequence);
  assert.equal(registry.summary("run-1")!.state, "done");
});

test("a cancelled chat:done ends the run as cancelled", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:done", { cancelled: true });

  assert.equal(registry.summary("run-1")!.state, "cancelled");
  const last = events(registry.read("run-1", 1))[0]!;
  assert.equal(last.type, "cancelled");
  assert.equal(last.terminal, true);
});

test("settling a run without an outcome fails it exactly once", () => {
  const { registry, changes } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "headless" });
  registry.publish("run-1", "chat:questionnaire", questionnaire("prompt-1", "run-1"));
  registry.settle("run-1");
  registry.settle("run-1");

  const summary = registry.summary("run-1")!;
  assert.equal(summary.state, "failed");
  assert.deepEqual(summary.pendingQuestionIds, []);
  const journal = events(registry.read("run-1", 2));
  assert.equal(journal.length, 1);
  assert.equal(journal[0]!.type, "error");
  assert.equal(journal[0]!.terminal, true);
  assert.equal(journal[0]!.payload.code, "run_ended_without_outcome");
  assert.equal(last(changes).summary.state, "failed");

  // A run that already reached its outcome is left alone.
  registry.begin({ runId: "run-2", chatId: "chat-1", origin: "headless" });
  registry.publish("run-2", "chat:done", {});
  registry.settle("run-2");
  assert.equal(registry.summary("run-2")!.state, "done");
  assert.equal(registry.summary("run-2")!.lastSequence, 2);
});

test("a cursor behind per-run retention must snapshot while a recent cursor replays", () => {
  const { registry } = harness({ maxEventsPerRun: 5, deltaCoalesceMs: 0 });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  for (let index = 0; index < 10; index += 1) {
    registry.publish("run-1", "chat:delta", { delta: `d${index}` });
  }
  const last = registry.summary("run-1")!.lastSequence;
  assert.equal(last, 11);

  const behind = registry.read("run-1", 0);
  assert.equal(behind.kind, "snapshot_required");
  assert.equal(behind.epoch, "epoch-test");
  assert.equal(behind.summary.lastSequence, 11);

  assert.deepEqual(
    events(registry.read("run-1", last - 2)).map(({ sequence }) => sequence),
    [10, 11],
  );
  // The oldest retained event is still reachable from just before it.
  assert.deepEqual(
    events(registry.read("run-1", 6)).map(({ sequence }) => sequence),
    [7, 8, 9, 10, 11],
  );
});

test("read rejects an unknown run or a cursor ahead of the journal", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  assert.throws(() => registry.read("run-1", 2), RangeError);
  assert.throws(() => registry.read("missing", 0), RangeError);
  assert.deepEqual(events(registry.read("run-1", 1)), []);
});

test("terminal runs past retention are pruned lazily and their observers woken", () => {
  const { clock, registry, changes } = harness({ terminalRetentionMs: 60_000 });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  let wakes = 0;
  registry.subscribe("run-1", () => {
    wakes += 1;
  });
  registry.publish("run-1", "chat:done", {});
  assert.equal(wakes, 1);

  clock.now += 60_000;
  assert.deepEqual(
    registry.list().map(({ runId }) => runId),
    ["run-1"],
  );

  clock.now += 1;
  assert.deepEqual(registry.list(), []);
  assert.equal(wakes, 2);
  assert.equal(registry.summary("run-1"), undefined);
  assert.throws(() => registry.read("run-1", 0), RangeError);
  const removal = last(changes);
  assert.equal(removal.removed, true);
  assert.equal(removal.summary.runId, "run-1");
  assert.equal(removal.summary.state, "done");
});

test("the total byte budget evicts terminal runs before trimming live ones", () => {
  const { registry, changes } = harness({ maxTotalEventBytes: 4_000, deltaCoalesceMs: 0 });
  const kilobyte = "x".repeat(1_000);
  registry.begin({ runId: "finished", chatId: "chat-1", origin: "renderer" });
  registry.publish("finished", "chat:delta", { delta: kilobyte });
  registry.publish("finished", "chat:done", {});
  registry.begin({ runId: "live", chatId: "chat-2", origin: "remote" });
  registry.publish("live", "chat:delta", { delta: kilobyte });
  registry.publish("live", "chat:delta", { delta: kilobyte });
  assert.deepEqual(
    registry.list().map(({ runId }) => runId),
    ["finished", "live"],
  );

  registry.publish("live", "chat:delta", { delta: kilobyte });
  assert.deepEqual(
    registry.list().map(({ runId }) => runId),
    ["live"],
  );
  assert.deepEqual(
    changes.filter(({ removed }) => removed).map(({ summary }) => summary.runId),
    ["finished"],
  );
  assert.equal(events(registry.read("live", 0)).length, 4, "the live run kept its whole journal");

  // With no terminal run left to evict, the live run loses its oldest events.
  registry.publish("live", "chat:delta", { delta: kilobyte });
  assert.equal(registry.read("live", 0).kind, "snapshot_required");
  assert.deepEqual(
    events(registry.read("live", 4)).map(({ sequence }) => sequence),
    [5],
  );
});

test("the run cap evicts the oldest terminal run, then the oldest-updated live run", () => {
  const { clock, registry, changes } = harness({ maxRuns: 2 });
  registry.begin({ runId: "a", chatId: "chat-1", origin: "renderer" });
  clock.now += 1;
  registry.begin({ runId: "b", chatId: "chat-1", origin: "renderer" });
  clock.now += 1;
  registry.publish("b", "chat:done", {});
  clock.now += 1;
  registry.begin({ runId: "c", chatId: "chat-1", origin: "renderer" });
  assert.deepEqual(
    registry.list().map(({ runId }) => runId),
    ["a", "c"],
  );

  clock.now += 1;
  registry.publish("a", "chat:delta", { delta: "keep a fresh" });
  clock.now += 1;
  registry.begin({ runId: "d", chatId: "chat-1", origin: "renderer" });
  assert.deepEqual(
    registry.list().map(({ runId }) => runId),
    ["a", "d"],
  );
  assert.deepEqual(
    changes.filter(({ removed }) => removed).map(({ summary }) => summary.runId),
    ["b", "c"],
  );
});

test("currentRunForChat returns the chat's newest retained run", () => {
  const { clock, registry } = harness();
  registry.begin({ runId: "run-b", chatId: "chat-1", origin: "renderer" });
  registry.begin({ runId: "run-a", chatId: "chat-1", origin: "renderer" });
  assert.equal(registry.currentRunForChat("chat-1")!.runId, "run-b", "ties break by runId");

  clock.now += 1;
  registry.begin({ runId: "run-0", chatId: "chat-1", origin: "remote" });
  registry.begin({ runId: "run-z", chatId: "chat-2", origin: "remote" });
  assert.equal(registry.currentRunForChat("chat-1")!.runId, "run-0");
  assert.equal(registry.currentRunForChat("chat-3"), undefined);
});

test("malformed or oversized payloads never throw", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const channels = [
    "chat:delta",
    "chat:reasoning-delta",
    "chat:status",
    "chat:tool",
    "chat:timeline",
    "chat:approval",
    "chat:questionnaire",
    "remote:changed",
  ] as const;
  const cyclic: Record<string, unknown> = {};
  cyclic.self = cyclic;
  const malformed: unknown[] = [
    null,
    undefined,
    [],
    ["a"],
    42,
    "text",
    { details: () => 1 },
    cyclic,
  ];
  for (const channel of channels) {
    for (const payload of malformed) {
      assert.doesNotThrow(() => registry.publish("run-1", channel, payload));
    }
  }
  assert.doesNotThrow(() => registry.publish("missing", "chat:delta", { delta: "x" }));
  assert.deepEqual(registry.summary("run-1")!.pendingApprovalIds, []);
  assert.deepEqual(registry.summary("run-1")!.pendingQuestionIds, []);

  registry.publish("run-1", "chat:approval", {
    approvalId: "a".repeat(129),
    summary: "too long id",
  });
  registry.publish("run-1", "chat:approval", {
    approvalId: "approval-1",
    summary: "s".repeat(10_000),
    toolName: "t".repeat(500),
    toolCallId: "c".repeat(500),
    details: { kind: "scheduled-task", render: () => "not cloneable" },
  });
  const summary = registry.summary("run-1")!;
  assert.deepEqual(summary.pendingApprovalIds, ["approval-1"]);
  const required = events(registry.read("run-1", summary.lastSequence - 1))[0]!;
  assert.equal((required.payload.summary as string).length, 2_000);
  assert.equal((required.payload.toolName as string).length, 120);
  assert.equal((required.payload.toolCallId as string).length, 128);
  assert.equal("details" in required.payload, false);

  registry.publish("run-1", "chat:questionnaire", {
    ...questionnaire("prompt-1", "run-1"),
    questions: [],
  });
  assert.deepEqual(registry.summary("run-1")!.pendingQuestionIds, []);
});

test("approval scopes and details are copied into the journal", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const details = scheduleDetails();
  registry.publish("run-1", "chat:approval", {
    ...approval("approval-1"),
    scopes: ["chat", "bogus", "once"],
    details,
  });
  details.mcpServerNames[0] = "Mutated after publish";

  const payload = events(registry.read("run-1", 1))[0]!.payload;
  assert.deepEqual(payload.scopes, ["chat", "once"]);
  assert.deepEqual(payload.details, scheduleDetails());
});

test("observers never see approval detail fields outside the declared shape", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const woken: string[] = [];
  registry.subscribe("run-1", () => {
    woken.push(JSON.stringify(registry.read("run-1", 0)));
  });
  const secret = "classifier-secret-7f3a";
  registry.publish("run-1", "chat:approval", {
    ...approval("approval-known"),
    details: { ...scheduleDetails(), state: { classifier: secret } },
  });
  registry.publish("run-1", "chat:approval", {
    ...approval("approval-unknown"),
    details: { kind: "permission-classifier", state: { classifier: secret } },
  });

  const [known, unknown] = events(registry.read("run-1", 1));
  assert.deepEqual(known!.payload.details, scheduleDetails());
  assert.equal("details" in unknown!.payload, false);
  assert.equal(unknown!.payload.detailsOmitted, true);
  assert.equal(woken.length, 2);
  for (const view of [...woken, JSON.stringify(registry.read("run-1", 0))]) {
    assert.equal(view.includes(secret), false);
  }
});

test("an oversized approval detail cannot push retained events past the byte budgets", () => {
  // Each detail fits the default allowance but not these smaller budgets.
  const { registry } = harness({ maxEventBytesPerRun: 32 * 1_024, maxTotalEventBytes: 64 * 1_024 });
  const details = scheduleDetails("p".repeat(30 * 1_024));
  for (const runId of ["run-1", "run-2", "run-3", "run-4"]) {
    registry.begin({ runId, chatId: `chat-${runId}`, origin: "renderer" });
    registry.publish(runId, "chat:approval", { ...approval(`approval-${runId}`), details });
  }

  let retainedBytes = 0;
  for (const runId of ["run-1", "run-2", "run-3", "run-4"]) {
    assert.equal(registry.summary(runId)?.state, "needs_approval");
    assert.deepEqual(registry.summary(runId)?.pendingApprovalIds, [`approval-${runId}`]);
    const retained = events(registry.read(runId, 0));
    const required = last(retained);
    assert.equal(required.type, "approval_required");
    assert.equal(required.payload.approvalId, `approval-${runId}`);
    assert.equal("details" in required.payload, false);
    assert.equal(required.payload.detailsOmitted, true);
    for (const event of retained) retainedBytes += Buffer.byteLength(JSON.stringify(event));
  }
  assert.ok(retainedBytes <= 64 * 1_024, `retained ${retainedBytes} bytes`);
});

test("approval details are counted with the rest of the prompt against the allowance", () => {
  // An 8 KiB run budget leaves a 4 KiB allowance for the whole prompt.
  const details = scheduleDetails("p".repeat(2_500));
  const published = (summary: string) => {
    const { registry } = harness({ maxEventBytesPerRun: 8 * 1_024, maxRuns: 1 });
    registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
    registry.publish("run-1", "chat:approval", { ...approval("approval-1"), summary, details });
    return last(events(registry.read("run-1", 0))).payload;
  };

  assert.deepEqual(published("Run npm test").details, details);
  const crowded = published("s".repeat(2_000));
  assert.equal("details" in crowded, false);
  assert.equal(crowded.detailsOmitted, true);
  assert.equal(crowded.summary, "s".repeat(2_000));
});

test("returned events and summaries are copies", () => {
  const { registry } = harness();
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  registry.publish("run-1", "chat:approval", approval("approval-1"));

  const first = events(registry.read("run-1", 0));
  first[0]!.payload.chatId = "tampered";
  first[1]!.type = "tampered";
  registry.summary("run-1")!.pendingApprovalIds.push("tampered");
  registry.list()[0]!.pendingApprovalIds.length = 0;

  const again = events(registry.read("run-1", 0));
  assert.equal(again[0]!.payload.chatId, "chat-1");
  assert.equal(again[1]!.type, "approval_required");
  assert.deepEqual(registry.summary("run-1")!.pendingApprovalIds, ["approval-1"]);
});

test("each registry has its own epoch unless one is supplied", () => {
  const first = new HostRunRegistry({ now: () => 0 });
  const second = new HostRunRegistry({ now: () => 0 });
  assert.notEqual(first.epoch, second.epoch);
  assert.ok(first.epoch.length > 0);
  assert.equal(new HostRunRegistry({ now: () => 0, epoch: "fixed" }).epoch, "fixed");
});

test("subscribers are woken per append until they unsubscribe, and faulty observers are contained", () => {
  const { registry } = harness();
  registry.onChange(() => {
    throw new Error("listener fault");
  });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const seen: number[] = [];
  registry.subscribe("run-1", () => {
    throw new Error("wake fault");
  });
  const unsubscribe = registry.subscribe("run-1", () => {
    seen.push(registry.summary("run-1")!.lastSequence);
  });
  registry.publish("run-1", "chat:delta", { delta: "a" });
  registry.publish("run-1", "chat:approval", approval("approval-1"));
  unsubscribe();
  registry.publish("run-1", "chat:delta", { delta: "b" });

  assert.deepEqual(seen, [2, 3]);
  assert.equal(registry.summary("run-1")!.lastSequence, 4);
  assert.equal(registry.summary("run-1")!.state, "needs_approval");
});

test("head-indexed trim across compaction threshold preserves contiguous sequence window and snapshot cursors", () => {
  const { registry } = harness({
    maxEventsPerRun: 12,
    maxEventBytesPerRun: 512 * 1024,
    maxTotalEventBytes: 2 * 1024 * 1024,
    deltaCoalesceMs: 0,
  });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  for (let index = 0; index < 700; index += 1) {
    registry.publish("run-1", "chat:delta", { delta: `chunk-${index}` });
  }
  const summary = registry.summary("run-1")!;
  assert.equal(summary.lastSequence, 701);

  const missed = registry.read("run-1", 0);
  assert.equal(missed.kind, "snapshot_required");
  assert.equal(missed.nextSequence, 701 - 12 + 1);

  const tail = events(registry.read("run-1", missed.nextSequence - 1));
  assert.equal(tail.length, 12);
  assert.deepEqual(
    tail.map((event) => event.sequence),
    Array.from({ length: 12 }, (_, idx) => missed.nextSequence + idx),
  );
  assert.equal(tail[0]!.payload.text, "chunk-688");
  assert.equal(tail[11]!.payload.text, "chunk-699");
});

test("incremental extendOpenDelta matches JSON UTF-8 byte limits and enforces coalescing ceiling", () => {
  let now = 1_000;
  const registry = new HostRunRegistry({
    now: () => now,
    deltaCoalesceMs: 60_000,
    maxEventsPerRun: 100,
    maxEventBytesPerRun: 2 * 1024 * 1024,
    maxTotalEventBytes: 4 * 1024 * 1024,
  });
  registry.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const multiByteChunk = '😀\n"quote"\\slash'.repeat(500);
  for (let index = 0; index < 35; index += 1) {
    now += 1;
    registry.publish("run-1", "chat:delta", { delta: multiByteChunk });
  }
  const retained = events(registry.read("run-1", 1));
  assert.ok(retained.length >= 2, "expected coalescing to split once 256 KiB ceiling approached");
  for (const event of retained) {
    assert.ok(
      Buffer.byteLength(JSON.stringify(event), "utf8") <= 256 * 1024,
      "coalesced event must stay within MAX_COALESCED_DELTA_EVENT_BYTES",
    );
  }
  const combined = retained.map((event) => String(event.payload.text)).join("");
  assert.equal(combined, multiByteChunk.repeat(35));
});

test("publish throttles expiration sweeps to 30s while read and list prune immediately", () => {
  let now = 1_000;
  const registry = new HostRunRegistry({
    now: () => now,
    terminalRetentionMs: 5_000,
  });
  registry.begin({ runId: "run-expired", chatId: "chat-old", origin: "renderer" });
  registry.publish("run-expired", "chat:done", {});

  now = 2_000;
  registry.begin({ runId: "run-live", chatId: "chat-live", origin: "renderer" });
  // Advance past run-expired's retention (2_000 + 5_000 = 7_000), still within 30s of lastPruneAt (2_000).
  now = 10_000;
  registry.publish("run-live", "chat:delta", { delta: "hi" });
  // Before 30s window elapses, publish skips full prune; explicit read/list prunes immediately.
  assert.equal(registry.summary("run-expired"), undefined);

  // Advance past 30s since last prune (now = 41_000); publish prunes expired terminal runs itself.
  registry.begin({ runId: "run-expired-2", chatId: "chat-old-2", origin: "renderer" });
  registry.publish("run-expired-2", "chat:done", {});
  now = 80_000;
  registry.publish("run-live", "chat:delta", { delta: "after-30s" });
  assert.equal(registry.list().filter((entry) => entry.runId === "run-expired-2").length, 0);
});
