import assert from "node:assert/strict";
import test from "node:test";
import {
  createAssistantMessageEventStream,
  createModels,
  type Api,
  type AssistantMessage,
  type Model,
} from "@earendil-works/pi-ai";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { createSubagentAuthorityV2, type SubagentAuthorityV2 } from "./authority-v2.js";
import {
  BackgroundSubagentLifecycleV2,
  MAX_BACKGROUND_TASK_CHARS_V2,
  MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2,
  parseBackgroundSubagentManagementRequestV2,
  parseBackgroundSubagentRunV2,
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import {
  BackgroundSubagentCoordinatorV2,
  type PreparedBackgroundSubagentRunV2,
} from "./background-subagent-coordinator-v2.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import {
  createBackgroundSubagentReadinessGate,
  createBackgroundSubagentRuntimeV2,
  type BackgroundSubagentLaunchInputV2,
} from "./background-subagent-runtime-core.js";
import { SubagentRuntimeRegistry } from "./child-agent-runtime.js";
import {
  DEFAULT_BACKGROUND_HOSTED_CONCURRENCY,
  SubagentConcurrencyGate,
} from "./concurrency-gate.js";
import { SubagentControlMainV2 } from "./subagent-control-main.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { createSubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
import type { SubagentRunStoreStorage } from "./subagent-run-store-io.js";
import { createSubagentRunStoreV2 } from "./subagent-run-store-v2-core.js";
import { buildProductionSubagentChildTools } from "./subagent-tool-assembly.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { runSubagentChild } from "./subagent-child-runner.js";
import { SUBAGENT_READ_TOOL_NAMES } from "./capability-profile.js";

class MemoryBackgroundStore implements BackgroundSubagentStoreV2 {
  readonly records = new Map<string, BackgroundSubagentRunV2>();
  rejectNextPut = false;

  async get(runId: string) {
    return structuredClone(this.records.get(runId) ?? null);
  }

  async put(run: BackgroundSubagentRunV2, expectedRevision: number | null) {
    if (this.rejectNextPut) {
      this.rejectNextPut = false;
      return false;
    }
    const current = this.records.get(run.snapshot.runId);
    if (
      expectedRevision === null
        ? current !== undefined
        : current?.snapshot.revision !== expectedRevision
    ) {
      return false;
    }
    this.records.set(run.snapshot.runId, structuredClone(run));
    return true;
  }

  async list() {
    return structuredClone([...this.records.values()]);
  }
}

class MemoryFileStorage implements SubagentRunStoreStorage {
  private contents: Buffer | undefined;
  private generation = 0;

  seed(data: unknown): void {
    this.contents = Buffer.from(`${JSON.stringify(data, null, 2)}\n`, "utf8");
    this.generation += 1;
  }

  async cleanup(): Promise<boolean> {
    return false;
  }

  async read() {
    if (!this.contents) {
      return { status: "missing" as const, contents: undefined, generation: "missing" as const };
    }
    return {
      status: "data" as const,
      contents: Buffer.from(this.contents),
      generation: `gen-${this.generation}`,
    };
  }

  async write(expected: string, nextContents: string): Promise<string> {
    const currentGen = this.contents ? `gen-${this.generation}` : "missing";
    if (expected !== currentGen) throw new Error("generation conflict");
    this.contents = Buffer.from(nextContents, "utf8");
    this.generation += 1;
    return `gen-${this.generation}`;
  }

  async syncDirectory(): Promise<void> {}
  async close(): Promise<void> {}
}

function committedEmptyV2Db() {
  return {
    version: 2,
    storeRevision: 1,
    migration: {
      status: "committed",
      adapterVersion: 1,
      source: "missing",
      sourceGeneration: "missing",
      sourceSha256: "0".repeat(64),
      migratedAt: 1,
    },
    snapshots: [],
    manifests: [],
    approvals: [],
    effects: [],
    backgroundRuns: [],
    pendingChatDeletions: [],
    deletionTransactions: [],
  };
}

function makeAuthority(overrides: Partial<SubagentAuthorityV2> = {}): SubagentAuthorityV2 {
  const runId = overrides.runId ?? "run-bg-1";
  return createSubagentAuthorityV2({
    grantId: `grant-${runId}`,
    treeRootId: runId,
    runId,
    depth: 1,
    authorityRevision: 2,
    generationId: `gen-${runId}`,
    chatId: "chat-bg-1",
    workspaceId: "workspace-bg-1",
    workspaceRevision: "a".repeat(64),
    ownerDocumentId: "doc-window-1",
    providerFingerprint: "b".repeat(64),
    modelFingerprint: "c".repeat(64),
    contextRevision: "d".repeat(64),
    execution: "background",
    context: "fresh",
    thinkingLevel: "low",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      deadlineMs: 30_000,
      maxTurns: 8,
      maxToolCalls: 32,
      maxOutputChars: 64_000,
      maxTokens: 64_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 1,
    },
    expiresAt: 99_000_000_000_000,
    ...overrides,
  });
}

function makeSnapshot(
  auth: SubagentAuthorityV2 = makeAuthority(),
  overrides: Partial<SubagentRunSnapshotV2> = {},
): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: auth.runId,
    groupId: `group-${auth.runId}`,
    generationId: auth.generationId,
    childId: `child-${auth.runId}`,
    chatId: auth.chatId,
    workspaceId: auth.workspaceId,
    revision: 1,
    role: "scout",
    label: "Background scout",
    taskPreview: "Inspect code",
    state: "queued",
    activity: "Queued",
    startedAt: 10,
    updatedAt: 10,
    modelId: "test-model",
    turns: 0,
    tools: 0,
    tokens: 0,
    warnings: [],
    depth: auth.depth,
    execution: auth.execution,
    context: auth.context,
    authorityRevision: auth.authorityRevision,
    ...overrides,
  };
}

