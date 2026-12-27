import { Agent } from "@earendil-works/pi-agent-core";
import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { assistantUsageRecord } from "./usage-accounting.js";
import { createEmptyUsageDatabase, createUsageStore } from "./usage-store-core.js";
import { createPromptCacheTelemetry } from "./pi-cache-telemetry.js";
import {
  createAssistantMessageEventStream,
  fauxAssistantMessage,
  normalizeContext,
  type Api,
  type Model,
  type SimpleStreamOptions,
} from "@earendil-works/pi-ai";
import { Type } from "typebox";
import { desktopChatExecutionOptions } from "./chat-generation-start.js";
import { createRemoteChatGenerationOwner } from "./chat-generation-owner.js";
import {
  adoptChatCacheWarmer,
  canWarmForegroundChat,
  IDLE_WARM_LIMIT,
  PiCacheWarmer,
  releaseChatCacheWarmer,
  settleReplyCacheWarmer,
  withPiCacheWarming,
  cacheWarmingEconomics,
  stopAllPiCacheWarmers,
  type CacheWarmingClock,
} from "./pi-cache-warming.js";
import type { ResolvedModelRuntime } from "./model-runtime-core.js";

class Clock implements CacheWarmingClock {
  time = 0;
  timers = new Map<object, { at: number; callback: () => void }>();
  now = () => this.time;
  setTimeout(callback: () => void, delay: number) {
    const id = {};
    this.timers.set(id, { at: this.time + delay, callback });
    return id;
  }
  clearTimeout(timer: unknown) {
    this.timers.delete(timer as object);
  }
  async advance(ms: number) {
    this.time += ms;
    for (const [id, timer] of this.timers)
      if (timer.at <= this.time) {
        this.timers.delete(id);
        timer.callback();
      }
    for (let index = 0; index < 24; index++) await Promise.resolve();
  }
}
const model: Model<Api> = {
  id: "priced",
  provider: "fixture",
  api: "openai-completions",
  baseUrl: "https://fixture.invalid",
  name: "Priced fixture",
  input: ["text"],
  reasoning: false,
  contextWindow: 200_000,
  maxTokens: 8_192,
  cost: { input: 10, output: 30, cacheRead: 1, cacheWrite: 12.5 },
  promptCache: { short: 300 },
};
function usageMessage() {
  return {
    ...fauxAssistantMessage("ordinary response"),
    usage: {
      input: 100_000,
      output: 10,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 100_010,
      cost: { input: 1, output: 0.0003, cacheRead: 0, cacheWrite: 0, total: 1.0003 },
    },
  };
}
type WarmOutcome = "stop" | "length" | "error" | "aborted";
function fixture(
  t: test.TestContext,
  settings: {
    documentId?: string;
    withinSpendingLimit?: () => Promise<boolean>;
    idleOnly?: boolean;
    approvedMemoryFacts?: () => Promise<readonly string[]>;
  } = {},
) {
  const clock = new Clock();
  const signal = new AbortController();
  const requests: Array<SimpleStreamOptions | undefined> = [];
  const contexts: unknown[] = [];
  const recorded: unknown[] = [];
  const refreshedAt: number[] = [];
  let database = createEmptyUsageDatabase();
  const usageStore = createUsageStore({
    load: async () => structuredClone(database),
    save: async (value) => {
      database = structuredClone(value);
    },
  });
  let enabled = true;
  let current = true;
  let warmCost = 0.10003;
  let resolutions = 0;
  let runtimeModel = model;
  let key = "fresh-key";
  let hold = false;
  let resolutionBarrier: Promise<void> | undefined;
  let completeHeld: (reason: WarmOutcome) => void = () => {};
  const runtime = (): ResolvedModelRuntime => ({
    model: runtimeModel,
    provider: {
      id: "fixture",
      label: "Fixture",
      kind: "openai",
      models: ["priced"],
      baseUrl: model.baseUrl,
      needsKey: true,
    },
    models: undefined as never,
    apiKey: key,
    headers: { Authorization: `Bearer ${key}` },
    streams: {
      streamSimple: (_model, context, options) => {
        requests.push(options);
        contexts.push(context);
        const stream = createAssistantMessageEventStream();
        completeHeld = (reason) => {
          const response = usageMessage();
          const message = {
            ...response,
            stopReason: reason,
            usage: {
              input: 0,
              output: 1,
              cacheRead: 100_000,
              cacheWrite: 0,
              totalTokens: 100_001,
              cost: {
                input: 0,
                output: 0.00003,
                cacheRead: warmCost - 0.00003,
                cacheWrite: 0,
                total: warmCost,
              },
            },
          };
          if (reason === "aborted" || reason === "error")
            stream.push({ type: "error", reason, error: message });
          else stream.push({ type: "done", reason, message });
          stream.end(message);
        };
        if (!hold) completeHeld("stop");
        return stream;
      },
    },
  });
  const warmer = new PiCacheWarmer({
    clock,
    signal: signal.signal,
    enabled: async () => enabled,
    isCurrent: () => current,
    resolveRuntime: async () => {
      resolutions++;
      await resolutionBarrier;
      return runtime();
    },
    recordUsage: async (message, freshRuntime) => {
      recorded.push(message);
      await usageStore.record(
        assistantUsageRecord({
          message,
          provider: freshRuntime.provider,
          model: freshRuntime.model,
          source: "cache-warm",
        }),
      );
    },
    onCacheRefreshed: (at) => refreshedAt.push(at),
    ...(settings.documentId ? { documentId: settings.documentId } : {}),
    ...(settings.withinSpendingLimit ? { withinSpendingLimit: settings.withinSpendingLimit } : {}),
    ...(settings.idleOnly ? { idleOnly: true } : {}),
    ...(settings.approvedMemoryFacts ? { approvedMemoryFacts: settings.approvedMemoryFacts } : {}),
  });
  t.after(() => warmer.dispose());
  const start = (options: SimpleStreamOptions = {}, selected = model, system?: string) => {
    const context = normalizeContext({
      ...(system === undefined ? {} : { systemPrompt: system }),
      messages: [{ role: "user", content: "in-memory prompt", timestamp: 1 }],
    });
    const response = warmer.requestStarted(selected, context, options);
    response(usageMessage());
    return context;
  };
  return {
    refreshedAt,
    usageStore,
    setCurrent: (value: boolean) => (current = value),
    setWarmCost: (value: number) => (warmCost = value),
    warmer,
    clock,
    signal,
    requests,
    contexts,
    recorded,
    start,
    setEnabled: (value: boolean) => (enabled = value),
    setKey: (value: string) => (key = value),
    setModel: (value: Model<Api>) => (runtimeModel = value),
    setHold: () => (hold = true),
    completeHeld: (reason: WarmOutcome) => completeHeld(reason),
    setResolutionBarrier: (value: Promise<void>) => (resolutionBarrier = value),
    resolutions: () => resolutions,
  };
}

test("warming waits for real usage, snapshots the prefix and resolves fresh credentials at dispatch", async (t) => {
  const h = fixture(t);
  assert.equal(h.clock.timers.size, 0);
  const context = h.start({ apiKey: "old-key", sessionId: "owned-chat" });
  context.messages.push({ role: "user", content: "later mutation", timestamp: 2 });
  h.setKey("rotated-key");
  await h.clock.advance(269_999);
  assert.equal(h.requests.length, 0);
  await h.clock.advance(1);
  assert.equal(h.resolutions(), 1);
  assert.equal(h.requests[0]?.apiKey, "rotated-key");
  assert.deepEqual(h.requests[0]?.headers, { Authorization: "Bearer rotated-key" });
  assert.equal(h.requests[0]?.maxTokens, 1);
  assert.equal(h.requests[0]?.maxRetries, 0);
  assert.equal(h.requests[0]?.sessionId, "owned-chat");
  assert.doesNotMatch(JSON.stringify(h.contexts), /later mutation/u);
  assert.equal(h.recorded.length, 1);
});

test("off, unknown economics, unsafe replay and late wakeups never dispatch", async (t) => {
  for (const scenario of [
    "off",
    "unpriced",
    "low-savings",
    "no-ttl",
    "late",
    "thinking",
    "payload",
    "headers",
  ] as const) {
    const h = fixture(t);
    let selected = model;
    if (scenario === "off") h.setEnabled(false);
    if (scenario === "unpriced")
      selected = { ...model, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } };
    if (scenario === "low-savings")
      selected = { ...model, cost: { input: 0.1, output: 0.1, cacheRead: 0.05, cacheWrite: 0 } };
    if (scenario === "no-ttl") selected = { ...model, promptCache: undefined };
    if (scenario === "thinking") selected = { ...model, api: "anthropic-messages" };
    h.start(
      scenario === "thinking"
        ? { reasoning: "high" }
        : scenario === "payload"
          ? { onPayload: () => ({}) }
          : scenario === "headers"
            ? { headers: { Authorization: "original-auth" } }
            : {},
      selected,
    );
    await h.clock.advance(scenario === "late" ? 300_000 : 270_000);
    assert.equal(h.requests.length, 0, scenario);
    assert.equal(h.clock.timers.size, 0, scenario);
  }
});

test("foreground requests serialize the model only once warming is economical", async (t) => {
  let serialized = 0;
  // Identity hashing serializes the model; count it through toJSON.
  const counted = (base: Model<Api>) =>
    Object.defineProperty({ ...base }, "toJSON", {
      value: () => {
        serialized++;
        return base;
      },
    }) as Model<Api>;
  const h = fixture(t);
  h.start(
    {},
    counted({ ...model, cost: { input: 0.1, output: 0.1, cacheRead: 0.05, cacheWrite: 0 } }),
  );
  assert.equal(serialized, 0);
  assert.equal(h.clock.timers.size, 0);
  const pending = h.warmer.requestStarted(
    counted(model),
    normalizeContext({ messages: [{ role: "user", content: "prefix", timestamp: 1 }] }),
  );
  assert.equal(serialized, 0, "nothing is hashed before provider usage is known");
  pending(usageMessage());
  assert.equal(serialized, 1);
  await h.clock.advance(270_000);
  assert.equal(h.requests.length, 1);
  assert.match(JSON.stringify(h.contexts), /prefix/u);
});