function makeModel(id = "test-model"): Model<Api> {
  return {
    id,
    name: id,
    api: "openai-completions",
    provider: "test-provider",
    baseUrl: "https://test.invalid/v1",
    reasoning: false,
    input: ["text"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 32_768,
    maxTokens: 4_096,
  };
}

function assistantMsg(model: Model<Api>, text: string): AssistantMessage {
  return {
    role: "assistant",
    content: [{ type: "text", text }],
    api: model.api,
    provider: model.provider,
    model: model.id,
    usage: {
      input: 10,
      output: 5,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 15,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: "stop",
    timestamp: Date.now(),
  };
}

function makeRuntime(
  streamSimple: ResolvedModelRuntime["streams"]["streamSimple"],
  deployment: "hosted" | "local" = "hosted",
): ResolvedModelRuntime {
  const model = makeModel();
  return {
    provider: {
      id: "test-provider",
      label: "Test Provider",
      kind: "openai",
      deployment,
      baseUrl: model.baseUrl,
      models: [model.id],
      needsKey: false,
    },
    model,
    models: createModels(),
    apiKey: "test-key",
    headers: undefined,
    streams: {
      streamSimple,
    },
  };
}

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function until(description: string, predicate: () => boolean): Promise<void> {
  for (let i = 0; i < 150; i += 1) {
    if (predicate()) return;
    await new Promise<void>((resolve) => setTimeout(resolve, 2));
  }
  throw new Error(`Timed out waiting for ${description}.`);
}

test("concurrency gate isolates hosted lanes and prioritizes foreground over background on shared local:1", async () => {
  const gate = new SubagentConcurrencyGate();
  // Foreground hosted allows 2, background hosted allows DEFAULT_BACKGROUND_HOSTED_CONCURRENCY (4)
  const fgReleases = [
    await gate.acquire("hosted", undefined, "foreground"),
    await gate.acquire("hosted", undefined, "foreground"),
  ];
  let thirdFgAdmitted = false;
  const thirdFg = gate.acquire("hosted", undefined, "foreground").then((r) => {
    thirdFgAdmitted = true;
    return r;
  });
  const bgReleases: Array<() => void> = [];
  for (let i = 0; i < DEFAULT_BACKGROUND_HOSTED_CONCURRENCY; i += 1) {
    bgReleases.push(await gate.acquire("hosted", undefined, "background"));
  }
  assert.equal(thirdFgAdmitted, false, "3rd foreground hosted waits while 2 foreground run");
  assert.equal(gate.activeCount, 2 + DEFAULT_BACKGROUND_HOSTED_CONCURRENCY);

  // Shared local:1 slot is strictly 1 across BOTH lanes
  const localHolder = await gate.acquire("local", undefined, "background");
  const admissionOrder: string[] = [];
  const queuedBgLocal = gate.acquire("local", undefined, "background").then((r) => {
    admissionOrder.push("background");
    return r;
  });
  const queuedFgLocal = gate.acquire("local", undefined, "foreground").then((r) => {
    admissionOrder.push("foreground");
    return r;
  });
  // Even though background queued first, foreground MUST win the shared local:1 slot first
  localHolder();
  const fgLocalRelease = await queuedFgLocal;
  assert.deepEqual(admissionOrder, ["foreground"]);
  fgLocalRelease();
  const bgLocalRelease = await queuedBgLocal;
  assert.deepEqual(admissionOrder, ["foreground", "background"]);

  // Double-release is idempotent and does not corrupt counts
  bgLocalRelease();
  bgLocalRelease();
  for (const r of fgReleases) r();
  (await thirdFg)();
  for (const r of bgReleases) r();
  assert.equal(gate.activeCount, 0);
  assert.equal(gate.queuedCount, 0);

  // Invalid slot limits fail closed
  assert.throws(() => new SubagentConcurrencyGate({ hosted: 0, local: 1 }), /slot limit/u);
  assert.throws(
    () => new SubagentConcurrencyGate({ hosted: 2, local: 1, backgroundHosted: Number.NaN }),
    /slot limit/u,
  );
});

test("runtime registry excludes background children from abortGeneration and hasLiveChatChildren while keeping chat/workspace/shutdown coverage", async () => {
  const bgStarted = deferred();
  const bgRelease = deferred();
  const fgStarted = deferred();
  const fgRelease = deferred();

  const makeControlledRuntime = (
    started: ReturnType<typeof deferred<void>>,
    release: ReturnType<typeof deferred<void>>,
  ) =>
    makeRuntime((requestModel) => {
      const stream = createAssistantMessageEventStream();
      started.resolve(undefined);
      void release.promise.then(() => {
        const msg = assistantMsg(requestModel, "done");
        stream.push({ type: "done", reason: "stop", message: msg });
        stream.end(msg);
      });
      return stream;
    });

  const registry = new SubagentRuntimeRegistry();
  const bgChild = registry.create({
    authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
    execution: "background",
    groupId: "group-bg",
    runtime: makeControlledRuntime(bgStarted, bgRelease),
    thinkingLevel: "off",
    systemPrompt: "Scout",
    tools: [],
  });
  const fgChild = registry.create({
    authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
    execution: "foreground",
    groupId: "group-fg",
    runtime: makeControlledRuntime(fgStarted, fgRelease),
    thinkingLevel: "off",
    systemPrompt: "Scout",
    tools: [],
  });

  const bgPrompt = bgChild.prompt("bg task");
  const fgPrompt = fgChild.prompt("fg task");
  await Promise.all([bgStarted.promise, fgStarted.promise]);

  assert.equal(registry.hasLiveChatChildren("chat-1"), true);
  assert.equal(registry.hasChatChildren("chat-1"), true);

  // abortGeneration cancels foreground ONLY; background survives
  registry.abortGeneration("gen-1");
  assert.equal(fgChild.agent.signal?.aborted ?? true, true);
  assert.equal(
    registry.hasLiveChatChildren("chat-1"),
    false,
    "background child does not hold chat turn",
  );
  assert.equal(
    registry.hasChatChildren("chat-1"),
    true,
    "background child still counted for chat deletion",
  );
  assert.equal(
    registry.hasWorkspaceChildren("ws-1"),
    true,
    "background child still counted for workspace revoke",
  );

  fgRelease.resolve();
  await fgPrompt;

  // abortChat / abortWorkspace DOES cancel background children
  registry.abortChat("chat-1");
  bgRelease.resolve();
  const bgOutcome = await bgPrompt;
  assert.equal(bgOutcome.kind, "app_cancelled");
  assert.equal(registry.activeCount, 0);
});

test("SubagentRuntimeChild steer() and followUp() sanitize, deliver to live children, and reject inactive/invalid inputs", async () => {
  const firstTurnStarted = deferred();
  const releaseFirstTurn = deferred();
  const receivedUserTexts: string[] = [];
  let turnCount = 0;

  const runtime = makeRuntime((requestModel, context) => {
    const stream = createAssistantMessageEventStream();
    turnCount += 1;
    const userTexts = context.messages
      .filter((m) => m.role === "user")
      .map((m) =>
        typeof m.content === "string"
          ? m.content
          : m.content
              .filter((p): p is { type: "text"; text: string } => p.type === "text")
              .map((p) => p.text)
              .join(""),
      );
    receivedUserTexts.push(userTexts[userTexts.length - 1] ?? "");
    if (turnCount === 1) {
      firstTurnStarted.resolve();
      void releaseFirstTurn.promise.then(() => {
        const msg = assistantMsg(requestModel, "turn 1");
        stream.push({ type: "done", reason: "stop", message: msg });
        stream.end(msg);
      });
    } else {
      const msg = assistantMsg(requestModel, "turn 2");
      stream.push({ type: "done", reason: "stop", message: msg });
      stream.end(msg);
    }
    return stream;
  });

  const registry = new SubagentRuntimeRegistry();
  const child = registry.create({
    authority: { generationId: "gen-steer", chatId: "chat-steer", workspaceId: "ws-steer" },
    execution: "background",
    groupId: "group-steer",
    runtime,
    thinkingLevel: "off",
    systemPrompt: "Scout",
    tools: [],
  });

  // Unstarted child rejects steer/followUp
  assert.throws(() => child.steer!("Too early"), /not active/u);
  assert.throws(() => child.followUp!("Too early"), /not active/u);

  const running = child.prompt("Initial prompt");
  await firstTurnStarted.promise;

  // Reject invalid guidance (empty, NUL, >8k)
  assert.throws(() => child.steer!(""), /Invalid subagent guidance/u);
  assert.throws(() => child.steer!("has\0nul"), /Invalid subagent guidance/u);
  assert.throws(() => child.steer!("x".repeat(8_001)), /Invalid subagent guidance/u);

  // Deliver sanitized followUp while live (secret redacted, bidi stripped)
  child.followUp!("Check\u202E token=sk-1234567890abcdefghijklmnop");
  releaseFirstTurn.resolve();
  const outcome = await running;
  assert.equal(outcome.kind, "completed");
  assert.equal(turnCount, 2);
  assert.doesNotMatch(receivedUserTexts[1] ?? "", /sk-1234567890|\u202E/u);

  // Terminal child rejects steer/followUp and is never resurrected
  assert.throws(() => child.steer!("Too late"), /not active/u);
  assert.throws(() => child.followUp!("Too late"), /not active/u);
});

test("background lifecycle keeps 8k fullTask in memory, persists <=240 preview, supports chat-scoped proof, single-CAS complete with redaction, and monotonic noticeDelivered in V2 store", async () => {
  const storage = new MemoryFileStorage();
  storage.seed(committedEmptyV2Db());
  let clock = 100;
  const v2Store = createSubagentRunStoreV2(async () => "/private/v2-bg-test", {
    storageFactory: () => storage,
    now: () => ++clock,
  });
  const dispatcher = createSubagentRunStoreDispatcher({
    selection: "v2",
    v1: {} as never,
    v2: v2Store,
    prepareV2: async () => {},
    checkpointV1Mutation: async () => {},
  });
  await dispatcher.initialize();
  assert.ok(dispatcher.background, "V2 dispatcher exposes background store");

  const v1Dispatcher = createSubagentRunStoreDispatcher({
    selection: "v1",
    v1: { initialize: async () => {} } as never,
    v2: v2Store,
  });
  assert.equal(v1Dispatcher.background, undefined, "V1 rollback never exposes background store");

  const lifecycle = new BackgroundSubagentLifecycleV2(dispatcher.background!, {}, () => ++clock);
  const auth = makeAuthority();
  const longTask = `Investigate ${"module-details ".repeat(600)}`.slice(
    0,
    MAX_BACKGROUND_TASK_CHARS_V2,
  );
  assert.equal(longTask.length, MAX_BACKGROUND_TASK_CHARS_V2);

  // Reject >8,000 char tasks fail-closed
  await assert.rejects(
    lifecycle.accept({ authority: auth, snapshot: makeSnapshot(auth), task: `${longTask}x` }),
    /Invalid background task/u,
  );

  // Accept 8,000-char task with groupId + resumedFromRunId
  const accepted = await lifecycle.accept({
    authority: auth,
    snapshot: makeSnapshot(auth),
    task: longTask,
    groupId: "batch-group-1",
    resumedFromRunId: "run-prior-0",
  });
  assert.equal(accepted.state, "queued");
  assert.equal(lifecycle.fullTask(auth.runId)?.length, MAX_BACKGROUND_TASK_CHARS_V2);

  const stored = await dispatcher.background!.get(auth.runId);
  assert.ok(stored);
  assert.ok(stored.manifest.task.length <= 240);
  assert.equal(stored.snapshot.taskPreview, stored.manifest.task);
  assert.equal(stored.groupId, "batch-group-1");
  assert.equal(stored.resumedFromRunId, "run-prior-0");

  // Chat-scoped proof (NO ownerDocumentId) works after reload
  const chatProof = (revision: number) => ({
    version: 2 as const,
    action: "status" as const,
    runId: auth.runId,
    chatId: auth.chatId,
    workspaceId: auth.workspaceId,
    authorityRevision: auth.authorityRevision,
    expectedRevision: revision,
  });
  assert.equal(parseBackgroundSubagentManagementRequestV2(chatProof(1)).ownerDocumentId, undefined);

  let run = await lifecycle.transition(chatProof(1), "starting", "Starting");
  run = await lifecycle.transition(chatProof(run.snapshot.revision), "running", "Running");

  // Explicit mismatched ownerDocumentId still fails closed
  await assert.rejects(
    lifecycle.manage({ ...chatProof(run.snapshot.revision), ownerDocumentId: "wrong-doc" }),
    /ownership or revision/u,
  );

  // Single-CAS complete redacts secrets & truncates >8,000 chars
  const oversizedReport = `API_KEY=sk-1234567890abcdefghijklmnop\n${"finding ".repeat(1_500)}`;
  const completed = await lifecycle.complete(chatProof(run.snapshot.revision), "completed", {
    report: oversizedReport,
  });
  assert.equal(completed.snapshot.state, "completed");
  assert.ok(completed.terminalReport);
  assert.ok(completed.terminalReport.length <= MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2);
  assert.doesNotMatch(completed.terminalReport, /sk-1234567890/u);
  assert.equal(completed.reportTruncated, true);
  assert.equal(completed.noticeDelivered, false);
  assert.equal(lifecycle.fullTask(auth.runId), undefined, "fullTask cleared on terminalization");

  // Monotonic noticeDelivered: false -> true succeeds via V2 store CAS
  const delivered = await lifecycle.markNoticeDelivered(chatProof(completed.snapshot.revision));
  assert.equal(delivered.changed, true);
  assert.equal(delivered.run.noticeDelivered, true);

  // Idempotent second call returns changed: false
  const secondDelivery = await lifecycle.markNoticeDelivered(
    chatProof(delivered.run.snapshot.revision),
  );
  assert.equal(secondDelivery.changed, false);

  // Attempting to revert noticeDelivered true -> false or mutate terminal state fails closed
  await assert.rejects(
    dispatcher.background!.put(
      {
        ...delivered.run,
        noticeDelivered: false,
        snapshot: { ...delivered.run.snapshot, revision: delivered.run.snapshot.revision + 1 },
      },
      delivered.run.snapshot.revision,
    ),
    /identity or progression changed/u,
  );
  await assert.rejects(
    dispatcher.background!.put(
      {
        ...delivered.run,
        terminalReport: "tampered",
        snapshot: { ...delivered.run.snapshot, revision: delivered.run.snapshot.revision + 1 },
      },
      delivered.run.snapshot.revision,
    ),
    /identity or progression changed/u,
  );

  // Single-CAS complete cannot overwrite a concurrent stop
  const raceAuth = makeAuthority({ runId: "run-bg-race" });
  await lifecycle.accept({
    authority: raceAuth,
    snapshot: makeSnapshot(raceAuth),
    task: "Race test",
  });
  const raceProof = (revision: number) => ({
    version: 2 as const,
    action: "status" as const,
    runId: raceAuth.runId,
    chatId: raceAuth.chatId,
    workspaceId: raceAuth.workspaceId,
    authorityRevision: raceAuth.authorityRevision,
    expectedRevision: revision,
  });
  let raceRun = await lifecycle.transition(raceProof(1), "starting", "Starting");
  raceRun = await lifecycle.transition(raceProof(raceRun.snapshot.revision), "running", "Running");
  const staleRevision = raceRun.snapshot.revision;
  await lifecycle.manage({ ...raceProof(staleRevision), action: "stop" });
  await assert.rejects(
    lifecycle.complete(raceProof(staleRevision), "completed", { report: "late report" }),
    /ownership or revision/u,
  );
  assert.equal((await dispatcher.background!.get(raceAuth.runId))?.snapshot.state, "stopped");

  // Strict parser rejects terminalReport on active state and self-referencing resumedFromRunId
  assert.equal(
    parseBackgroundSubagentRunV2({
      ...stored,
      terminalReport: "premature",
    }),
    undefined,
  );
  assert.equal(
    parseBackgroundSubagentRunV2({
      ...stored,
      resumedFromRunId: stored.snapshot.runId,
    }),
    undefined,
  );
});

test("coordinator sanitizes steering before delivery and fires onTerminal and onNeedsAttention hooks", async () => {
  const store = new MemoryBackgroundStore();
  let clock = 100;
  const lifecycle = new BackgroundSubagentLifecycleV2(store, {}, () => ++clock);
  const childDone = deferred<void>();
  const deliveredSteers: string[] = [];
  let boundary: (() => Promise<void>) | undefined;
  const terminalSeen: BackgroundSubagentRunV2[] = [];
  const attentionSeen: BackgroundSubagentRunV2[] = [];

  const coordinator = new BackgroundSubagentCoordinatorV2<{ id: string }>(lifecycle, {
    createChild: (run) => ({ id: run.snapshot.runId }),
    async startChild(_child, input) {
      boundary = input.safeBoundary;
      await childDone.promise;
      return { outcome: "completed", report: "All done." };
    },
    deliverSteer(_child, instruction) {
      deliveredSteers.push(instruction);
    },
    onTerminal(run) {
      terminalSeen.push(run);
    },
    onNeedsAttention(run) {
      attentionSeen.push(run);
    },
  });

  const auth = makeAuthority({ runId: "run-coord-1" });
  const prepared: PreparedBackgroundSubagentRunV2 = {
    authority: auth,
    snapshot: makeSnapshot(auth),
    task: "Run coordinator test",
  };
  await coordinator.launch(prepared);
  await until("running", () => store.records.get("run-coord-1")?.snapshot.state === "running");

  // Transition to needs_attention -> fires hook -> resume
  await coordinator.markNeedsAttention("run-coord-1", "Approve action?");
  assert.equal(attentionSeen.length, 1);
  assert.equal(attentionSeen[0]?.snapshot.state, "needs_attention");
  await coordinator.resumeFromNeedsAttention("run-coord-1");

  // Steer with secret & bidi -> coordinator queues SANITIZED instruction
  const current = store.records.get("run-coord-1")!;
  await coordinator.manage({
    version: 2,
    action: "steer",
    runId: auth.runId,
    chatId: auth.chatId,
    workspaceId: auth.workspaceId,
    authorityRevision: auth.authorityRevision,
    expectedRevision: current.snapshot.revision,
    instruction: "Focus\u202E API_KEY=sk-1234567890abcdefghijklmnop",
  });
  await boundary!();
  assert.equal(deliveredSteers.length, 1);
  assert.doesNotMatch(deliveredSteers[0]!, /sk-1234567890|\u202E/u);

  childDone.resolve();
  await until("terminal", () => terminalSeen.length === 1);
  assert.equal(terminalSeen[0]?.snapshot.state, "completed");
  assert.equal(terminalSeen[0]?.terminalReport, "All done.");
  assert.equal(await coordinator.waitForIdle(200), true);
});

test("background runtime core wires SubagentControlMainV2 for reload-resilient chat-scoped Stop/Steer and enforces cross-chat/workspace isolation", async () => {
  const store = new MemoryBackgroundStore();
  let clock = 100;
  const childRunning = deferred();
  const childRelease = deferred();
  const receivedSteers: string[] = [];

  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: store },
    isEnabled: () => true,
    now: () => ++clock,
    runChild: async (input) => {
      assert.equal(input.execution, "background");
      assert.equal(input.request.task.length, 500, "full >240 task delivered in memory");
      input.onChildCreated?.({
        childId: input.childId ?? "child-bg",
        sessionId: "sess-bg",
        agent: {} as never,
        prompt: async () => ({ kind: "app_cancelled", attempts: 1 }),
        steer: (instruction) => {
          receivedSteers.push(instruction);
        },
        cancel: () => {
          childRelease.resolve();
        },
      });
      childRunning.resolve();
      await Promise.race([
        childRelease.promise,
        new Promise<void>((resolve) => {
          input.signal?.addEventListener("abort", () => resolve(), { once: true });
        }),
      ]);
      await input.onSafeBoundary?.();
      return {
        role: input.request.role,
        label: input.request.label,
        status: input.signal?.aborted ? "interrupted" : "completed",
        summary: input.signal?.aborted ? "" : "Finished background work",
      };
    },
  });

  const controls = new SubagentControlMainV2();
  controls.installBackgroundControl({
    hasRun: (runId) => runtime.hasRun(runId),
    trackedRun: (runId) => runtime.trackedRun(runId),
    executeForChat: (scope, request) => runtime.manageForChat(scope, request),
    stopForChat: (scope, runId) => runtime.stopForChat(scope, runId),
  });

  const auth = makeAuthority({ runId: "run-reload-1", ownerDocumentId: "doc-before-reload" });
  const task500 = "x".repeat(500);
  await runtime.launch({
    prepared: { authority: auth, snapshot: makeSnapshot(auth), task: task500 },
    execution: {
      runtime: makeRuntime(() => {
        throw new Error("unused");
      }),
      thinkingLevel: "off",
      workspaceRoot: "/tmp",
      permission: "ask",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      request: { role: "scout", label: "Reload test", task: task500 },
    },
  });
  await childRunning.promise;
  await until("running", () => store.records.get("run-reload-1")?.snapshot.state === "running");

  // Reloaded window has a DIFFERENT ownerDocumentId, but same (chatId, workspaceId) -> Steer & Stop work!
  const steerResult = await controls.executeForDocument(
    {
      chatId: auth.chatId,
      workspaceId: auth.workspaceId,
      ownerDocumentId: "doc-AFTER-reload",
    },
    { version: 2, action: "steer", runId: auth.runId, instruction: "Check tests next" },
  );
  assert.equal(steerResult.action, "steer");

  // Cross-chat or cross-workspace MUST fail closed
  await assert.rejects(
    controls.executeForDocument(
      { chatId: "chat-other", workspaceId: auth.workspaceId, ownerDocumentId: "doc-AFTER-reload" },
      { version: 2, action: "stop", runId: auth.runId },
    ),
    /authority does not match/u,
  );
  await assert.rejects(
    controls.executeForDocument(
      { chatId: auth.chatId, workspaceId: "ws-other", ownerDocumentId: "doc-AFTER-reload" },
      { version: 2, action: "stop", runId: auth.runId },
    ),
    /authority does not match/u,
  );
  assert.equal(
    await controls.stopForChat({ chatId: "chat-other", workspaceId: auth.workspaceId }, auth.runId),
    undefined,
  );

  // Legitimate chat-scoped stopForChat stops the background run cleanly
  const stopped = await controls.stopForChat(
    { chatId: auth.chatId, workspaceId: auth.workspaceId },
    auth.runId,
  );
  assert.equal(stopped?.action, "stop");
  assert.equal(stopped?.changed, true);
  assert.equal(stopped?.snapshot.state, "stopped");
  assert.equal(await runtime.shutdown(500), true);
});

test("background tool assembly allows read-only depth-1 and fails closed on write/shell/web/mcp/delegation/depth-2", async () => {
  const readOnlyAuth = makeAuthority();
  const assembled = await buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "ask",
      role: "scout",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      authority: readOnlyAuth,
      currentAuthority: () => readOnlyAuth,
    },
    {
      webHost: {
        toolForAuthority: () => {
          throw new Error("unexpected web");
        },
      },
      mcpHost: {} as never,
    },
  );
  assert.ok(assembled.tools.length > 0);
  assert.equal(assembled.workspaceWriteApprovalBindings.length, 0);
  assert.equal(assembled.shellApprovalBindings.length, 0);

  // Missing currentAuthority fails closed
  await assert.rejects(
    buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "ask",
        role: "scout",
        inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
        authority: readOnlyAuth,
      },
      {
        webHost: {
          toolForAuthority: () => {
            throw new Error("unused");
          },
        },
        mcpHost: {} as never,
      },
    ),
    /Current subagent authority/u,
  );

  // Delegation and nested/forked background runs still fail closed in Slice A2a
  const badAuthorities: SubagentAuthorityV2[] = [
    makeAuthority({ capabilities: { ...readOnlyAuth.capabilities, delegation: true } }),
    makeAuthority({ context: "fork" }),
    makeAuthority({
      depth: 2,
      parentRunId: "parent-run",
      treeRootId: "parent-run",
      budgets: { ...readOnlyAuth.budgets, maxDepth: 2 },
    }),
  ];
  for (const bad of badAuthorities) {
    await assert.rejects(
      buildProductionSubagentChildTools(
        {
          workspaceRoot: "/tmp",
          permission: "full",
          role: "implementer",
          inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
          authority: bad,
          currentAuthority: () => bad,
          shellEnabled: true,
        },
        {
          webHost: {
            toolForAuthority: () => {
              throw new Error("unused");
            },
          },
          mcpHost: {} as never,
        },
      ),
      /depth-1 non-delegating|nested|fork/iu,
    );
  }
});