test("new requests replace timers; generation cancellation and settings off abort in-flight warming", async (t) => {
  const h = fixture(t);
  h.start();
  await h.clock.advance(100_000);
  h.start();
  await h.clock.advance(170_000);
  assert.equal(h.requests.length, 0);
  h.setHold();
  await h.clock.advance(100_000);
  assert.equal(h.requests.length, 1);
  stopAllPiCacheWarmers();
  assert.equal(h.requests[0]?.signal?.aborted, true);
  h.start();
  await h.clock.advance(300_000);
  assert.equal(h.requests.length, 1);
  const cancelled = fixture(t);
  cancelled.start();
  cancelled.signal.abort();
  await cancelled.clock.advance(270_000);
  assert.equal(cancelled.requests.length, 0);
});

test("request abort, endpoint change and fixed one-hour horizon stop warming", async (t) => {
  const aborted = fixture(t);
  const requestAbort = new AbortController();
  aborted.start({ signal: requestAbort.signal });
  requestAbort.abort();
  await aborted.clock.advance(270_000);
  assert.equal(aborted.requests.length, 0);
  const changed = fixture(t);
  changed.start();
  changed.setModel({ ...model, baseUrl: "https://changed.invalid" });
  await changed.clock.advance(270_000);
  assert.equal(changed.requests.length, 0);
  const capped = fixture(t);
  const inexpensive = { ...model, cost: { ...model.cost, cacheRead: 0.01 } };
  capped.setWarmCost(0.00103);
  capped.setModel(inexpensive);
  capped.start({}, inexpensive);
  for (let i = 0; i < 14; i++) await capped.clock.advance(270_000);
  assert.equal(capped.requests.length, 13);
  assert.equal(capped.clock.timers.size, 0);
});

test("pricing uses the matching long-context tier and charges the warm read plus one output token", () => {
  const basic = cacheWarmingEconomics(model, 100_000)!;
  assert.ok(Math.abs(basic.warmCost - 0.10003) < 1e-10);
  assert.ok(Math.abs(basic.expectedSavings - 1.04997) < 1e-10);
  const tiered = {
    cost: {
      ...model.cost,
      tiers: [{ inputTokensAbove: 50_000, input: 20, output: 60, cacheRead: 2, cacheWrite: 25 }],
    },
  };
  const estimate = cacheWarmingEconomics(tiered, 100_000)!;
  assert.ok(Math.abs(estimate.warmCost - 0.20006) < 1e-10);
  assert.ok(estimate.expectedSavings > 2);
});

test("the real Agent observes normalized tools and warms during a tool wait without executing extra tools", async (t) => {
  const h = fixture(t);
  let finishTool!: () => void;
  let startedTool!: () => void;
  const waiting = new Promise<void>((resolve) => {
    finishTool = resolve;
  });
  const started = new Promise<void>((resolve) => {
    startedTool = resolve;
  });
  let realRequests = 0;
  let toolCalls = 0;
  const agent = new Agent({
    initialState: {
      model,
      systemPrompt: "Unique system instructions",
      tools: [
        {
          name: "wait_fixture",
          label: "Wait",
          description: "Await an owned operation",
          parameters: Type.Object({}),
          execute: async () => {
            toolCalls++;
            startedTool();
            await waiting;
            return { content: [{ type: "text", text: "finished" }], details: {} };
          },
        },
      ],
    },
    streamFn: withPiCacheWarming(() => {
      const message = usageMessage();
      realRequests++;
      if (realRequests === 1) {
        message.content = [{ type: "toolCall", id: "wait-1", name: "wait_fixture", arguments: {} }];
        message.stopReason = "toolUse";
      }
      const stream = createAssistantMessageEventStream();
      stream.push({ type: "start", partial: message });
      stream.push({ type: "done", reason: message.stopReason as "stop" | "toolUse", message });
      stream.end(message);
      return stream;
    }, h.warmer),
  });
  agent.subscribe((event) => {
    if (event.type === "agent_end") h.warmer.dispose();
  });
  const running = agent.prompt("Run the waiting tool");
  await started;
  await h.clock.advance(270_000);
  assert.equal(h.requests.length, 1);
  assert.match(JSON.stringify(h.contexts[0]), /Unique system instructions/u);
  assert.match(JSON.stringify(h.contexts[0]), /Await an owned operation/u);
  assert.equal(toolCalls, 1);
  finishTool();
  await running;
  await h.clock.advance(270_000);
  assert.equal(h.requests.length, 1);
  assert.equal(realRequests, 2);
  assert.equal(toolCalls, 1);
});

test("settings changes and cancellation are checked again after asynchronous credential resolution", async (t) => {
  for (const action of ["disable", "cancel", "replace"] as const) {
    const h = fixture(t);
    let release!: () => void;
    h.setResolutionBarrier(
      new Promise<void>((resolve) => {
        release = resolve;
      }),
    );
    h.start();
    await h.clock.advance(270_000);
    assert.equal(h.resolutions(), 1);
    if (action === "disable") h.setEnabled(false);
    else if (action === "cancel") h.signal.abort();
    else h.start();
    release();
    await h.clock.advance(0);
    assert.equal(h.requests.length, 0, action);
  }
});