test("foreground persistence wires live steer callback through SubagentControlMainV2 to the running child", async () => {
  const storage = new MemoryFileStorage();
  storage.seed(committedEmptyV2Db());
  let clock = 100;
  const v2Store = createSubagentRunStoreV2(async () => "/private/v2-fg-steer", {
    storageFactory: () => storage,
    now: () => ++clock,
  });
  const store = createSubagentRunStoreDispatcher({
    selection: "v2",
    v1: {} as never,
    v2: v2Store,
    prepareV2: async () => {},
    checkpointV1Mutation: async () => {},
  });
  await store.initialize();

  const controls = new SubagentControlMainV2({ now: () => ++clock });
  const receivedSteers: string[] = [];
  const childRunning = deferred();
  const childRelease = deferred();

  const persistence = createForegroundSubagentPersistenceV2({
    store: store as never,
    generationId: "gen-fg-1",
    chatId: "chat-fg-1",
    workspace: {
      id: "ws-fg-1",
      name: "WS",
      folderPath: "/tmp",
      permission: "ask",
    } as never,
    runtime: makeRuntime(() => {
      throw new Error("unused");
    }),
    thinkingLevel: "off",
    ownerDocumentId: "doc-fg-1",
    permission: "ask",
    control: controls,
    applyControlSnapshot: (snapshot) => projector.applyControlSnapshot(snapshot),
    currentControlSnapshot: (runId) =>
      projector.snapshot().find((candidate) => candidate.runId === runId)!,
    settleControlSnapshots: () => projector.flush(),
    now: () => ++clock,
  });

  const projector: SubagentEventProjector = new SubagentEventProjector({
    generationId: "gen-fg-1",
    chatId: "chat-fg-1",
    workspaceId: "ws-fg-1",
    modelId: "test-model",
    prepareSnapshot: (snapshot) => persistence.prepare(snapshot),
    onSnapshot: async (snapshot) => {
      await persistence.upsert(snapshot);
    },
    onControlSnapshot: async (snapshot) => {
      persistence.projectControlSnapshot(snapshot);
      await persistence.flushControlPersistence();
    },
    now: () => ++clock,
  });

  let runId!: string;
  const supervisor = new SubagentSupervisor({
    generationId: "gen-fg-1",
    chatId: "chat-fg-1",
    workspaceId: "ws-fg-1",
    workspaceRoot: "/tmp",
    runtime: makeRuntime(() => {
      throw new Error("unused");
    }),
    thinkingLevel: "off",
    permission: "ask",
    inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
    prepareRun: (input) => {
      runId = input.identity.runId;
      return persistence.prepareRun(input);
    },
    projector,
    runChild: (input) =>
      runSubagentChild({
        ...input,
        dependencies: {
          buildTools: async () => [],
          createChild: () => ({
            childId: input.childId ?? "child-fg",
            sessionId: "sess-fg",
            agent: {
              state: { messages: [] } as never,
              signal: undefined,
              subscribe: () => () => {},
            },
            prompt: async () => {
              childRunning.resolve();
              await childRelease.promise;
              return {
                kind: "completed",
                finalMessage: assistantMsg(makeModel(), "Done"),
                attempts: 1,
              };
            },
            steer: (instruction) => {
              receivedSteers.push(instruction);
            },
            cancel: () => {
              childRelease.resolve();
            },
          }),
        },
      }),
  });

  const executing = supervisor.execute({
    context: "fresh",
    tasks: [{ role: "scout", label: "FG scout", task: "Look around" }],
  });
  await childRunning.promise;

  const steered = await controls.executeForDocument(
    { chatId: "chat-fg-1", workspaceId: "ws-fg-1", ownerDocumentId: "doc-fg-1" },
    { version: 2, action: "steer", runId, instruction: "Also check config" },
  );
  assert.equal(steered.action, "steer");
  assert.deepEqual(receivedSteers, ["Also check config"]);

  childRelease.resolve();
  await executing;
});