test("provider usage arriving after cancellation is recorded once without restarting warming", async (t) => {
  for (const reason of ["stop", "aborted"] as const) {
    const h = fixture(t);
    h.setHold();
    h.start();
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1);
    h.signal.abort();
    assert.equal(h.requests[0]?.signal?.aborted, true);
    h.completeHeld(reason);
    await h.clock.advance(0);
    assert.equal(h.recorded.length, 1, reason);
    assert.equal(h.clock.timers.size, 0, reason);
    await h.clock.advance(300_000);
    assert.equal(h.requests.length, 1, reason);
    assert.equal(h.recorded.length, 1, reason);
  }
});

test("ordinary desktop chat policy admits warming but remote and background accounting does not grant authority", async (t) => {
  const desktop = desktopChatExecutionOptions("turn-1", () => {});
  const owner = { id: 17, isDestroyed: () => false };
  const policy = { enabled: true, local: false, bot: false, owner, ...desktop };
  const h = fixture(t);
  if (canWarmForegroundChat(policy)) h.start();
  await h.clock.advance(270_000);
  assert.equal(
    h.requests.length,
    1,
    "the actual desktop caller's chat source must reach the warmer",
  );
  const remote = createRemoteChatGenerationOwner({
    deviceId: "paired",
    streamId: "remote-1",
    publish: () => {},
  });
  assert.equal(canWarmForegroundChat({ ...policy, owner: remote.owner }), false);
  for (const excluded of [
    { enabled: false },
    { local: true },
    { bot: true },
    { owner: { id: 0, isDestroyed: () => false } },
    { owner: { id: 17, isDestroyed: () => true } },
    { owner: { id: 17, kind: "remote" as const, isDestroyed: () => false } },
    { usageSource: "scheduled" as const },
    { usageSource: "subagent" as const },
    { mode: "assistant-automation" as const },
  ])
    assert.equal(canWarmForegroundChat({ ...policy, ...excluded }), false);
});

test("repeated refreshes share the savings from one future cache hit", async (t) => {
  const h = fixture(t);
  h.start();
  for (let i = 0; i < 14; i++) await h.clock.advance(270_000);
  const spent = h.requests.length * 0.10003;
  const oneAvoidedMiss = 1.25 - 0.1;
  assert.equal(h.requests.length, 10);
  assert.ok(oneAvoidedMiss - spent >= 0.05);
  assert.ok(
    oneAvoidedMiss - spent - 0.10003 < 0.05,
    "one more refresh loses the minimum remaining savings",
  );
  assert.equal(h.clock.timers.size, 0);
  // A new real provider request establishes a new prefix and savings opportunity.
  h.start();
  await h.clock.advance(270_000);
  assert.equal(h.requests.length, 11);
});

test("higher provider-reported charges consume the remaining refresh budget", async (t) => {
  const h = fixture(t);
  h.setWarmCost(1.05);
  h.start();
  await h.clock.advance(270_000);
  await h.clock.advance(270_000);
  assert.equal(h.requests.length, 1);
  assert.equal(h.recorded.length, 1);
  assert.equal(h.clock.timers.size, 0);
});

test("lost foreground ownership fences refreshes before and after asynchronous auth resolution", async (t) => {
  const detached = fixture(t);
  detached.start();
  detached.setCurrent(false);
  await detached.clock.advance(270_000);
  assert.equal(detached.resolutions(), 0);
  assert.equal(detached.requests.length, 0);
  const pending = fixture(t);
  let release!: () => void;
  pending.setResolutionBarrier(
    new Promise<void>((resolve) => {
      release = resolve;
    }),
  );
  pending.start();
  await pending.clock.advance(270_000);
  pending.setCurrent(false);
  release();
  await pending.clock.advance(0);
  assert.equal(pending.requests.length, 0);
  assert.equal(pending.clock.timers.size, 0);
});