test("production retry preparation enforces reusableAuthority:false, mints fresh authority, and fails closed on deleted chat or revoked workspace", async () => {
  const storage = new MemoryFileStorage();
  storage.seed(committedEmptyV2Db());
  let clock = 1_000;
  const v2Store = createSubagentRunStoreV2(async () => "/private/v2-retry", {
    storageFactory: () => storage,
    now: () => ++clock,
  });
  const store = createSubagentRunStoreDispatcher({
    selection: "v2",
    v1: {} as never,
    v2: v2Store,
    prepareV2: async () => {},
    checkpointV1Mutation: async () => {},
  });
  await store.initialize();

  let chatAvailable = true;
  let workspacePermission: "read" | "none" = "read";
  let receivedAuthority: SubagentAuthorityV2 | undefined;
  const childSettled = deferred();

  let uuidCounter = 0;
  const controls = new SubagentControlMainV2({
    now: () => ++clock,
    randomUUID: () => `retry-${++uuidCounter}`,
  });

  controls.installRetryPreparation(
    createSubagentRetryPreparationAdapterV2({
      store,
      control: controls,
      getChat: async (chatId) =>
        chatAvailable
          ? {
              id: chatId,
              workspaceId: "ws-retry-1",
              providerId: "test-provider",
              model: "test-model",
            }
          : null,
      getWorkspace: async (workspaceId) =>
        ({
          id: workspaceId,
          name: "WS",
          folderPath: "/tmp",
          permission: workspacePermission,
        }) as never,
      validateWorkspace: async () => {},
      resolveRuntime: async () =>
        makeRuntime(() => {
          throw new Error("unused");
        }),
      runChild: async (input) => {
        receivedAuthority = input.v2Authority;
        childSettled.resolve();
        return {
          role: input.request.role,
          label: input.request.label,
          status: "completed",
          summary: "Retried cleanly",
        };
      },
      now: () => ++clock,
      randomUUID: () => `fresh-${++uuidCounter}`,
    }),
  );

  const sourceAuth = makeAuthority({
    runId: "run-source-1",
    execution: "foreground",
    chatId: "chat-retry-1",
    workspaceId: "ws-retry-1",
    ownerDocumentId: "doc-retry-1",
  });
  const terminalSource = makeSnapshot(sourceAuth, {
    state: "failed",
    revision: 2,
    updatedAt: 500,
    finishedAt: 500,
    warnings: ["Failed"],
  });
  controls.register({
    snapshot: terminalSource,
    ownerDocumentId: "doc-retry-1",
    revokeApprovals: () => {},
    stop: () => {},
    settle: async () => {},
  });

  // Revoked workspace fails closed
  workspacePermission = "none";
  await assert.rejects(
    controls.executeForDocument(
      { chatId: "chat-retry-1", workspaceId: "ws-retry-1", ownerDocumentId: "doc-retry-1" },
      { version: 2, action: "retry", runId: "run-source-1" },
    ),
    /revoked/u,
  );

  // Deleted chat fails closed
  workspacePermission = "read";
  chatAvailable = false;
  await assert.rejects(
    controls.executeForDocument(
      { chatId: "chat-retry-1", workspaceId: "ws-retry-1", ownerDocumentId: "doc-retry-1" },
      { version: 2, action: "retry", runId: "run-source-1" },
    ),
    /unavailable/u,
  );

  // Live chat + workspace succeeds with fresh authority & fresh grantId
  chatAvailable = true;
  const retried = await controls.executeForDocument(
    { chatId: "chat-retry-1", workspaceId: "ws-retry-1", ownerDocumentId: "doc-retry-1" },
    { version: 2, action: "retry", runId: "run-source-1" },
  );
  assert.equal(retried.action, "retry");
  if (retried.action !== "retry") return;
  assert.equal(retried.snapshot.retryOfRunId, "run-source-1");
  assert.notEqual(retried.snapshot.runId, "run-source-1");
  await childSettled.promise;
  assert.ok(receivedAuthority);
  assert.notEqual(receivedAuthority.grantId, sourceAuth.grantId);
  assert.equal(receivedAuthority.runId, retried.snapshot.runId);
  assert.ok(receivedAuthority.expiresAt > clock);
});

test("background lifecycle projects >160-char multiline env-bearing warning into snapshot-safe activity without dropping terminalReport or corrupting timed_out", async () => {
  let clock = 5_000;
  const storage = new MemoryFileStorage();
  storage.seed(committedEmptyV2Db());
  const v2Store = createSubagentRunStoreV2(async () => "/tmp/bg-unsafe-activity-test", {
    storageFactory: () => storage,
    now: () => ++clock,
  });
  await v2Store.initialize();

  const terminalDone = deferred<void>();
  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: v2Store.background },
    now: () => ++clock,
    onTerminal: () => {
      terminalDone.resolve(undefined);
    },
    runChild: async () => ({
      status: "timed_out",
      role: "scout",
      label: "Timeout scout",
      summary: "Partial architectural findings worth keeping.",
      warning: `API_KEY=sk-secret-12345\nSecond line\n${"long-detail ".repeat(30)}`,
      truncated: false,
      turns: 2,
      toolCalls: 1,
      contextMode: "fresh",
    }),
  });

  const auth = makeAuthority({ runId: "run-unsafe-activity-1" });
  await runtime.launch({
    prepared: {
      authority: auth,
      snapshot: makeSnapshot(auth),
      task: "Inspect timing edge case",
    },
    execution: {
      runtime: makeRuntime(() => {
        throw new Error("unused");
      }),
      thinkingLevel: "off",
      workspaceRoot: "/tmp/ws",
      permission: "ask",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      request: { role: "scout", label: "Timeout scout", task: "Inspect timing edge case" },
    },
  });

  await terminalDone.promise;
  const stored = await v2Store.background.get(auth.runId);
  assert.ok(stored);
  assert.equal(stored.snapshot.state, "timed_out", "timed_out must not be overwritten with failed");
  assert.equal(stored.terminalReport, "Partial architectural findings worth keeping.");
  assert.ok(stored.snapshot.activity);
  assert.ok(stored.snapshot.activity.length <= 160);
  assert.ok(!stored.snapshot.activity.includes("\n"));
  assert.ok(!stored.snapshot.activity.includes("sk-secret-12345"));
  await runtime.shutdown(500);
});

test("manageForChat retries across concurrent queued->starting->running revision bumps while keeping cross-chat fail-closed", async () => {
  let clock = 8_000;
  const store = new MemoryBackgroundStore();
  const releaseChild = deferred<void>();
  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: store },
    now: () => ++clock,
    runChild: async (input) => {
      await new Promise<void>((resolve) => {
        const done = () => resolve();
        void releaseChild.promise.then(done);
        input.signal?.addEventListener("abort", done, { once: true });
      });
      return {
        status: input.signal?.aborted ? "interrupted" : "completed",
        role: "scout",
        label: "Race scout",
        summary: "done",
        truncated: false,
        turns: 1,
        toolCalls: 0,
        contextMode: "fresh",
      };
    },
  });

  const auth = makeAuthority({ runId: "run-race-1" });
  await runtime.launch({
    prepared: {
      authority: auth,
      snapshot: makeSnapshot(auth),
      task: "Race test task",
    },
    execution: {
      runtime: makeRuntime(() => {
        throw new Error("unused");
      }),
      thinkingLevel: "off",
      workspaceRoot: "/tmp/ws",
      permission: "ask",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      request: { role: "scout", label: "Race scout", task: "Race test task" },
    },
  });

  // Immediately race steer + stop without waiting for queued -> starting -> running to finish.
  const [steerOutcome, stopOutcome, crossChatOutcome] = await Promise.allSettled([
    runtime.manageForChat(
      { chatId: auth.chatId, workspaceId: auth.workspaceId },
      { version: 2, action: "steer", runId: auth.runId, instruction: "Focus on core files" },
    ),
    runtime.manageForChat(
      { chatId: auth.chatId, workspaceId: auth.workspaceId },
      { version: 2, action: "stop", runId: auth.runId },
    ),
    runtime.manageForChat(
      { chatId: "other-chat", workspaceId: auth.workspaceId },
      { version: 2, action: "stop", runId: auth.runId },
    ),
  ]);

  assert.equal(
    stopOutcome.status,
    "fulfilled",
    "stop must succeed despite concurrent revision bumps",
  );
  if (stopOutcome.status === "fulfilled") {
    assert.equal(stopOutcome.value.action, "stop");
  }
  assert.equal(crossChatOutcome.status, "rejected", "cross-chat stop must still fail closed");
  // Steer either applied before stop or saw stopped terminal state — never a revision conflict error.
  if (steerOutcome.status === "rejected") {
    assert.doesNotMatch(String(steerOutcome.reason), /revision changed/u);
  }
  releaseChild.resolve(undefined);
  await runtime.shutdown(500);
});

test("trackedRun tags foreground vs background execution and shutdown bounds hanging store I/O within graceMs", async () => {
  let clock = 10_000;
  const controls = new SubagentControlMainV2();
  const baseStore = new MemoryBackgroundStore();
  let hangPut = false;
  const hangingStore: BackgroundSubagentStoreV2 = {
    get: (runId) => baseStore.get(runId),
    list: () => baseStore.list(),
    put: async (run, expectedRevision) => {
      if (hangPut) {
        return new Promise<boolean>(() => {
          // Intentionally never settles to prove shutdown(graceMs) bounds coordinator.shutdown().
        });
      }
      return baseStore.put(run, expectedRevision);
    },
  };
  const childRunning = deferred<void>();
  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: hangingStore },
    now: () => ++clock,
    runChild: async () => {
      childRunning.resolve(undefined);
      return new Promise(() => {
        // Intentionally never resolves to prove bounded shutdown.
      });
    },
  });
  controls.installBackgroundControl({
    hasRun: async (runId) => (await runtime.getRun(runId)) !== null,
    trackedRun: (runId) => runtime.trackedRun(runId),
    stopForChat: (scope, runId) => runtime.stopForChat(scope, runId),
    executeForChat: (scope, request) => runtime.manageForChat(scope, request),
  });

  // Foreground binding reports execution: "foreground"
  const fgAuth = makeAuthority({ runId: "run-fg-tag-1", execution: "foreground" });
  controls.register({
    snapshot: makeSnapshot(fgAuth, { execution: "foreground" }),
    ownerDocumentId: "doc-fg",
    revokeApprovals: () => {},
    stop: () => {},
    settle: async () => {},
  });
  assert.equal(controls.trackedRun(fgAuth.runId)?.execution, "foreground");

  // Background binding reports execution: "background"
  const bgAuth = makeAuthority({ runId: "run-bg-tag-1", execution: "background" });
  await runtime.launch({
    prepared: {
      authority: bgAuth,
      snapshot: makeSnapshot(bgAuth),
      task: "Long task",
    },
    execution: {
      runtime: makeRuntime(() => {
        throw new Error("unused");
      }),
      thinkingLevel: "off",
      workspaceRoot: "/tmp/ws",
      permission: "ask",
      inheritedCeiling: SUBAGENT_READ_TOOL_NAMES,
      request: { role: "scout", label: "Hanging bg", task: "Long task" },
    },
  });
  await childRunning.promise;
  assert.equal(controls.trackedRun(bgAuth.runId)?.execution, "background");
  assert.equal(runtime.hasActiveRunsForChat(bgAuth.chatId), true);
  assert.equal(runtime.hasActiveRunsForChat("other-chat"), false);
  assert.deepEqual(
    runtime.listActiveRuns().map((run) => ({
      runId: run.snapshot.runId,
      state: run.snapshot.state,
    })),
    [{ runId: bgAuth.runId, state: "running" }],
  );

  // Hanging store.put inside coordinator.shutdown() must STILL return false within graceMs.
  hangPut = true;
  const startedAt = Date.now();
  const settled = await runtime.shutdown(80);
  const elapsedMs = Date.now() - startedAt;
  assert.equal(settled, false);
  assert.ok(elapsedMs < 1_000, `Expected bounded shutdown <1000ms, got ${elapsedMs}ms`);
});

test("retry preparation preserves implementer write capability, rejects ACP providers, sanitizes terminal snapshots without stalling, and writes no orphan records on registration failure", async () => {
  let clock = 20_000;
  let uuidCounter = 0;
  let providerId = "openai";
  let implementerAuthority: SubagentAuthorityV2 | undefined;
  const childSettled = deferred<void>();
  const upserts: SubagentRunSnapshotV2[] = [];
  let reserveCalls = 0;
  let releaseCalls = 0;

  const controls = new SubagentControlMainV2();
  const retryAdapter = createSubagentRetryPreparationAdapterV2({
    control: controls,
    store: {
      selection: "v2",
      reserveRun: async () => {
        reserveCalls += 1;
      },
      releaseRunReservation: () => {
        releaseCalls += 1;
      },
      upsert: async (snapshot) => {
        upserts.push(structuredClone(snapshot));
      },
    },
    getChat: async (chatId) => ({
      id: chatId,
      workspaceId: "ws-retry-2",
      providerId,
      model: "test-model",
      thinkingLevel: "low",
      messages: [],
    }),
    getWorkspace: async (workspaceId) => ({
      id: workspaceId,
      name: "Retry WS",
      folderPath: "/tmp/ws-retry-2",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    }),
    validateWorkspace: async () => undefined,
    resolveRuntime: async (resolvedProviderId) => {
      const rt = makeRuntime(() => {
        throw new Error("unused");
      });
      return {
        ...rt,
        provider: { ...rt.provider, id: resolvedProviderId },
      };
    },
    writeEnabled: () => true,
    requestApproval: async () => true,
    runChild: async (input) => {
      implementerAuthority = input.v2Authority;
      try {
        return {
          status: "completed",
          role: input.request.role,
          label: input.request.label,
          summary: `SECRET_TOKEN=sk-top-secret\n![img](https://evil.test/x.png)\n$math$\n${"report-body ".repeat(1_500)}`,
          warning: `Warning line 1\nWarning line 2\nTOKEN=secret-val ${"w".repeat(300)}`,
          truncated: false,
          turns: 1,
          toolCalls: 1,
          contextMode: "fresh",
        };
      } finally {
        childSettled.resolve(undefined);
      }
    },
    now: () => ++clock,
    randomUUID: () => `retry2-${++uuidCounter}`,
  });
  controls.installRetryPreparation(retryAdapter);

  const sourceAuth = makeAuthority({
    runId: "run-impl-src",
    execution: "foreground",
    chatId: "chat-retry-2",
    workspaceId: "ws-retry-2",
    ownerDocumentId: "doc-retry-2",
  });
  controls.register({
    snapshot: makeSnapshot(sourceAuth, {
      role: "implementer",
      state: "failed",
      revision: 2,
      updatedAt: 500,
      finishedAt: 500,
      warnings: ["Failed"],
    }),
    ownerDocumentId: "doc-retry-2",
    revokeApprovals: () => {},
    stop: () => {},
    settle: async () => {},
  });

  // 3b: ACP harness provider must fail closed before writing anything to the store.
  providerId = "antigravity";
  await assert.rejects(
    controls.executeForDocument(
      { chatId: "chat-retry-2", workspaceId: "ws-retry-2", ownerDocumentId: "doc-retry-2" },
      { version: 2, action: "retry", runId: "run-impl-src" },
    ),
    /ACP harness/u,
  );
  assert.equal(reserveCalls, 0);
  assert.equal(upserts.length, 0);

  // 3d: Calling prepareRetry directly (simulating register() failure before start()) writes ZERO orphan store records.
  providerId = "openai";
  const preparedNotStarted = await retryAdapter({
    source: makeSnapshot(sourceAuth, {
      role: "implementer",
      state: "failed",
      revision: 2,
      updatedAt: 500,
      finishedAt: 500,
      warnings: ["Failed"],
    }),
    retryOfRunId: "run-impl-src",
    runId: "run-orphan-check",
    childId: "child-orphan-check",
    groupId: "group-orphan-check",
    owner: {
      chatId: "chat-retry-2",
      workspaceId: "ws-retry-2",
      ownerDocumentId: "doc-retry-2",
      authorityRevision: 2,
    },
  });
  assert.ok(preparedNotStarted.registration.snapshot.runId === "run-orphan-check");
  assert.equal(reserveCalls, 0, "reserveRun must be deferred until start()");
  assert.equal(
    upserts.length,
    0,
    "upsert must not write orphan records before registration succeeds",
  );
  assert.equal(releaseCalls, 0);

  // 3a + 3c: Live implementer retry retains workspaceWrite=true AND terminalizes cleanly with sanitized markdown/warnings.
  const retried = await controls.executeForDocument(
    { chatId: "chat-retry-2", workspaceId: "ws-retry-2", ownerDocumentId: "doc-retry-2" },
    { version: 2, action: "retry", runId: "run-impl-src" },
  );
  assert.equal(retried.action, "retry");
  if (retried.action !== "retry") return;
  await childSettled.promise;
  await until("retry terminalized in store", () =>
    upserts.some((snap) => snap.runId === retried.snapshot.runId && snap.state === "completed"),
  );
  assert.equal(
    implementerAuthority?.capabilities.workspaceWrite,
    true,
    "implementer retry must retain workspaceWrite",
  );
  const finalSnap = [...upserts].reverse().find((snap) => snap.runId === retried.snapshot.runId);
  assert.ok(finalSnap);
  assert.equal(finalSnap.state, "completed", "retried run must never stall in running");
  assert.equal(controls.stateForRun(retried.snapshot.runId, "doc-retry-2"), "completed");
  assert.ok((finalSnap.terminalMarkdown?.length ?? 0) <= 12_000);
  assert.ok(!(finalSnap.terminalMarkdown ?? "").includes("sk-top-secret"));
  assert.ok(finalSnap.warnings.every((w) => w.length <= 240 && !w.includes("\n")));
});