// Load the actual host cancellation method with controlled service ports. The
// admission service receives the real active registry during module setup.
async function cancellationHost() {
  type Entry = {
    owner: { documentId: string };
    cancelRequested: boolean;
    stopCacheWarming: () => void;
    agent: { abort: () => void };
  };
  let active!: Map<string, Entry>;
  const children: string[] = [];
  const approvals: string[] = [];
  class UnusedService {}
  const mocks: Record<string, unknown> = {
    "../platform.js": { logger: { info() {} } },
    "./computer-use/generation-gate.js": { ComputerUseGenerationGate: UnusedService },
    "./chat-deletion-gate.js": { ChatDeletionGate: UnusedService },
    "./chat-workspace-mutation-gate.js": { ChatWorkspaceMutationGate: UnusedService },
    "./chat-turn-admission.js": { ChatTurnAdmission: UnusedService },
    "./generation-delta-coalescer.js": { GenerationDeltaCoalescer: UnusedService },
    "./chat-run-input-admission.js": {
      createChatRunInputAdmission: (ports: { active: Map<string, Entry> }) => {
        active = ports.active;
        return {};
      },
    },
    "./chat-owed-turns.js": await import("./chat-owed-turns.js"),
    "./chat-owed-turn-prompts.js": await import("./chat-owed-turn-prompts.js"),
    "./post-turn-settlement-queue.js": await import("./post-turn-settlement-queue.js"),
    "./chat-prompt-cache-state.js": {
      chatPromptCacheTelemetry: createPromptCacheTelemetry(),
      chatPromptGenerationStopped() {},
      chatPromptPrefixCompacted() {},
      forgetChatPromptCacheState() {},
    },
    "./subagents/child-agent-runtime.js": {
      subagentRuntimeRegistry: {
        setHealthMetrics() {},
        setLimits() {},
        setRuntimeFaultReporter() {},
        abortGeneration: (id: string) => children.push(id),
      },
    },
    "./tool-approval.js": {
      ToolApprovalCoordinator: class {
        cancelStream(id: string) {
          approvals.push(id);
        }
      },
    },
    "./approval-gate/approval-analytics.js": { ApprovalAnalytics: UnusedService },
    "./ask-user-question-coordinator.js": { AskUserQuestionCoordinator: UnusedService },
    "./workspace-files-touched.js": { createWorkspaceFilesTouchedNotifier: () => () => {} },
    "./acp/scratch-directory.js": {
      createAcpScratchDirectories: () => ({ directoryFor: async () => "", forget: async () => {} }),
    },
    "./desktop-stream-handoff.js": {
      DesktopLiveStreamAccumulator: class {
        begin() {}
        finish() {}
        snapshotForChat() {
          return null;
        }
      },
    },
  };
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL("./llm-client.ts", import.meta.url))],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    external: ["*"],
  });
  const module = { exports: {} as typeof import("./llm-client.js") };
  new Function("require", "module", "exports", bundle.outputFiles[0]!.text)(
    (name: string) => mocks[name] ?? {},
    module,
    module.exports,
  );
  return { client: module.exports.llmClient, active, children, approvals };
}

test("host Stop immediately aborts owned warming while an active Agent is still draining", async (t) => {
  const host = await cancellationHost();
  const owned = fixture(t);
  const other = fixture(t);
  owned.setHold();
  other.setHold();
  owned.start();
  other.start();
  await owned.clock.advance(270_000);
  await other.clock.advance(270_000);
  let agentAborts = 0;
  host.active.set("owned", {
    owner: { documentId: "document-owned" },
    cancelRequested: false,
    stopCacheWarming: () => owned.warmer.dispose(),
    agent: {
      abort: () => {
        agentAborts++;
        assert.equal(owned.requests[0]?.signal?.aborted, true);
      },
    },
  });
  host.active.set("other", {
    owner: { documentId: "document-other" },
    cancelRequested: false,
    stopCacheWarming: () => other.warmer.dispose(),
    agent: { abort() {} },
  });
  assert.equal(host.client.cancel("owned", "user_stop", "document-other"), false);
  assert.equal(owned.requests[0]?.signal?.aborted, false);
  assert.equal(host.client.cancel("owned", "user_stop", "document-owned"), true);
  assert.equal(
    owned.signal.signal.aborted,
    false,
    "the initialization signal is not the active Agent lifetime",
  );
  assert.equal(owned.requests[0]?.signal?.aborted, true);
  assert.equal(other.requests[0]?.signal?.aborted, false);
  assert.equal(host.client.cancel("owned", "user_stop", "document-owned"), false);
  assert.equal(agentAborts, 1);
  assert.deepEqual(host.children, ["owned"]);
  assert.deepEqual(host.approvals, ["owned"]);
  owned.completeHeld("length");
  await owned.clock.advance(0);
  const summary = await owned.usageStore.summary("all");
  assert.equal(summary.totals.requests, 1);
  assert.equal(summary.totals.completedRequests, 1);
  assert.equal(summary.totals.hostedCostUsd, 0.10003);
  assert.equal(owned.clock.timers.size, 0);
});

test("host cancel honors takeBackOnEmpty only for live non-remote renderer user_stop", async () => {
  const host = await cancellationHost();
  const makeEntry = (owner: Record<string, unknown>, extra: Record<string, unknown> = {}) => ({
    owner: { id: 10, documentId: "doc-1", isDestroyed: () => false, ...owner },
    cancelRequested: false,
    rendererDetached: false,
    stopCacheWarming: () => {},
    agent: { abort() {}, abortForShutdown() {} },
    ...extra,
  });

  const liveDesktop = makeEntry({});
  const quickChatNoOptIn = makeEntry({});
  const remoteOwner = makeEntry({ kind: "remote" });
  const headlessOwner = makeEntry({ id: 0 });
  const detachedRenderer = makeEntry({}, { rendererDetached: true });
  const shutdownStop = makeEntry({});

  host.active.set("live-desktop", liveDesktop);
  host.active.set("quick-chat", quickChatNoOptIn);
  host.active.set("remote", remoteOwner);
  host.active.set("headless", headlessOwner);
  host.active.set("detached", detachedRenderer);
  host.active.set("shutdown", shutdownStop);

  assert.equal(
    host.client.cancel("live-desktop", "user_stop", "doc-1", { takeBackOnEmpty: true }),
    true,
  );
  assert.equal((liveDesktop as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, true);

  assert.equal(host.client.cancel("quick-chat", "user_stop", "doc-1"), true);
  assert.equal((quickChatNoOptIn as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, undefined);

  assert.equal(host.client.cancel("remote", "user_stop", "doc-1", { takeBackOnEmpty: true }), true);
  assert.equal((remoteOwner as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, undefined);

  assert.equal(
    host.client.cancel("headless", "user_stop", "doc-1", { takeBackOnEmpty: true }),
    true,
  );
  assert.equal((headlessOwner as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, undefined);

  assert.equal(
    host.client.cancel("detached", "user_stop", "doc-1", { takeBackOnEmpty: true }),
    true,
  );
  assert.equal((detachedRenderer as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, undefined);

  assert.equal(
    host.client.cancel("shutdown", "application_shutdown", "doc-1", { takeBackOnEmpty: true }),
    true,
  );
  assert.equal((shutdownStop as { takeBackOnEmpty?: boolean }).takeBackOnEmpty, undefined);
});

test("one-token warming completion, provider errors and aborts retain distinct billed outcomes", async (t) => {
  for (const reason of ["length", "error", "aborted"] as const) {
    const h = fixture(t);
    h.setHold();
    h.start();
    await h.clock.advance(270_000);
    assert.equal(h.requests[0]?.maxTokens, 1);
    h.completeHeld(reason);
    await h.clock.advance(0);
    const summary = await h.usageStore.summary("all");
    assert.equal(summary.totals.requests, 1);
    assert.equal(summary.totals.completedRequests, reason === "length" ? 1 : 0);
    assert.equal(summary.totals.failedRequests, reason === "error" ? 1 : 0);
    assert.equal(summary.totals.cancelledRequests, reason === "aborted" ? 1 : 0);
    assert.equal(summary.totals.hostedCostUsd, 0.10003);
    assert.equal(summary.totals.tokens.cacheRead, 100_000);
    assert.equal(summary.totals.tokens.output, 1);
    assert.equal(h.clock.timers.size, reason === "length" ? 1 : 0);
    // Only a completed refresh restarts the cache lifetime shown to the user, from its dispatch.
    assert.deepEqual(h.refreshedAt, reason === "length" ? [270_000] : []);
  }
});

// A Claude model on Anthropic's API with no declared tier: Pi has no
// lifetime for it, so the documented five-minute (or hour) lifetime applies.
const claude: Model<Api> = {
  ...model,
  id: "claude-fixture-5",
  provider: "anthropic",
  api: "anthropic-messages",
  name: "Claude fixture",
  promptCache: undefined,
};

test("warming uses the documented lifetime for the request's retention, refreshing ahead of expiry", async (t) => {
  const short = fixture(t);
  short.setModel(claude);
  short.start({}, claude);
  await short.clock.advance(269_999);
  assert.equal(short.requests.length, 0);
  await short.clock.advance(1);
  assert.equal(short.requests.length, 1, "a five-minute cache is refreshed ten percent early");
  assert.equal(short.requests[0]?.cacheRetention, "short");

  const long = fixture(t);
  long.setModel(claude);
  long.start({ cacheRetention: "long" }, claude);
  await long.clock.advance(270_000);
  assert.equal(long.requests.length, 0, "an hour-long cache does not need the five-minute refresh");
  await long.clock.advance(3_240_000 - 270_000);
  assert.equal(long.requests.length, 1);
  assert.equal(
    long.requests[0]?.cacheRetention,
    "long",
    "the refresh keeps the hour-long entry it refreshes",
  );
  await long.clock.advance(3_240_000);
  assert.equal(long.requests.length, 1, "a second refresh would pass the one-hour horizon");

  for (const [label, selected, options] of [
    ["no documented lifetime", { ...model, promptCache: undefined }, {}],
    ["long retention without a long lifetime", model, { cacheRetention: "long" as const }],
    ["caching off", claude, { cacheRetention: "none" as const }],
  ] as const) {
    const h = fixture(t);
    h.setModel(selected);
    h.start(options, selected);
    for (let i = 0; i < 5; i++) await h.clock.advance(900_000);
    assert.equal(h.requests.length, 0, label);
    assert.equal(h.clock.timers.size, 0, label);
  }
});

test("a settled chat its window still shows is warmed at Pi's idle odds a bounded number of times", async (t) => {
  const h = fixture(t);
  h.start();
  assert.equal(h.warmer.settle({ isCurrent: () => true }), true);
  for (let i = 0; i < IDLE_WARM_LIMIT + 3; i++) await h.clock.advance(270_000);
  assert.equal(h.requests.length, IDLE_WARM_LIMIT);
  assert.equal(h.clock.timers.size, 0);
  assert.equal(h.warmer.isDisposed, true, "the warmer ends with its idle run");
  // A 15% chance of a reply before expiry must still save the minimum:
  // a five-minute cache whose miss costs little more than a read is not kept.
  const cheap = fixture(t);
  const thin = { ...model, cost: { ...model.cost, cacheWrite: 5 } };
  cheap.setModel(thin);
  cheap.start({}, thin);
  assert.equal(cheap.warmer.settle({ isCurrent: () => true }), false);
  assert.equal(cheap.warmer.isDisposed, true);
  await cheap.clock.advance(270_000);
  assert.equal(cheap.requests.length, 0);
});

test("an idle-only warmer sends nothing while the reply streams, then keeps the settled chat warm within the idle limits", async (t) => {
  const h = fixture(t, { idleOnly: true });
  h.start();
  // The reply is still running: a host whose runtime warms during it owns that part.
  await h.clock.advance(120_000);
  assert.equal(h.clock.timers.size, 0);
  assert.equal(h.requests.length, 0);
  assert.equal(h.warmer.settle({ isCurrent: () => true }), true);
  // The first refresh is due from the last request, not from settling.
  await h.clock.advance(150_000);
  assert.equal(h.requests.length, 1);
  assert.equal(h.requests[0]?.maxTokens, 1);
  for (let i = 0; i < IDLE_WARM_LIMIT + 3; i++) await h.clock.advance(270_000);
  assert.equal(h.requests.length, IDLE_WARM_LIMIT);
  assert.equal(h.warmer.isDisposed, true);
  // A reply that outlived its cache's refresh window has nothing left to keep.
  const late = fixture(t, { idleOnly: true });
  late.start();
  await late.clock.advance(600_000);
  assert.equal(late.warmer.settle({ isCurrent: () => true }), false);
  assert.equal(late.warmer.isDisposed, true);
  assert.equal(late.requests.length, 0);
});

test("idle warming stops when the window leaves the chat or the chat changed, before credentials are read", async (t) => {
  let shown = true;
  const left = fixture(t);
  left.start();
  assert.equal(left.warmer.settle({ isCurrent: () => shown }), true);
  shown = false;
  await left.clock.advance(270_000);
  assert.equal(left.resolutions(), 0);
  assert.equal(left.requests.length, 0);
  assert.equal(left.warmer.isDisposed, true);

  const changed = fixture(t);
  changed.start();
  let checks = 0;
  assert.equal(
    changed.warmer.settle({
      isCurrent: () => true,
      stillCurrent: async () => {
        checks++;
        return checks < 2;
      },
    }),
    true,
  );
  await changed.clock.advance(270_000);
  assert.equal(changed.requests.length, 1);
  await changed.clock.advance(270_000);
  assert.equal(checks, 2);
  assert.equal(
    changed.resolutions(),
    1,
    "a changed chat never resolves credentials for the stale prefix",
  );
  assert.equal(changed.requests.length, 1);

  const off = fixture(t);
  off.start();
  assert.equal(off.warmer.settle({ isCurrent: () => true }), true);
  stopAllPiCacheWarmers();
  await off.clock.advance(270_000);
  assert.equal(off.requests.length, 0, "turning warming off ends idle warmers too");
});

test("no refresh is sent once the chat's spending limit refuses, while streaming or idle", async (t) => {
  for (const phase of ["streaming", "idle"] as const) {
    // A meter that refuses once the counted warms reach the limit, as the
    // chat's own spending gate does after its usage settles.
    let spent = 0;
    const limit = 0.25;
    const h = fixture(t, { withinSpendingLimit: async () => spent < limit });
    const recordedBefore = () => h.recorded.length;
    h.start();
    if (phase === "idle") assert.equal(h.warmer.settle({ isCurrent: () => true }), true);
    spent = 0.2; // the reply itself
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1, `${phase}: within the limit the first refresh is sent`);
    spent += 0.1; // that refresh's charge takes the chat past its limit
    for (let i = 0; i < 6; i++) await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1, `${phase}: nothing is sent after the limit refuses`);
    assert.equal(h.resolutions(), 1, `${phase}: credentials are not read for a refused refresh`);
    assert.equal(recordedBefore(), 1);
    assert.equal(h.warmer.isDisposed, true, `${phase}: the warmer ends for good`);
    assert.equal(h.clock.timers.size, 0);
    // A new request on a refused warmer never arms another refresh.
    spent = 0;
    h.start();
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1, `${phase}: a refused warmer stays ended`);
  }
  // A gate that fails to answer refuses too.
  const failing = fixture(t, {
    withinSpendingLimit: async () => {
      throw new Error("store unavailable");
    },
  });
  failing.start();
  await failing.clock.advance(270_000);
  assert.equal(failing.requests.length, 0);
  assert.equal(failing.resolutions(), 0);
});

test("settling keeps nothing when the reply left no economical prefix or the cache outlives the idle horizon", async (t) => {
  const none = fixture(t);
  assert.equal(none.warmer.settle({ isCurrent: () => true }), false);
  assert.equal(none.warmer.isDisposed, true);
  const hidden = fixture(t);
  hidden.start();
  assert.equal(hidden.warmer.settle({ isCurrent: () => false }), false);
  // Pi's idle horizon is 30 minutes from the real request; an hour-long
  // cache is still alive then, so there is nothing to refresh.
  const long = fixture(t);
  long.setModel(claude);
  long.start({ cacheRetention: "long" }, claude);
  assert.equal(long.warmer.settle({ isCurrent: () => true }), false);
  await long.clock.advance(3_240_000);
  assert.equal(long.requests.length, 0);
});

test("each chat keeps one warmer, which a new reply replaces and only the window that showed it releases", async (t) => {
  const first = fixture(t, { documentId: "window-a" });
  first.start();
  first.warmer.settle({ isCurrent: () => true });
  adoptChatCacheWarmer("chat-1", first.warmer);
  const second = fixture(t, { documentId: "window-a" });
  adoptChatCacheWarmer("chat-1", second.warmer);
  assert.equal(first.warmer.isDisposed, true, "a new reply ends the earlier idle warmer");
  await first.clock.advance(270_000);
  assert.equal(first.requests.length, 0);

  second.start();
  second.warmer.settle({ isCurrent: () => true });
  assert.equal(releaseChatCacheWarmer("chat-1", "window-b"), false);
  assert.equal(second.warmer.isDisposed, false);
  assert.equal(releaseChatCacheWarmer("chat-1", "window-a"), true);
  assert.equal(second.warmer.isDisposed, true);
  assert.equal(releaseChatCacheWarmer("chat-1", "window-a"), false);

  const replyWithoutWarming = fixture(t);
  replyWithoutWarming.start();
  replyWithoutWarming.warmer.settle({ isCurrent: () => true });
  adoptChatCacheWarmer("chat-2", replyWithoutWarming.warmer);
  adoptChatCacheWarmer("chat-2", undefined);
  assert.equal(replyWithoutWarming.warmer.isDisposed, true);
});

test("a saved reply in an open window keeps warming until the chat is written again; other endings stop at once", async (t) => {
  let chat: { summaryRevision: string; providerId: string; model: string } | null = {
    summaryRevision: "r1",
    providerId: "fixture",
    model: "priced",
  };
  let closed = false;
  const owner = { isDestroyed: () => closed };
  const kept = fixture(t);
  kept.start();
  await settleReplyCacheWarmer(kept.warmer, { owner, delivered: true, chat: async () => chat });
  await kept.clock.advance(270_000);
  assert.equal(kept.requests.length, 1);
  chat = { ...chat, summaryRevision: "r2" };
  await kept.clock.advance(270_000);
  assert.equal(
    kept.requests.length,
    1,
    "a new message, model switch or compaction rewrites the chat",
  );
  assert.equal(kept.warmer.isDisposed, true);

  for (const [label, delivered, destroyed, stored] of [
    ["stopped or failed reply", false, false, chat],
    ["closed window", true, true, chat],
    ["removed chat", true, false, null],
  ] as const) {
    closed = destroyed;
    const h = fixture(t);
    h.start();
    await settleReplyCacheWarmer(h.warmer, { owner, delivered, chat: async () => stored });
    assert.equal(h.warmer.isDisposed, true, label);
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 0, label);
  }
  closed = false;
  const unreadable = fixture(t);
  unreadable.start();
  await settleReplyCacheWarmer(unreadable.warmer, {
    owner,
    delivered: true,
    chat: async () => {
      throw new Error("index locked");
    },
  });
  assert.equal(unreadable.warmer.isDisposed, true);
});

test("a request stating a memory fact the person removed is never replayed, streaming or idle", async (t) => {
  const told = "- [memory:fact-1] Keeps bees on the roof";
  const system = `Base instructions.\n\n<volatile_memory scope="workspace:w">\n${told}\n</volatile_memory>`;
  for (const phase of ["streaming", "idle"] as const) {
    let approved: readonly string[] = [told];
    const h = fixture(t, { approvedMemoryFacts: async () => approved });
    h.start({}, model, system);
    if (phase === "idle") assert.equal(h.warmer.settle({ isCurrent: () => true }), true);
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1, `${phase}: an approved fact is warmed`);
    assert.match(JSON.stringify(h.contexts[0]), /bees on the roof/u);
    // Forgetting the fact (or turning memory off) writes nothing to the chat.
    approved = [];
    for (let i = 0; i < 4; i++) await h.clock.advance(270_000);
    assert.equal(h.requests.length, 1, `${phase}: the forgotten fact is not sent again`);
    assert.equal(h.resolutions(), 1, `${phase}: credentials are not read for it`);
    assert.equal(h.warmer.isDisposed, true, `${phase}: the warmer ends for good`);
    assert.equal(h.clock.timers.size, 0);
  }
  // Facts that cannot be confirmed are not sent: no reader, or one that fails.
  for (const [label, reader] of [
    ["no reader", undefined],
    [
      "unreadable store",
      async () => {
        throw new Error("store locked");
      },
    ],
  ] as const) {
    const h = fixture(t, reader ? { approvedMemoryFacts: reader } : {});
    h.start({}, model, system);
    await h.clock.advance(270_000);
    assert.equal(h.requests.length, 0, label);
    assert.equal(h.resolutions(), 0, label);
    assert.equal(h.warmer.isDisposed, true, label);
  }
  // A request that states no fact needs no reader.
  const plain = fixture(t);
  plain.start({}, model, "Base instructions.");
  await plain.clock.advance(270_000);
  assert.equal(plain.requests.length, 1);
});