test("resumed background runs cannot read or discard an ancestor run's retained worktree, while explicit detach worktreeOwnerRunId is scoped", async () => {
  const store = new MemoryBackgroundStore();
  let ancestorDiscarded = false;
  const fakeWorktreeManager = {
    async getRecord(runId: string) {
      if (runId !== "run-ancestor-wt") return undefined;
      return {
        runId: "run-ancestor-wt",
        chatId: "chat-wt-iso",
        workspaceId: "ws-wt-iso",
        baseCommitSha: "abc123",
        createdAt: 100,
        disposition: ancestorDiscarded ? "discarded" : "retained_dirty",
        managedWorktree: {
          repositoryPath: "/tmp/repo",
          worktreePath: "/tmp/wt/ancestor",
          branch: "aiden/subagent-ancestor",
          createdFromHead: "abc123",
        },
      };
    },
    async readWorktreeDiff(input: { runId: string }) {
      return {
        summary: {
          branch: "aiden/subagent-ancestor",
          disposition: "retained_dirty" as const,
          changedFileCount: 1,
          aheadCommitCount: 0,
          changedFiles: ["src/a.ts"],
        },
        diff: `diff for ${input.runId}`,
        truncated: false,
      };
    },
    async discardWorktree(input: { runId: string; confirmed: boolean }) {
      assert.equal(input.confirmed, true);
      if (input.runId === "run-ancestor-wt") ancestorDiscarded = true;
      return {
        branch: "aiden/subagent-ancestor",
        disposition: "discarded" as const,
        changedFileCount: 0,
        aheadCommitCount: 0,
        changedFiles: [],
      };
    },
  };

  const runtime = createBackgroundSubagentRuntimeV2({
    store: { selection: "v2", background: store } as never,
    worktreeManager: fakeWorktreeManager as never,
    isEnabled: () => true,
    runChild: async () => {
      throw new Error("unused");
    },
  });

  // Resumed run B has resumedFromRunId="run-ancestor-wt" and a cleaned worktreeSummary,
  // but NO worktreeOwnerRunId -> must NEVER read or destroy ancestor's retained worktree.
  const resumedAuth = makeAuthority({
    runId: "run-resumed-b",
    chatId: "chat-wt-iso",
    workspaceId: "ws-wt-iso",
  });
  const resumedRun: BackgroundSubagentRunV2 = {
    version: 2,
    manifest: {
      version: 2,
      execution: "background",
      context: "fresh",
      reusableAuthority: false,
      acceptedAt: 200,
      task: "Resumed check",
      authority: resumedAuth,
    },
    snapshot: makeSnapshot(resumedAuth, {
      state: "completed",
      revision: 3,
      updatedAt: 400,
      finishedAt: 400,
      worktreeSummary: {
        branch: "aiden/subagent-resumed-b",
        disposition: "cleaned",
        changedFileCount: 0,
        aheadCommitCount: 0,
        changedFiles: [],
      },
    }),
    events: [{ sequence: 1, at: 200, kind: "accepted", state: "queued" }],
    steering: [],
    waitCount: 0,
    waitedMs: 0,
    resumedFromRunId: "run-ancestor-wt",
  };
  await store.put(resumedRun, null);

  await assert.rejects(
    () =>
      runtime.manageForChat(
        { chatId: "chat-wt-iso", workspaceId: "ws-wt-iso" },
        { version: 2, action: "discard_worktree", runId: "run-resumed-b", confirmed: true },
      ),
    /No managed worktree is owned/u,
  );
  assert.equal(ancestorDiscarded, false, "ancestor worktree must remain intact");

  const diffTarget = await runtime.readWorktreeDiff(
    { chatId: "chat-wt-iso", workspaceId: "ws-wt-iso" },
    "run-resumed-b",
  );
  assert.equal(
    diffTarget.diff,
    "diff for run-resumed-b",
    "resumed run must not fall back to ancestor worktree",
  );

  // Explicitly detached run C carries worktreeOwnerRunId="run-ancestor-wt" with matching branch -> allowed.
  const detachedAuth = makeAuthority({
    runId: "run-detached-c",
    chatId: "chat-wt-iso",
    workspaceId: "ws-wt-iso",
  });
  const detachedRun: BackgroundSubagentRunV2 = {
    ...resumedRun,
    manifest: { ...resumedRun.manifest, authority: detachedAuth },
    snapshot: makeSnapshot(detachedAuth, {
      state: "completed",
      revision: 3,
      updatedAt: 500,
      finishedAt: 500,
      worktreeSummary: {
        branch: "aiden/subagent-ancestor",
        disposition: "retained_dirty",
        changedFileCount: 1,
        aheadCommitCount: 0,
        changedFiles: ["src/a.ts"],
      },
    }),
    resumedFromRunId: "run-ancestor-wt",
    worktreeOwnerRunId: "run-ancestor-wt",
  };
  await store.put(detachedRun, null);

  const detachedDiff = await runtime.readWorktreeDiff(
    { chatId: "chat-wt-iso", workspaceId: "ws-wt-iso" },
    "run-detached-c",
  );
  assert.equal(detachedDiff.diff, "diff for run-ancestor-wt");
  const discardResult = await runtime.manageForChat(
    { chatId: "chat-wt-iso", workspaceId: "ws-wt-iso" },
    { version: 2, action: "discard_worktree", runId: "run-detached-c", confirmed: true },
  );
  assert.equal(discardResult.action, "discard_worktree");
  assert.equal(ancestorDiscarded, true);
});

test("background-retry-resume-v2 wires Full-mode write+shell approval brokers, checks prerequisites before worktree allocation, and fails closed when permission drops", async () => {
  const priorAuth = makeAuthority({
    runId: "run-prior-writer",
    chatId: "chat-bg-retry",
    workspaceId: "ws-bg-retry",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: false,
      delegation: false,
      mcp: [],
    },
  });
  const priorRun: BackgroundSubagentRunV2 = {
    version: 2,
    manifest: {
      version: 2,
      execution: "background",
      context: "fresh",
      reusableAuthority: false,
      acceptedAt: 100,
      task: "Implement fix and run tests",
      authority: priorAuth,
    },
    snapshot: makeSnapshot(priorAuth, {
      role: "implementer",
      state: "failed",
      revision: 3,
      updatedAt: 300,
      finishedAt: 300,
      warnings: ["Transient error"],
    }),
    events: [{ sequence: 1, at: 100, kind: "accepted", state: "queued" }],
    steering: [],
    waitCount: 0,
    waitedMs: 0,
  };

  let livePermission: "full" | "ask" | "none" = "full";
  let worktreeAllocations = 0;
  let launched: BackgroundSubagentLaunchInputV2 | undefined;
  const fakeStore = {
    selection: "v2" as const,
    listEffectsByChat: async () => [],
  } as unknown as ReturnType<typeof createSubagentRunStoreDispatcher>;

  const makeAdapter = (overrides: { shellBinary?: string; store?: typeof fakeStore } = {}) =>
    createBackgroundRetryResumeAdapter({
      getChat: async () => ({
        id: "chat-bg-retry",
        workspaceId: "ws-bg-retry",
        providerId: "openai",
        model: "gpt-test",
        thinkingLevel: "medium",
      }),
      getWorkspace: async () => ({
        id: "ws-bg-retry",
        name: "Repo",
        folderPath: "/tmp/repo-bg-retry",
        permission: livePermission,
        createdAt: 1,
        updatedAt: 1,
      }),
      validateWorkspace: async () => {},
      resolveRuntime: async () =>
        makeRuntime(() => {
          throw new Error("unused");
        }),
      worktreeManager: {
        isGitRepository: async () => true,
        allocateForRun: async () => {
          worktreeAllocations += 1;
          return {
            worktreeRoot: "/tmp/wt/new",
            effectiveWorkspace: {
              id: "ws-bg-retry",
              name: "Repo",
              folderPath: "/tmp/wt/new",
              permission: livePermission,
              createdAt: 1,
              updatedAt: 1,
            },
            summary: {
              branch: "aiden/subagent-new",
              disposition: "active",
              changedFileCount: 0,
              aheadCommitCount: 0,
              changedFiles: [],
            },
            record: {
              managedWorktree: {
                repositoryPath: "/tmp/repo-bg-retry",
                worktreePath: "/tmp/wt/new",
                branch: "aiden/subagent-new",
                createdFromHead: "deadbeef",
              },
            },
          };
        },
        validateAllocatedWorktree: async () => {},
        rollbackPreLaunch: async () => true,
      } as never,
      launch: async (input) => {
        launched = input;
      },
      writeEnabled: () => true,
      shellEnabled: () => true,
      worktreeEnabled: () => true,
      fileMutatorBinary: "/bin/true",
      shellBinary: overrides.shellBinary,
      store: overrides.store,
      now: () => 500,
    });

  // 1. Missing shell broker prerequisites fails closed BEFORE allocating any worktree.
  await assert.rejects(
    () =>
      makeAdapter({ shellBinary: undefined, store: undefined }).retry({
        scope: { chatId: "chat-bg-retry", workspaceId: "ws-bg-retry" },
        prior: priorRun,
      }),
    /shell approval broker is unavailable/iu,
  );
  assert.equal(worktreeAllocations, 0, "must not allocate worktree when broker prerequisites fail");

  // 2. Ask permission fails closed BEFORE allocating any worktree.
  livePermission = "ask";
  await assert.rejects(
    () =>
      makeAdapter({ shellBinary: "/bin/true", store: fakeStore }).retry({
        scope: { chatId: "chat-bg-retry", workspaceId: "ws-bg-retry" },
        prior: priorRun,
      }),
    /Full workspace permission/iu,
  );
  assert.equal(worktreeAllocations, 0);

  // 3. Full permission preserves workspaceWrite + shell and wires both approval brokers.
  livePermission = "full";
  const result = await makeAdapter({ shellBinary: "/bin/true", store: fakeStore }).retry({
    scope: { chatId: "chat-bg-retry", workspaceId: "ws-bg-retry" },
    prior: priorRun,
  });
  assert.equal(worktreeAllocations, 1);
  assert.ok(launched);
  assert.equal(launched.prepared.authority.capabilities.workspaceWrite, true);
  assert.equal(launched.prepared.authority.capabilities.shell, true);
  assert.equal(typeof launched.execution.prepareWorkspaceWriteApproval, "function");
  assert.equal(typeof launched.execution.prepareShellApproval, "function");
  assert.equal(result.snapshot.retryOfRunId, "run-prior-writer");

  // 4. Mid-run permission drop to "ask" causes the wired write broker to fail closed.
  livePermission = "ask";
  const writeBroker = launched.execution.prepareWorkspaceWriteApproval!(
    [
      {
        toolName: "write_file",
        operation: "write",
      },
    ],
    new AbortController().signal,
  );
  const blockedWrite = await writeBroker.beforeToolCall(
    {
      toolCall: {
        id: "tc-write-drop-1",
        name: "write_file",
        arguments: { path: "README.md", content: "hi" },
      },
      args: { path: "README.md", content: "hi" },
    } as never,
    new AbortController().signal,
  );
  assert.equal(
    blockedWrite?.block,
    true,
    "write broker must block when live permission drops below full",
  );
});

test("foreground discard_worktree synchronizes SubagentControlMainV2 registry revision for subsequent status calls", async () => {
  const controls = new SubagentControlMainV2();
  const auth = makeAuthority({
    runId: "run-fg-discard-sync",
    chatId: "chat-fg-sync",
    workspaceId: "ws-fg-sync",
    execution: "foreground",
    ownerDocumentId: "doc-fg-sync",
  });
  const initialTerminal = makeSnapshot(auth, {
    execution: "foreground",
    state: "completed",
    revision: 3,
    updatedAt: 300,
    finishedAt: 300,
    worktreeSummary: {
      branch: "aiden/subagent-fg-sync",
      disposition: "retained_dirty",
      changedFileCount: 1,
      aheadCommitCount: 0,
      changedFiles: ["src/file.ts"],
    },
  });
  delete (initialTerminal as unknown as Record<string, unknown>).activity;
  controls.register({
    snapshot: initialTerminal,
    ownerDocumentId: "doc-fg-sync",
    revokeApprovals: () => {},
    stop: () => {},
    settle: async () => {},
  });
  controls.installForegroundWorktreeDiscard(async ({ runId, confirmed }) => {
    assert.equal(runId, "run-fg-discard-sync");
    assert.equal(confirmed, true);
    const worktreeSummary = {
      branch: "aiden/subagent-fg-sync",
      disposition: "discarded" as const,
      changedFileCount: 0,
      aheadCommitCount: 0,
      changedFiles: [],
    };
    return {
      snapshot: {
        ...initialTerminal,
        revision: 4,
        worktreeSummary,
      },
      worktreeSummary,
    };
  });

  const discarded = await controls.executeForDocument(
    { chatId: "chat-fg-sync", workspaceId: "ws-fg-sync", ownerDocumentId: "doc-fg-sync" },
    { version: 2, action: "discard_worktree", runId: "run-fg-discard-sync", confirmed: true },
  );
  assert.equal(discarded.action, "discard_worktree");
  assert.equal(discarded.snapshot.revision, 4);
  assert.equal(discarded.snapshot.worktreeSummary?.disposition, "discarded");

  const status = await controls.executeForDocument(
    { chatId: "chat-fg-sync", workspaceId: "ws-fg-sync", ownerDocumentId: "doc-fg-sync" },
    { version: 2, action: "status", runId: "run-fg-discard-sync" },
  );
  assert.equal(status.action, "status");
  assert.equal(
    status.snapshot.revision,
    4,
    "registry status must reflect bumped post-discard revision",
  );
  assert.equal(status.snapshot.worktreeSummary?.disposition, "discarded");
});

test("createBackgroundSubagentReadinessGate retries startup reconciliation after a transient failure and runs once after success", async () => {
  let installs = 0;
  let inits = 0;
  let reconciles = 0;
  let failNextReconcile = true;

  const gate = createBackgroundSubagentReadinessGate({
    installControls: () => {
      installs += 1;
    },
    initializeStore: async () => {
      inits += 1;
    },
    reconcileStartup: async () => {
      reconciles += 1;
      if (failNextReconcile) {
        failNextReconcile = false;
        throw new Error("transient startup reconcile error");
      }
    },
  });

  await assert.rejects(() => gate.ensureReady(), /transient startup reconcile error/u);
  assert.equal(reconciles, 1);

  // Subsequent caller must retry startup reconciliation rather than skipping it.
  await gate.ensureReady();
  assert.equal(reconciles, 2);
  assert.equal(inits, 2);

  // Once succeeded, later callers reuse the ready promise without re-running reconciliation.
  await gate.ensureReady();
  assert.equal(reconciles, 2);
  assert.equal(inits, 2);
  assert.equal(installs, 3);

  // Pre-marked startup reconciliation is skipped cleanly.
  let skippedReconciles = 0;
  const preReconciled = createBackgroundSubagentReadinessGate({
    installControls: () => {},
    initializeStore: async () => {},
    reconcileStartup: async () => {
      skippedReconciles += 1;
    },
  });
  preReconciled.noteStartupReconciled();
  await preReconciled.ensureReady();
  assert.equal(skippedReconciles, 0);
});
