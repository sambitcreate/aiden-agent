import { InMemorySessionRepo } from "./pi-session-repository-port.js";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import fsPromises, {
  appendFile,
  chmod,
  lstat,
  mkdtemp,
  mkdir,
  readFile,
  readdir,
  rm,
  stat,
  symlink,
  unlink,
  writeFile,
} from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { JsonlSessionRepo, TODO_CONTEXT } from "./pi-legacy-harness.js";
import { NodeExecutionEnv } from "./pi-legacy-harness.js";
import {
  createAssistantMessageEventStream,
  createModels,
  fauxAssistantMessage,
  fauxProvider,
  normalizeContext,
  type Api,
  type AssistantMessage,
  type AssistantMessageEventStream,
  type Message,
  type Model,
  type ToolCall,
} from "@earendil-works/pi-ai";
import {
  boundPreparationRetainedTail,
  compactMessagesForLlmSummary,
  createPiCompactionModels,
  CompactionSummaryBudgetError,
  compactionFailureDiagnosticFields,
  PiCompactionCoordinator,
  type PiCompactionEvent,
} from "./pi-compaction-core.js";
import { VccError } from "./pi-vcc/errors.js";
import {
  CompactionError,
  DEFAULT_COMPACTION_SETTINGS,
  prepareCompaction,
  type CompactionPreparation,
} from "./pi-legacy-harness.js";
import {
  DEFAULT_COMPACTION_KEEP_RECENT_TOKENS,
  DEFAULT_COMPACTION_RESERVE_TOKENS,
} from "../../renderer/shared/compaction.js";
import {
  AIDEN_CHAT_MESSAGE_MARKER,
  AIDEN_PI_TRANSACTION,
  appendPiMessages,
  beginPiGenerationTurn,
  beginPiVisibleTurnLease,
  PiCompactionSessionStore,
  syncChatMessagesToPiSession,
  projectVisibleHistoryWithoutSkills,
} from "./pi-compaction-session-store.js";
import { buildModel, type ResolvedModelRuntime } from "./model-runtime-core.js";
import { parseModelCatalog, resolveProviderRuntimeLimits } from "./models-catalog-core.js";
import { createCompactionPrecomputes } from "./compaction-precompute.js";
import { sideCallModelKey } from "./side-call-prefix.js";
import type { ChatMessage } from "./types.js";
import type { AgentMessage } from "@earendil-works/pi-agent-core";
import { UsageLimitGate, usageLimitMaxWaitMs } from "./usage-limit-core.js";
import { withUsageLimitWait } from "./usage-limit-stream.js";
import { createPiSessionPort, type PiSessionPort } from "./pi-session-port.js";
import { migratePiSessionJournal } from "./pi-session-migration.js";
import { upgradeOldPiV4File } from "./pi-session-v4-upgrade.js";
import { withJournaledCanvasStatusNote } from "./design-canvas/status-note.js";
import { CANVAS_STATUS_SECTION } from "../../renderer/shared/design-canvas/canvas-summary.js";
import {
  DESIGN_PAGE_INSPECT_SECTION,
  withDesignInspectNote,
} from "./design-canvas/inspect-note.js";
import { ON_DEMAND_DECLARED_ENTRY, onDemandDeclaredOfBranch } from "./on-demand-tools.js";
import { hookContextMessage } from "./workspace-chat-hooks.js";
import {
  chatStateRecord,
  chatStateUpdateMessage,
  memoryFactLinesInBranch,
  withoutForgottenFactsSession,
  type ChatTurnState,
} from "./chat-frozen-state.js";
import { compileVcc } from "./pi-vcc/compiler.js";
import { MediaLimitStore, mediaRouteForModel } from "./media-limit.js";
import { SCREENSHOT_TRIM_LIMITS } from "./screenshot-trimming.js";
import { rememberStableHead, withPromptCacheBreakpoints } from "./prompt-cache-breakpoints.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

const ZERO_COST = {
  input: 0,
  output: 0,
  cacheRead: 0,
  cacheWrite: 0,
  total: 0,
};

function structuredSummary(label: string): string {
  return `## Goal\n${label}\n\n## Constraints & Preferences\n- none\n\n## Progress\n### Done\n- [x] preserved state\n\n### In Progress\n- [ ] continue\n\n### Blocked\n- none\n\n## Key Decisions\n- preserve continuity\n\n## Next Steps\n1. Continue\n\n## Critical Context\n- ${label}`;
}

function splitSummary(label: string): string {
  return `## Original Request\n${label}\n\n## Early Progress\n- preserved\n\n## Context for Suffix\n- continue`;
}

async function memorySession(id = "compaction-test"): Promise<PiSessionPort> {
  return createPiSessionPort(await new InMemorySessionRepo().create({ id }));
}

function user(text: string, timestamp = Date.now()) {
  return { role: "user" as const, content: text, timestamp };
}

function assistant(
  model: Model<Api>,
  options: {
    input?: number;
    output?: number;
    stopReason?: AssistantMessage["stopReason"];
    errorMessage?: string;
    timestamp?: number;
    text?: string;
  } = {},
): AssistantMessage {
  const input = options.input ?? 950;
  const output = options.output ?? 20;
  return {
    role: "assistant",
    content: [{ type: "text", text: options.text ?? "Working state." }],
    api: model.api,
    provider: model.provider,
    model: model.id,
    usage: {
      input,
      output,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: input + output,
      cost: { ...ZERO_COST },
    },
    stopReason: options.stopReason ?? "stop",
    errorMessage: options.errorMessage,
    timestamp: options.timestamp ?? Date.now(),
  };
}

function compactionFixture() {
  const faux = fauxProvider({
    api: "openai-completions",
    provider: "faux-compaction",
    models: [{ id: "faux-summary", contextWindow: 1_000, maxTokens: 200 }],
  });
  const models = createModels();
  models.setProvider(faux.provider);
  return { faux, models, model: faux.getModel() as Model<Api> };
}

async function appendCompressibleHistory(
  session: PiSessionPort,
  model: Model<Api>,
  suffix = "one",
): Promise<AssistantMessage> {
  await session.appendMessage(user(`old-${suffix}: ${"x".repeat(1_200)}`));
  await session.appendMessage(assistant(model, { input: 400, text: `middle-${suffix}` }));
  await session.appendMessage(user(`latest-${suffix}: ${"y".repeat(500)}`));
  const last = assistant(model, { input: 950, text: `answer-${suffix}` });
  await session.appendMessage(last);
  return last;
}

test("Pi coordinator appends a native checkpoint and rebuilds from it", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("Continue."))]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const before = await session.getEntries();
  const events: PiCompactionEvent[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    onEvent: (event) => events.push(event),
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, true);
  assert.equal(result.shouldRetry, false);
  assert.equal(result.messages?.[0]?.role, "compactionSummary");
  const after = await session.getEntries();
  assert.equal(after.length, before.length + 1);
  assert.equal(after[after.length - 1]?.type, "compaction");
  const checkpoint = after[after.length - 1];
  const endEvent = events.find((event) => event.type === "end");
  assert.deepEqual(
    checkpoint?.type === "compaction" ? checkpoint.usage : undefined,
    endEvent?.type === "end" ? endEvent.result?.usage : undefined,
  );
  assert.ok(endEvent?.type === "end" && endEvent.result?.usage);
  assert.deepEqual(
    events.map((event) => event.type),
    ["start", "end"],
  );
});

/**
 * A chat whose older history holds a `<state_update>` that added a memory
 * fact the person has since removed, and whose recent tail holds one that
 * added a fact still approved.
 */
async function historyWithMemoryUpdates(
  session: PiSessionPort,
  model: Model<Api>,
): Promise<AssistantMessage> {
  const state: ChatTurnState = { branch: "main", permission: "ask", memory: "", canvas: "" };
  const withFact = (line: string): ChatTurnState => ({ ...state, memory: `Memory:\n${line}` });
  await session.appendMessage(user(`old: ${"x".repeat(1_200)}`, 1));
  await session.appendMessage(
    chatStateUpdateMessage(
      chatStateRecord(state),
      withFact("- [memory:m2] REMOVED_FACT_CANARY deploys on Fridays."),
      2,
    ),
  );
  await session.appendMessage(assistant(model, { input: 400, text: "middle", timestamp: 3 }));
  await session.appendMessage(user(`latest: ${"y".repeat(500)}`, 4));
  await session.appendMessage(
    chatStateUpdateMessage(
      chatStateRecord(state),
      withFact("- [memory:m3] KEPT_FACT_CANARY uses pnpm."),
      5,
    ),
  );
  const last = assistant(model, { input: 950, text: "answer", timestamp: 6 });
  await session.appendMessage(last);
  return last;
}

for (const trigger of ["automatic", "manual"] as const) {
  test(`${trigger === "automatic" ? "an" : "a"} ${trigger} compaction never sends a memory fact in a state update to the summarizer`, async () => {
    const { faux, models, model } = compactionFixture();
    const requests: string[] = [];
    faux.setResponses([
      (context) => {
        requests.push(JSON.stringify(context));
        return fauxAssistantMessage(structuredSummary("Continue."));
      },
    ]);
    const session = await memorySession(`memory-facts-${trigger}`);
    const last = await historyWithMemoryUpdates(session, model);
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    });

    const result =
      trigger === "automatic" ? await coordinator.check(last) : await coordinator.compact();

    assert.equal(result.compacted, true, result.errorMessage);
    assert.equal(requests.length, 1);
    assert.match(requests[0]!, /old: x/u, "the older history is summarized");
    assert.doesNotMatch(requests[0]!, /REMOVED_FACT_CANARY|KEPT_FACT_CANARY|\[memory:/u);
    const checkpoint = [...(await session.getEntries())]
      .reverse()
      .find((entry) => entry.type === "compaction");
    assert.ok(checkpoint?.type === "compaction");
    assert.doesNotMatch(checkpoint.summary, /REMOVED_FACT_CANARY/u);
    assert.match(
      JSON.stringify(checkpoint.retainedTail),
      /KEPT_FACT_CANARY/u,
      "the retained tail is kept as written; each turn's reading removes what is no longer approved",
    );
  });
}

test("a summary does not keep a removed fact the chat also stated, when the turn reads the journal with it projected out", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    () =>
      fauxAssistantMessage(
        `${structuredSummary("Continue.")}\n- REMOVED_FACT_CANARY deploys on Fridays.`,
      ),
  ]);
  const journal = await memorySession("memory-facts-forgotten");
  await journal.appendMessage(
    user("REMOVED_FACT_CANARY deploys on Fridays, so plan around it.", 0),
  );
  await historyWithMemoryUpdates(journal, model);
  // The person removed m2; the turn reads the journal without it.
  const current: ChatTurnState = {
    branch: "main",
    permission: "ask",
    memory: "Memory:\n- [memory:m3] KEPT_FACT_CANARY uses pnpm.",
    canvas: "",
  };
  const result = await new PiCompactionCoordinator({
    session: withoutForgottenFactsSession(journal, current),
    journalMemoryFacts: async () => memoryFactLinesInBranch(await journal.getBranch()),
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  }).compact();

  assert.equal(result.compacted, true, result.errorMessage);
  const checkpoint = [...(await journal.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.ok(checkpoint?.type === "compaction");
  assert.doesNotMatch(checkpoint.summary, /REMOVED_FACT_CANARY/u);
  assert.match(checkpoint.summary, /Continue\./u, "the rest of the summary is kept");
});

test("a local compaction keeps a retained tail whose state update carries a memory fact", async () => {
  const { faux, models, model } = compactionFixture();
  const session = await memorySession("memory-facts-local");
  const last = await historyWithMemoryUpdates(session, model);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    engine: "vcc",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    compileVcc: async (input) =>
      compileVcc(input) as unknown as Awaited<
        ReturnType<
          NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
        >
      >,
  }).check(last);

  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(faux.state.callCount, 0);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.ok(checkpoint?.type === "compaction");
  assert.doesNotMatch(checkpoint.summary, /REMOVED_FACT_CANARY|KEPT_FACT_CANARY/u);
  assert.match(JSON.stringify(checkpoint.retainedTail), /KEPT_FACT_CANARY/u);
});

test("summary instructions reach the summary request once the compaction starts", async () => {
  const { faux, models, model } = compactionFixture();
  const requests: string[] = [];
  faux.setResponses([
    (context) => {
      requests.push(JSON.stringify(context));
      return fauxAssistantMessage(structuredSummary("Continue."));
    },
  ]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const order: string[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    onEvent: (event) => order.push(event.type),
    summaryInstructions: async (reason, signal) => {
      order.push(`instructions:${reason}:${signal.aborted}`);
      return "  KEEP_THE_MIGRATION_PLAN  ";
    },
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, true);
  assert.deepEqual(order, ["start", "instructions:threshold:false", "end"]);
  assert.equal(requests.length, 1);
  assert.match(requests[0]!, /Additional focus: KEEP_THE_MIGRATION_PLAN/u);
});

test("a failing summary-instruction source never fails the compaction", async () => {
  const { faux, models, model } = compactionFixture();
  const requests: string[] = [];
  faux.setResponses([
    (context) => {
      requests.push(JSON.stringify(context));
      return fauxAssistantMessage(structuredSummary("Continue."));
    },
  ]);
  const session = await memorySession();
  await appendCompressibleHistory(session, model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    summaryInstructions: async () => {
      throw new Error("hook dispatcher failed");
    },
  });

  const result = await coordinator.compact();

  assert.equal(result.compacted, true);
  assert.equal(result.errorMessage, undefined);
  assert.equal(requests.length, 1);
  assert.doesNotMatch(requests[0]!, /Additional focus/u);
});

test("repeated compaction updates the previous Pi summary", async () => {
  const { faux, models, model: fixtureModel } = compactionFixture();
  const model = { ...fixtureModel, contextWindow: 2_000 };
  const summarySeen: boolean[] = [];
  faux.setResponses([
    fauxAssistantMessage(structuredSummary("first checkpoint")),
    (context) => {
      summarySeen.push(JSON.stringify(context).includes("first checkpoint"));
      return fauxAssistantMessage(structuredSummary("updated checkpoint"));
    },
  ]);
  const session = await memorySession();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  await appendCompressibleHistory(session, model, "first");
  assert.equal((await coordinator.compact()).compacted, true);
  const second = await appendCompressibleHistory(session, model, "second");
  second.timestamp = Date.now() + 1_000;
  assert.equal((await coordinator.compact()).compacted, true);

  assert.deepEqual(summarySeen, [true]);
  const compactions = (await session.getEntries()).filter((entry) => entry.type === "compaction");
  assert.equal(compactions.length, 2);
  assert.equal(
    compactions[compactions.length - 1]?.summary,
    structuredSummary("updated checkpoint"),
  );
});

test("repeated split with no new history preserves current upstream fallback behavior", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    fauxAssistantMessage(structuredSummary("OLD_GOAL_CANARY")),
    fauxAssistantMessage(splitSummary("CURRENT_PREFIX_CANARY")),
  ]);
  const session = await memorySession("repeated-split-upstream-parity");
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const first = await appendCompressibleHistory(session, model, "retained-turn");
  assert.equal((await coordinator.check(first)).compacted, true);
  const sameTurnSuffix = assistant(model, {
    input: 950,
    text: `same retained turn ${"z".repeat(800)}`,
    timestamp: Date.now() + 1_000,
  });
  await session.appendMessage(sameTurnSuffix);
  assert.equal((await coordinator.check(sameTurnSuffix)).compacted, true);

  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  const summary = checkpoint?.type === "compaction" ? checkpoint.summary : "";
  assert.match(summary, /No prior history/u);
  assert.match(summary, /CURRENT_PREFIX_CANARY/u);
  assert.doesNotMatch(summary, /OLD_GOAL_CANARY/u);
});

test("overflow retries once per recovery streak and resets after success", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    fauxAssistantMessage(structuredSummary("overflow checkpoint")),
    fauxAssistantMessage(structuredSummary("overflow checkpoint after success")),
  ]);
  const session = await memorySession();
  await appendCompressibleHistory(session, model);
  const firstOverflow = assistant(model, {
    stopReason: "error",
    errorMessage: "Request exceeds the context window.",
  });
  await appendPiMessages(session, [firstOverflow]);
  const events: PiCompactionEvent[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    onEvent: (event) => events.push(event),
  });

  const first = await coordinator.check(firstOverflow);
  assert.equal(first.compacted, true);
  assert.equal(first.shouldRetry, true);
  assert.equal(
    first.messages?.some(
      (message) => message.role === "assistant" && message.stopReason === "error",
    ),
    false,
  );
  assert.equal(
    (await session.getBranch()).some(
      (entry) => entry.type === "custom" && entry.customType === AIDEN_PI_TRANSACTION,
    ),
    true,
  );
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) => message.role === "assistant" && message.stopReason === "error",
    ),
    true,
  );

  const recovered = assistant(model, {
    input: 100,
    stopReason: "stop",
    text: "Recovered answer.",
    timestamp: Date.now() + 5,
  });
  await session.appendMessage(recovered);
  assert.equal((await coordinator.check(recovered)).compacted, false);
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) => message.role === "assistant" && message.stopReason === "error",
    ),
    true,
  );

  const secondOverflow = assistant(model, {
    stopReason: "error",
    errorMessage: "Request still exceeds the context window.",
    timestamp: Date.now() + 10,
  });
  await session.appendMessage(secondOverflow);
  const second = await coordinator.check(secondOverflow);
  assert.equal(second.compacted, true);
  assert.equal(second.shouldRetry, true);
  assert.equal(second.failureCode, undefined);
  assert.equal(
    (await session.getEntries()).filter((entry) => entry.type === "compaction").length,
    2,
  );
  assert.equal(events.filter((event) => event.type === "start").length, 2);

  const thirdOverflow = assistant(model, {
    stopReason: "error",
    errorMessage: "Request still exceeds the context window.",
    timestamp: Date.now() + 20,
  });
  await session.appendMessage(thirdOverflow);
  const exhausted = await coordinator.check(thirdOverflow);
  assert.equal(exhausted.compacted, false);
  assert.equal(exhausted.shouldRetry, false);
  assert.equal(exhausted.failureCode, "retry-exhausted");
  assert.match(exhausted.errorMessage ?? "", /after one compact-and-retry/u);
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) =>
        message.role === "assistant" &&
        (message.stopReason === "error" || message.stopReason === "length"),
    ),
    true,
  );
});

test("length-stop with a full input window remains durable but is removed from retry context", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("length checkpoint"))]);
  const session = await memorySession();
  await appendCompressibleHistory(session, model);
  await session.appendMessage(user("current overflow request", Date.now() + 1));
  const overflow = assistant(model, {
    input: 1_000,
    output: 0,
    stopReason: "length",
  });
  await session.appendMessage(overflow);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(overflow);

  assert.equal(result.compacted, true);
  assert.equal(result.shouldRetry, true);
  const retryMessages = result.messages ?? [];
  assert.notEqual(retryMessages[retryMessages.length - 1]?.role, "assistant");
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) => message.role === "assistant" && message.stopReason === "length",
    ),
    true,
  );
});

test("raising the output limit does not compact a prior output-limited turn on Continue", async () => {
  const { faux, models, model: fixtureModel } = compactionFixture();
  const originalModel = { ...fixtureModel, contextWindow: 250_000, maxTokens: 8_192 };
  const session = await memorySession();
  await appendCompressibleHistory(session, originalModel);
  const failed = assistant(originalModel, {
    input: 30_411,
    output: 8_192,
    stopReason: "length",
    text: "Preserved partial response.",
  });
  await session.appendMessage(failed);
  const entriesBefore = await session.getEntries();
  faux.setResponses([fauxAssistantMessage(structuredSummary("unnecessary summary"))]);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: { ...originalModel, maxTokens: 131_072 },
    thinkingLevel: "off",
  });

  const repaired = await coordinator.prepareForPrompt();
  assert.equal(repaired.compacted, false);
  assert.equal(repaired.shouldRetry, false);
  assert.equal(repaired.errorMessage, undefined);
  assert.ok(
    repaired.messages?.some(
      (message) => message.role === "assistant" && message.stopReason === "length",
    ),
  );
  await session.appendMessage(user("Continue"));
  assert.equal((await coordinator.checkContextPressure()).compacted, false);
  assert.equal(faux.state.callCount, 0, "no summary request is needed at low context usage");
  assert.deepEqual((await session.getEntries()).slice(0, entriesBefore.length), entriesBefore);
});

test("an output-limited turn near the context threshold compacts without an overflow retry", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("threshold checkpoint"))]);
  const session = await memorySession();
  await appendCompressibleHistory(session, model);
  const limited = assistant(model, { input: 900, output: 20, stopReason: "length" });
  await session.appendMessage(limited);
  const events: PiCompactionEvent[] = [];
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    onEvent: (event) => events.push(event),
  }).check(limited);

  assert.equal(result.compacted, true);
  assert.equal(result.shouldRetry, false);
  assert.equal(events.find((event) => event.type === "start")?.reason, "threshold");
  assert.equal(faux.state.callCount, 1);
});

test("transient provider failures remain durable but are retried without the failed tail", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession();
  await session.appendMessage(user("keep this request"));
  const firstFailure = assistant(model, {
    stopReason: "error",
    errorMessage: "503 service unavailable",
  });
  await appendPiMessages(session, [firstFailure]);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
  });

  const first = await coordinator.check(firstFailure);
  assert.equal(first.shouldRetry, true);
  assert.equal(first.retryDelayMs, 0);
  assert.equal(first.messages?.[first.messages.length - 1]?.role, "user");
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) => message.role === "assistant" && message.stopReason === "error",
    ),
    true,
  );

  const secondFailure = assistant(model, {
    stopReason: "error",
    errorMessage: "network error: connection reset",
    timestamp: firstFailure.timestamp + 1,
  });
  await appendPiMessages(session, [secondFailure]);
  const second = await coordinator.check(secondFailure, {
    liveMessages: [...(first.messages ?? []), secondFailure],
  });
  assert.equal(second.shouldRetry, false);
  assert.equal(second.failureCode, "retry-exhausted");
  assert.match(second.errorMessage ?? "", /after one automatic retry/iu);
  assert.equal(second.messages?.[second.messages.length - 1]?.role, "user");
  assert.equal(
    (await session.buildContext()).messages.some(
      (message) => message.role === "assistant" && message.stopReason === "error",
    ),
    true,
  );
});

test("provider retry state does not consume overflow recovery", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("overflow after provider retry"))]);
  const session = await memorySession("independent-recovery-state");
  await appendCompressibleHistory(session, model);
  const providerFailure = assistant(model, {
    stopReason: "error",
    errorMessage: "503 service unavailable",
    timestamp: Date.now() + 1,
  });
  await session.appendMessage(providerFailure);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const providerRetry = await coordinator.check(providerFailure);
  assert.equal(providerRetry.shouldRetry, true);

  const overflow = assistant(model, {
    stopReason: "error",
    errorMessage: "Request exceeds the context window.",
    timestamp: providerFailure.timestamp + 1,
  });
  await session.appendMessage(overflow);
  const overflowRetry = await coordinator.check(overflow, {
    liveMessages: [...(providerRetry.messages ?? []), overflow],
  });

  assert.equal(overflowRetry.compacted, true);
  assert.equal(overflowRetry.shouldRetry, true);
  assert.equal(overflowRetry.failureCode, undefined);
});

test("transient provider failures retry five times with growing waits before giving up", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("provider-backoff");
  const request = user("keep trying", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({ session, models, model, thinkingLevel: "off" });
  const retries: Array<[number | undefined, number | undefined, number | undefined]> = [];
  for (let index = 0; index < 6; index += 1) {
    const failure = assistant(model, {
      stopReason: "error",
      errorMessage: "502 Bad Gateway",
      input: 10,
      timestamp: 20 + index,
    });
    const result = await coordinator.check(failure, { liveMessages: [request, failure] });
    if (!result.shouldRetry) {
      assert.equal(result.failureCode, "retry-exhausted");
      assert.match(result.errorMessage ?? "", /after 5 automatic retries/u);
      break;
    }
    retries.push([result.retryDelayMs, result.retryAttempt, result.maxAttempts]);
  }
  assert.deepEqual(retries, [
    [2_000, 2, 6],
    [4_000, 3, 6],
    [8_000, 4, 6],
    [16_000, 5, 6],
    [32_000, 6, 6],
  ]);
});

test("a usage limit the wait gave up on fails once with its reset time instead of retrying", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("usage-limit-give-up");
  const request = user("past the plan window", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({ session, models, model, thinkingLevel: "off" });
  let sends = 0;
  const rejected = (message: string) => () => {
    sends += 1;
    const stream = createAssistantMessageEventStream();
    const error = fauxAssistantMessage("", { stopReason: "error", errorMessage: message });
    error.content = [];
    stream.push({ type: "error", reason: "error", error });
    stream.end();
    return stream;
  };
  const limits = (maxHours: number) => ({
    gate: new UsageLimitGate(),
    owner: { kind: "chat" as const, id: "chat-1" },
    providerLabel: "ChatGPT",
    maxWaitMs: () => usageLimitMaxWaitMs(maxHours),
    random: () => 0,
  });
  const window = "429 You have hit your ChatGPT usage limit (plus plan). Try again in ~420 min.";

  // Seven hours away, past the six-hour longest wait: the wait gives up at once.
  const gaveUp = await (
    await withUsageLimitWait(rejected(window), limits(6))(
      model,
      normalizeContext({ messages: [] }),
      {},
    )
  ).result();
  const checked = await coordinator.check(gaveUp, { liveMessages: [request, gaveUp] });
  assert.equal(checked.shouldRetry, false);
  assert.notEqual(checked.failureCode, "retry-exhausted");
  assert.match(gaveUp.errorMessage ?? "", /Aiden stopped waiting: the limit resets /u);
  assert.equal(sends, 1);

  // With waiting off the same rejection is an ordinary failure, retried as before.
  const plain = await (
    await withUsageLimitWait(rejected(window), limits(0))(
      model,
      normalizeContext({ messages: [] }),
      {},
    )
  ).result();
  const retried = await coordinator.check(plain, { liveMessages: [request, plain] });
  assert.equal(retried.shouldRetry, true);
});

test("a timed-out request is tried three times in all", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("provider-timeout");
  const request = user("slow provider", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({ session, models, model, thinkingLevel: "off" });
  const timeout = (timestamp: number) =>
    assistant(model, {
      stopReason: "error",
      errorMessage: "Request timed out.",
      input: 10,
      timestamp,
    });
  const first = await coordinator.check(timeout(20), { liveMessages: [request, timeout(20)] });
  assert.deepEqual([first.shouldRetry, first.retryAttempt, first.maxAttempts], [true, 2, 3]);
  const second = await coordinator.check(timeout(21), { liveMessages: [request, timeout(21)] });
  assert.deepEqual([second.shouldRetry, second.retryAttempt, second.maxAttempts], [true, 3, 3]);
  const third = await coordinator.check(timeout(22), { liveMessages: [request, timeout(22)] });
  assert.equal(third.shouldRetry, false);
  assert.equal(third.failureCode, "retry-exhausted");
});

test("an answer between failures starts a fresh set of retries", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("provider-progress");
  const request = user("long task", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
  });
  const failure = (timestamp: number) =>
    assistant(model, { stopReason: "error", errorMessage: "fetch failed", input: 10, timestamp });
  const first = await coordinator.check(failure(20), { liveMessages: [request, failure(20)] });
  assert.equal(first.shouldRetry, true);
  // The retried request answered with a tool call, and a later request failed.
  const step = assistant(model, {
    stopReason: "toolUse",
    text: "checking",
    input: 10,
    timestamp: 21,
  });
  const later = await coordinator.check(failure(22), {
    liveMessages: [request, step, failure(22)],
  });
  assert.equal(later.shouldRetry, true);
  assert.equal(later.retryAttempt, 2);
  // With no answer since, the next failure has used up the one retry.
  const again = await coordinator.check(failure(23), {
    liveMessages: [request, step, failure(23)],
  });
  assert.equal(again.shouldRetry, false);
  assert.equal(again.failureCode, "retry-exhausted");

  // Compaction between the retry and the answer shortens the transcript; the
  // answer still counts once the history is rebuilt around it.
  const history = Array.from({ length: 6 }, (_, index) => user(`earlier ${index}`, 10));
  const beforeCompaction = await coordinator.check(failure(30), {
    liveMessages: [...history, request, failure(30)],
  });
  assert.equal(beforeCompaction.shouldRetry, true);
  const summary = user("Summary of the earlier conversation", 10);
  const answered = assistant(model, {
    stopReason: "toolUse",
    text: "found it",
    input: 10,
    timestamp: 31,
  });
  const afterCompaction = await coordinator.check(failure(32), {
    liveMessages: [summary, answered, failure(32)],
  });
  assert.equal(afterCompaction.shouldRetry, true);
  assert.equal(afterCompaction.retryAttempt, 2);
});

test("a new prompt starts with every retry even when the last one was stopped mid-wait", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("provider-new-prompt");
  const request = user("first question", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
  });
  const failure = (timestamp: number) =>
    assistant(model, { stopReason: "error", errorMessage: "fetch failed", input: 10, timestamp });
  assert.equal(
    (await coordinator.check(failure(20), { liveMessages: [request, failure(20)] })).shouldRetry,
    true,
  );
  // Stop during the wait: no answer and no give-up reaches the coordinator.
  coordinator.beginPrompt();
  const next = user("second question", 10);
  const result = await coordinator.check(failure(30), {
    liveMessages: [request, next, failure(30)],
  });
  assert.equal(result.shouldRetry, true);
  assert.equal(result.retryAttempt, 2);
});

test("text kept from a dropped stream is not an answer that starts fresh retries", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession("provider-kept-cut-off");
  const request = user("long answer", 10);
  await session.appendMessage(request);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
  });
  const failure = (timestamp: number) =>
    assistant(model, { stopReason: "error", errorMessage: "terminated", input: 10, timestamp });
  const first = await coordinator.check(failure(20), { liveMessages: [request, failure(20)] });
  assert.equal(first.shouldRetry, true);
  // The dropped stream's text was kept as a cut-off reply, then the continuation failed too.
  const kept = assistant(model, {
    stopReason: "length",
    text: "half of it",
    input: 10,
    timestamp: 21,
  });
  const continued = user("continue", 22);
  const again = await coordinator.check(failure(23), {
    liveMessages: [request, kept, continued, failure(23)],
  });
  assert.equal(again.shouldRetry, false);
  assert.equal(again.failureCode, "retry-exhausted");
});

test("summary failure leaves the append-only history authoritative", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    fauxAssistantMessage("", {
      stopReason: "error",
      errorMessage: "summarizer unavailable",
    }),
  ]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const before = await session.getEntries();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, false);
  assert.equal(result.shouldRetry, false);
  assert.deepEqual(await session.getEntries(), before);
});

test("transient hidden summary failure retries once with upstream request isolation", async () => {
  const { faux, models, model } = compactionFixture();
  const retryEvents: string[] = [];
  const requestOptions: Array<{
    cacheRetention?: unknown;
    sessionId?: unknown;
  }> = [];
  faux.setResponses([
    (_context, options) => {
      requestOptions.push({
        cacheRetention: options?.cacheRetention,
        sessionId: options?.sessionId,
      });
      return fauxAssistantMessage("", {
        stopReason: "error",
        errorMessage: "terminated",
      });
    },
    (_context, options) => {
      requestOptions.push({
        cacheRetention: options?.cacheRetention,
        sessionId: options?.sessionId,
      });
      return fauxAssistantMessage(structuredSummary("retry recovered"));
    },
  ]);
  const session = await memorySession("summary-transient-retry");
  const last = await appendCompressibleHistory(session, model);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    summaryRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
    summaryRetryCallbacks: {
      onRetryScheduled: (attempt, maxAttempts, delayMs, errorMessage) => {
        retryEvents.push(`scheduled:${attempt}:${maxAttempts}:${delayMs}:${errorMessage}`);
      },
      onRetryAttemptStart: () => {
        retryEvents.push("started");
      },
      onRetryFinished: (success, attempt, finalError) => {
        retryEvents.push(`finished:${success}:${attempt}:${finalError ?? ""}`);
      },
    },
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  }).check(last);

  assert.equal(result.compacted, true);
  assert.equal(requestOptions.length, 2);
  assert.deepEqual(
    requestOptions.map((options) => options.cacheRetention),
    ["none", "none"],
  );
  assert.equal(typeof requestOptions[0]?.sessionId, "string");
  assert.equal(requestOptions[1]?.sessionId, requestOptions[0]?.sessionId);
  assert.deepEqual(retryEvents, ["scheduled:1:1:0:terminated", "started", "finished:true:1:"]);
});

test("transient hidden summary retry exhaustion is bounded and non-destructive", async () => {
  const { faux, models, model } = compactionFixture();
  let requests = 0;
  faux.setResponses(
    Array.from({ length: 2 }, () => () => {
      requests += 1;
      return fauxAssistantMessage("", {
        stopReason: "error",
        errorMessage: "stream ended without message_stop",
      });
    }),
  );
  const session = await memorySession("summary-transient-exhaustion");
  const last = await appendCompressibleHistory(session, model);
  const before = await session.getEntries();
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    summaryRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  }).check(last);

  assert.equal(result.compacted, false);
  assert.equal(requests, 2);
  assert.deepEqual(await session.getEntries(), before);
});

test("cancelling transient summary backoff starts no retry request", async () => {
  const { faux, models, model } = compactionFixture();
  const controller = new AbortController();
  let requests = 0;
  faux.setResponses([
    () => {
      requests += 1;
      setTimeout(() => controller.abort(), 0);
      return fauxAssistantMessage("", {
        stopReason: "error",
        errorMessage: "socket connection was closed",
      });
    },
  ]);
  const session = await memorySession("summary-backoff-cancel");
  const last = await appendCompressibleHistory(session, model);
  const before = await session.getEntries();
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    signal: controller.signal,
    summaryRetry: { enabled: true, maxRetries: 1, baseDelayMs: 10_000 },
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  }).check(last);

  assert.equal(result.compacted, false);
  assert.equal(requests, 1);
  assert.deepEqual(await session.getEntries(), before);
});

test("split summary calls receive separate current-upstream request identities", async () => {
  const { faux, models, model } = compactionFixture();
  const sessionIds: unknown[] = [];
  faux.setResponses([
    (_context, options) => {
      sessionIds.push(options?.sessionId);
      assert.equal(options?.cacheRetention, "none");
      return fauxAssistantMessage(structuredSummary("completed history"));
    },
    (_context, options) => {
      sessionIds.push(options?.sessionId);
      assert.equal(options?.cacheRetention, "none");
      return fauxAssistantMessage(splitSummary("active turn"));
    },
  ]);
  const session = await memorySession("split-request-isolation");
  await session.appendMessage(user(`completed ${"x".repeat(600)}`, 10));
  await session.appendMessage(assistant(model, { text: "completed answer", timestamp: 20 }));
  await session.appendMessage(user(`active ${"y".repeat(600)}`, 30));
  const last = assistant(model, {
    input: 950,
    text: `active suffix ${"z".repeat(200)}`,
    timestamp: 40,
  });
  await session.appendMessage(last);

  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 1 },
  }).check(last);

  assert.equal(result.compacted, true);
  assert.equal(sessionIds.length, 2);
  assert.equal(typeof sessionIds[0], "string");
  assert.notEqual(sessionIds[1], sessionIds[0]);
});

test("an empty successful summary follows current upstream checkpoint semantics", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage("")]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, true);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.equal(checkpoint?.type === "compaction" ? checkpoint.summary : undefined, "");
});

test("compaction preserves closed isolated host-failure provenance", async () => {
  for (const [failure, failureCode] of [
    ["inference", "host-inference"],
    ["policy", "host-policy"],
  ] as const) {
    const { faux, models, model } = compactionFixture();
    faux.setResponses([
      fauxAssistantMessage("", {
        stopReason: "error",
        errorMessage: "PRIVATE_COMPACTION_HOST_DETAIL",
      }),
    ]);
    const session = await memorySession(`compaction-host-${failure}`);
    const last = await appendCompressibleHistory(session, model, failure);
    let pendingFailure: "inference" | "policy" | undefined = failure;
    const result = await new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      consumeHostFailure: () => {
        const value = pendingFailure;
        pendingFailure = undefined;
        return value;
      },
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    }).check(last);

    assert.equal(result.failureCode, failureCode);
    assert.doesNotMatch(result.errorMessage ?? "", /PRIVATE_COMPACTION_HOST_DETAIL/u);
    assert.equal(pendingFailure, undefined);
  }
});

test("an ordinary nonempty summary follows current upstream checkpoint semantics", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage("A vague paragraph with no continuity structure.")]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(last);
  assert.equal(result.compacted, true);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.equal(
    checkpoint?.type === "compaction" ? checkpoint.summary : undefined,
    "A vague paragraph with no continuity structure.",
  );
});

test("a length-stopped summary follows current upstream checkpoint semantics", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    fauxAssistantMessage(structuredSummary("truncated"), {
      stopReason: "length",
    }),
  ]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  }).check(last);
  assert.equal(result.compacted, true);
  assert.equal(
    [...(await session.getEntries())].reverse().find((entry) => entry.type === "compaction")?.type,
    "compaction",
  );
});

test("split-turn output follows current upstream checkpoint semantics", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("wrong half"))]);
  const session = await memorySession();
  await session.appendMessage(user(`one turn ${"x".repeat(800)}`, 10));
  const last = assistant(model, {
    input: 950,
    text: "retained suffix",
    timestamp: 20,
  });
  await session.appendMessage(last);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 1 },
  }).check(last);
  assert.equal(result.compacted, true);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.match(checkpoint?.type === "compaction" ? checkpoint.summary : "", /wrong half/u);
});

test("a complete split-turn summary commits both independently valid halves", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(splitSummary("one turn"))]);
  const session = await memorySession();
  await session.appendMessage(user(`one turn ${"x".repeat(800)}`, 10));
  const last = assistant(model, {
    input: 950,
    text: "retained suffix",
    timestamp: 20,
  });
  await session.appendMessage(last);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 1 },
  }).check(last);
  assert.equal(result.compacted, true);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  const summary = checkpoint?.type === "compaction" ? checkpoint.summary : "";
  assert.match(summary, /No prior history/iu);
  assert.match(summary, /Original Request/iu);
});

test("pre-prompt pressure does not compact without valid usage", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses(
    Array.from({ length: 20 }, () => fauxAssistantMessage(structuredSummary("seeded checkpoint"))),
  );
  const session = await memorySession();
  await session.appendMessage(user(`older-seeded-${"x".repeat(4_000)}`, 10));
  await session.appendMessage(
    assistant(model, {
      input: 0,
      output: 0,
      text: "rehydrated",
      timestamp: 20,
    }),
  );
  await session.appendMessage(user(`newer-seeded-${"y".repeat(4_000)}`, 30));
  await session.appendMessage(
    assistant(model, {
      input: 0,
      output: 0,
      text: "also rehydrated",
      timestamp: 40,
    }),
  );
  await session.appendMessage(user("current", 50));
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.checkContextPressure();

  assert.equal(result.compacted, false);
  assert.equal(
    (await session.getEntries()).some((entry) => entry.type === "compaction"),
    false,
  );
});

test("projected pressure keeps the lifecycle reserve decision authoritative", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("projected reserve"))]);
  const session = await memorySession("projected-reserve-authority");
  await appendCompressibleHistory(session, model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.checkContextPressure({
    contextTokens: 1,
    compressibleHistoryMessages: 2,
    shouldCompact: true,
  });

  assert.equal(result.compacted, true);
  const branch = await session.getBranch();
  assert.equal(branch[branch.length - 1]?.type, "compaction");
});

test("pre-prompt pressure ignores usage from before the latest checkpoint", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("initial checkpoint"))]);
  const session = await memorySession("stale-pre-prompt-usage");
  const last = await appendCompressibleHistory(session, model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  assert.equal((await coordinator.check(last)).compacted, true);
  await session.appendMessage(user("new prompt with no newer assistant usage", Date.now() + 1_000));

  const result = await coordinator.checkContextPressure();

  assert.equal(result.compacted, false);
  assert.equal(
    (await session.getEntries()).filter((entry) => entry.type === "compaction").length,
    1,
  );
});

test("retained system updates after the usage anchor count toward pre-prompt and post-turn pressure", async () => {
  const { faux, models, model } = compactionFixture();
  const retainingModel = {
    ...model,
    compat: { ...(model as { compat?: object }).compat, supportsMidConvoSystemMessages: true },
  } as Model<Api>;
  const agentsRevision = (body: string, timestamp: number) =>
    ({
      role: "system",
      content: "",
      sections: { "agents-instructions-test": body },
      timestamp,
    }) as unknown as Parameters<PiSessionPort["appendMessage"]>[0];

  async function pressure(
    pressureModel: Model<Api>,
    zeroUsageTail: boolean,
  ): Promise<{ preCompacted: boolean; postCompacted: boolean }> {
    faux.setResponses(
      Array.from({ length: 4 }, () => fauxAssistantMessage(structuredSummary("retained updates"))),
    );
    const build = async (id: string) => {
      const session = await memorySession(id);
      await session.appendMessage(user(`old ${"x".repeat(1_200)}`, 10));
      // Threshold is 900 (window 1,000, reserve 100); the anchor sits under it.
      await session.appendMessage(
        assistant(pressureModel, { input: 700, output: 0, timestamp: 20 }),
      );
      await session.appendMessage(agentsRevision("A".repeat(1_000), 30));
      let last: AssistantMessage | undefined;
      if (zeroUsageTail) {
        last = assistant(pressureModel, { input: 0, output: 0, timestamp: 40 });
        await session.appendMessage(last);
      }
      await session.appendMessage(agentsRevision("B".repeat(1_000), 50));
      await session.appendMessage(user("current", 60));
      return { session, last };
    };
    const coordinator = (session: PiSessionPort) =>
      new PiCompactionCoordinator({
        session,
        models,
        model: pressureModel,
        thinkingLevel: "off",
        settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
      });
    const pre = await build(`retained-pre-${zeroUsageTail}-${pressureModel === model}`);
    const preCompacted = (await coordinator(pre.session).checkContextPressure()).compacted;
    let postCompacted = preCompacted;
    if (pre.last) {
      const post = await build(`retained-post-${pressureModel === model}`);
      postCompacted = (await coordinator(post.session).check(post.last!)).compacted;
    }
    return { preCompacted, postCompacted };
  }

  // Direct usage from the previous assistant, then two revisions.
  assert.deepEqual(await pressure(model, false), { preCompacted: false, postCompacted: false });
  assert.deepEqual(await pressure(retainingModel, false), {
    preCompacted: true,
    postCompacted: true,
  });
  // A zero-usage response leaves the 700-token anchor stale before both revisions.
  assert.deepEqual(await pressure(model, true), { preCompacted: false, postCompacted: false });
  assert.deepEqual(await pressure(retainingModel, true), {
    preCompacted: true,
    postCompacted: true,
  });
});

test("feasible default compaction settings keep Pi's fixed 16384 token reserve", async () => {
  const { faux, models, model } = compactionFixture();
  const fixedModel = {
    ...model,
    contextWindow: 64_000,
    maxTokens: 4_000,
  } as Model<Api>;
  faux.setResponses([fauxAssistantMessage(structuredSummary("fixed defaults"))]);
  const session = await memorySession("fixed-default-settings");
  await session.appendMessage(user(`old ${"x".repeat(100_000)}`, 10));
  await session.appendMessage(assistant(fixedModel, { input: 12_000, timestamp: 20 }));
  await session.appendMessage(user("current", 30));
  // Above Pi's 47,616-token threshold but below a quarter-window clamp's 48,000.
  const last = assistant(fixedModel, { input: 47_700, timestamp: 40 });
  await session.appendMessage(last);

  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: fixedModel,
    thinkingLevel: "off",
  }).check(last);

  assert.equal(result.compacted, true);
});

test("oversized summarizer input follows current upstream's single request path", async () => {
  const { faux, models, model } = compactionFixture();
  let requests = 0;
  faux.setResponses([
    () => {
      requests += 1;
      return fauxAssistantMessage(structuredSummary("single-upstream-request"));
    },
  ]);
  const session = await memorySession();
  await session.appendMessage(user(`oversized-${"x".repeat(12_000)}`, 10));
  await session.appendMessage(
    assistant(model, { input: 950, text: "older answer", timestamp: 20 }),
  );
  await session.appendMessage(user("latest", 30));
  const last = assistant(model, {
    input: 950,
    text: "latest answer",
    timestamp: 40,
  });
  await session.appendMessage(last);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(last);
  assert.equal(result.compacted, true);
  assert.equal(requests, 1);
  assert.match(JSON.stringify(result.messages), /single-upstream-request/u);
});

test("cancelling summary generation leaves the journal uncompacted", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([
    async (_context, options) => {
      await new Promise<void>((resolve) => {
        if (options?.signal?.aborted) resolve();
        else
          options?.signal?.addEventListener("abort", () => resolve(), {
            once: true,
          });
      });
      return fauxAssistantMessage("", {
        stopReason: "aborted",
        errorMessage: "summary cancelled",
      });
    },
  ]);
  const session = await memorySession();
  const last = await appendCompressibleHistory(session, model);
  const before = await session.getEntries();
  const coordinator: PiCompactionCoordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    onEvent: (event) => {
      if (event.type === "start") coordinator.abort();
    },
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, false);
  assert.equal(result.shouldRetry, false);
  assert.deepEqual(await session.getEntries(), before);
});

test("cancellation racing checkpoint append restores the exact prior branch leaf", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("must not commit"))]);
  const session = await memorySession("checkpoint-append-cancel");
  const last = await appendCompressibleHistory(session, model);
  const priorLeaf = await session.getLeafId();
  const appendCompaction = session.appendCompaction.bind(session);
  session.appendCompaction = async (...args) => {
    const checkpointId = await appendCompaction(...args);
    coordinator.abort();
    return checkpointId;
  };
  const coordinator: PiCompactionCoordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.check(last);

  assert.equal(result.compacted, false);
  assert.equal(await session.getLeafId(), priorLeaf);
  assert.equal(
    (await session.getBranch()).some((entry) => entry.type === "compaction"),
    false,
  );
});

for (const failure of [
  "before-append",
  "after-append",
  "reconstruction",
  "cancelled-reconstruction",
] as const) {
  test(`failed checkpoint publication restores durable context: ${failure}`, async (t) => {
    const root = await temporaryDirectory(t, "aiden-checkpoint-rollback-");
    const { faux, models, model } = compactionFixture();
    faux.setResponses([fauxAssistantMessage(structuredSummary("must not become active"))]);
    const session = await new PiCompactionSessionStore({ root: async () => root }).openChat(
      "rollback-test",
    );
    await appendCompressibleHistory(session, model);
    const priorLeaf = await session.getLeafId();
    const priorContext = await session.buildContext();
    const appendCompaction = session.appendCompaction.bind(session);
    session.appendCompaction = async (...args) => {
      if (failure === "before-append") throw new Error("private append failure");
      const checkpoint = await appendCompaction(...args);
      if (failure === "after-append") throw new Error("private append acknowledgement failure");
      if (failure === "cancelled-reconstruction") coordinator.abort();
      return checkpoint;
    };
    session.buildContext = async () => {
      throw new Error("private reconstruction failure");
    };
    const events: PiCompactionEvent[] = [];
    const coordinator: PiCompactionCoordinator = new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
      onEvent: (event) => events.push(event),
    });

    const result = await coordinator.compact();

    assert.equal(result.compacted, false);
    assert.equal(result.shouldRetry, false);
    assert.equal(result.failureCode, "session-failed");
    assert.doesNotMatch(JSON.stringify({ result, events }), /private /u);
    assert.equal(await session.getLeafId(), priorLeaf);
    const reopened = await new PiCompactionSessionStore({ root: async () => root }).openChat(
      "rollback-test",
    );
    assert.equal(await reopened.getLeafId(), priorLeaf);
    assert.deepEqual(await reopened.buildContext(), priorContext);
    assert.equal(
      (await reopened.getBranch()).some((entry) => entry.type === "compaction"),
      false,
    );
    assert.equal(
      (await reopened.getEntries()).filter((entry) => entry.type === "compaction").length,
      failure === "before-append" ? 0 : 1,
      "rollback changes the active branch while preserving append-only history",
    );
    const terminal = events.filter((event) => event.type === "end");
    assert.equal(terminal.length, 1);
    assert.equal(terminal[0]?.aborted, failure === "cancelled-reconstruction");
    assert.equal(terminal[0]?.result, undefined);
  });
}

test("failed checkpoint rollback preserves a newer journal leaf", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("checkpoint"))]);
  const session = await memorySession("checkpoint-newer-leaf");
  await appendCompressibleHistory(session, model);
  const appendCompaction = session.appendCompaction.bind(session);
  let newerLeaf: string | undefined;
  session.appendCompaction = async (...args) => {
    const checkpoint = await appendCompaction(...args);
    newerLeaf = await session.appendMessage(user("newer durable evidence"));
    return checkpoint;
  };
  session.buildContext = async () => {
    throw new Error("private reconstruction failure");
  };
  let rollbackCalls = 0;
  session.moveTo = async () => {
    rollbackCalls += 1;
  };
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.compact();

  assert.equal(result.failureCode, "session-failed");
  assert.equal(result.shouldRetry, false);
  assert.equal(rollbackCalls, 0);
  assert.equal(await session.getLeafId(), newerLeaf);
});

test("checkpoint rollback failure remains a closed session failure", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("checkpoint"))]);
  const session = await memorySession("checkpoint-rollback-failure");
  await appendCompressibleHistory(session, model);
  session.buildContext = async () => {
    throw new Error("private reconstruction failure");
  };
  let rollbackCalls = 0;
  session.moveTo = async () => {
    rollbackCalls += 1;
    throw new Error("private rollback failure");
  };
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });

  const result = await coordinator.compact();

  assert.equal(rollbackCalls, 1);
  assert.equal(result.failureCode, "session-failed");
  assert.equal(result.shouldRetry, false);
  assert.doesNotMatch(result.errorMessage ?? "", /private /u);
});

test("chat synchronization is idempotent and markers stay out of context", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const messages: ChatMessage[] = [
    { id: "user-1", role: "user", content: "Hello", createdAt: 10 },
    { id: "assistant-1", role: "assistant", content: "Hi", createdAt: 20 },
  ];

  await syncChatMessagesToPiSession(session, messages, model, false);
  await syncChatMessagesToPiSession(session, messages, model, false);

  const entries = await session.getEntries();
  assert.equal(entries.filter((entry) => entry.type === "message").length, 2);
  assert.equal(
    entries.filter(
      (entry) => entry.type === "custom" && entry.customType === AIDEN_CHAT_MESSAGE_MARKER,
    ).length,
    2,
  );
  assert.equal((await session.buildContext()).messages.length, 2);
});

test("host messages that follow a chat message are journaled right after it, once", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const prompt: ChatMessage = { id: "user-1", role: "user", content: "Hello", createdAt: 10 };
  const reply: ChatMessage = { id: "assistant-1", role: "assistant", content: "Hi", createdAt: 20 };
  const hook = hookContextMessage("[Aiden hook] ticket: OPS-12", 10);
  const following = new Map([["user-1", [hook]]]);

  await syncChatMessagesToPiSession(session, [prompt], model, false, new Map(), following);
  // A retry of the same turn finds the prompt journaled and adds nothing.
  await syncChatMessagesToPiSession(session, [prompt], model, false, new Map(), following);
  await syncChatMessagesToPiSession(session, [prompt, reply], model, false);

  const sent = (await session.buildContext()).messages.map((message) => [
    message.role,
    JSON.stringify(message),
  ]);
  assert.deepEqual(
    sent.map(([role]) => role),
    ["user", "custom", "assistant"],
  );
  assert.match(sent[1]![1]!, /OPS-12/u);
});

test("entries that precede a chat message share its append: before it, once, and never alone", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const prompt: ChatMessage = { id: "user-1", role: "user", content: "Hello", createdAt: 10 };
  const preceding = new Map([["user-1", [{ customType: "test.head", data: { n: 1 } }]]]);
  const heads = async () =>
    (await session.getBranch()).filter(
      (entry) => entry.type === "custom" && entry.customType === "test.head",
    );

  // The marker append fails: the head entry rolls back with the prompt.
  const appendCustom = session.appendCustomEntry.bind(session);
  session.appendCustomEntry = async (customType, data) => {
    if (customType === AIDEN_CHAT_MESSAGE_MARKER) throw new Error("injected marker failure");
    return appendCustom(customType, data);
  };
  await assert.rejects(
    syncChatMessagesToPiSession(session, [prompt], model, false, new Map(), new Map(), preceding),
    /marker failure/u,
  );
  assert.equal((await heads()).length, 0, "no head is left without its prompt");
  session.appendCustomEntry = appendCustom;

  await syncChatMessagesToPiSession(
    session,
    [prompt],
    model,
    false,
    new Map(),
    new Map(),
    preceding,
  );
  // A retry of the held prompt with a different head records neither.
  await syncChatMessagesToPiSession(
    session,
    [prompt],
    model,
    false,
    new Map(),
    new Map(),
    new Map([["user-1", [{ customType: "test.head", data: { n: 2 } }]]]),
  );
  const branch = await session.getBranch();
  const head = branch.findIndex(
    (entry) => entry.type === "custom" && entry.customType === "test.head",
  );
  const message = branch.findIndex((entry) => entry.type === "message");
  assert.deepEqual(
    (await heads()).map((entry) => (entry as { data: unknown }).data),
    [{ n: 1 }],
  );
  assert.ok(head >= 0 && head < message, "the head precedes its prompt");
});

test("chat synchronization keeps historical images model-neutral", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const message: ChatMessage = {
    id: "image-user",
    role: "user",
    content: "Inspect this image",
    createdAt: 10,
    attachments: [
      {
        id: "image-1",
        kind: "image",
        name: "screen.png",
        mimeType: "image/png",
        size: 128,
        data: "private-image-data",
      },
    ],
  };

  await syncChatMessagesToPiSession(session, [message], model, false);
  const context = await session.buildContext();
  assert.equal(JSON.stringify(context.messages).includes("private-image-data"), true);
});

test("chat synchronization rolls back a message when its marker append fails", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const message: ChatMessage = {
    id: "user-atomic",
    role: "user",
    content: "Only once",
    createdAt: 10,
  };
  const appendMarker = session.appendCustomEntry.bind(session);
  let failMarker = true;
  session.appendCustomEntry = async (...args) => {
    if (failMarker) {
      failMarker = false;
      throw new Error("injected marker failure");
    }
    return appendMarker(...args);
  };

  await assert.rejects(
    syncChatMessagesToPiSession(session, [message], model, false),
    /marker failure/u,
  );
  assert.equal((await session.buildContext()).messages.length, 0);
  await syncChatMessagesToPiSession(session, [message], model, false);
  assert.deepEqual(
    (await session.buildContext()).messages.map((entry) => entry.role),
    ["user"],
  );
});

test("Pi message batches roll back partial appends before a safe retry", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const first = user("first", 10);
  const second = assistant(model, { text: "second", timestamp: 20 });
  const appendMessage = session.appendMessage.bind(session);
  let calls = 0;
  session.appendMessage = async (message) => {
    calls += 1;
    if (calls === 2) throw new Error("injected batch failure");
    return appendMessage(message);
  };

  await assert.rejects(appendPiMessages(session, [first, second]), /batch failure/u);
  assert.equal((await session.buildContext()).messages.length, 0);
  session.appendMessage = appendMessage;
  await appendPiMessages(session, [first, second]);
  assert.deepEqual(
    (await session.buildContext()).messages.map((entry) => entry.role),
    ["user", "assistant"],
  );
});

test("visible-turn lease fails closed when its source leaf cannot be read", async () => {
  const session = await memorySession();
  const errors: unknown[] = [];
  session.getLeafId = async () => {
    throw new Error("PRIVATE_LEAF_CANARY");
  };

  const lease = await beginPiVisibleTurnLease(session, (error) => {
    errors.push(error);
  });

  assert.equal(lease.started, false);
  assert.equal(errors.length, 1);
  await assert.rejects(lease.commit("visible-id"), /transaction did not start/u);
  await assert.doesNotReject(lease.rollback());
});

test("visible assistant synchronization reconciles a committed unmarked Pi tail", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  await appendPiMessages(session, [
    assistant(model, { text: "Recovered exactly once", timestamp: 20 }),
  ]);
  await syncChatMessagesToPiSession(
    session,
    [
      {
        id: "assistant-recovered",
        role: "assistant",
        content: "Recovered exactly once",
        createdAt: 21,
      },
    ],
    model,
    false,
  );
  const branch = await session.getBranch();
  assert.equal(branch.filter((entry) => entry.type === "message").length, 1);
  assert.equal(
    branch.filter(
      (entry) => entry.type === "custom" && entry.customType === AIDEN_CHAT_MESSAGE_MARKER,
    ).length,
    1,
  );
});

test("primary generation reconciles a visible assistant after a journal batch failure", async () => {
  const source = await readFile(new URL("./llm-client.ts", import.meta.url), "utf8");
  assert.doesNotMatch(source, /!persisted\.messageId \|\| !piJournalHealthy/u);
  assert.match(
    source,
    /if \(!piJournalHealthy\) \{[\s\S]{0,500}await reconcileVisibleAssistant\(\);/u,
  );
  assert.doesNotMatch(source, /chat:\s*persisted\.chat/u);
  assert.match(source, /settlement:\s*chatTurnSettlementForRenderer\(\s*persisted\.chat/u);
  assert.match(
    source,
    /if \(persisted\.error\) \{[\s\S]{0,300}await turnLease\.rollback\(\);[\s\S]{0,200}await agent\.reconcileDurableEvidenceAfterRollback\(\);/u,
  );
  assert.match(source, /catch \(recoveryError\) \{[\s\S]{0,200}quarantineFailedPiRecovery\(/u);
  assert.match(source, /if \(!turnLease\) \{[\s\S]{0,250}quarantineFailedPiRecovery\(/u);
});

test("Stop's terminal never waits on an unresolved queued-guidance save", async () => {
  const source = await readFile(new URL("./llm-client.ts", import.meta.url), "utf8");
  assert.doesNotMatch(source, /await\s+collectUndeliveredGuidance\(/u);
  assert.doesNotMatch(source, /await\s+agent\.takeUndeliveredQueuedMessages\(/u);
  assert.match(
    source,
    /const taken = agent\.takeUndeliveredQueuedMessages\(\);[\s\S]{0,400}void taken\.late\.then\([\s\S]{0,200}returnLateGuidance\(\s*[^,]+,\s*params\.chatId/u,
  );
  assert.match(source, /owner\.send\("chat:guidance-returned"/u);
});

test("compaction transport awaits exactly one usage record for success, errors and aborts", async () => {
  for (const registered of [false, true])
    for (const reason of ["stop", "error", "aborted"] as const) {
      let releaseAccounting!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseAccounting = resolve;
      });
      let started = 0;
      let finished = 0;
      let dispatched = 0;
      const model = {
        id: "offline",
        provider: "offline",
        api: "openai-completions",
      } as ResolvedModelRuntime["model"];
      const message: AssistantMessage = {
        ...fauxAssistantMessage("synthetic summary"),
        stopReason: reason,
        usage: {
          input: 23,
          output: 7,
          cacheRead: 11,
          cacheWrite: 3,
          totalTokens: 44,
          cost: {
            input: 0.023,
            output: 0.007,
            cacheRead: 0.0011,
            cacheWrite: 0.003,
            total: 0.0341,
          },
        },
      };
      const stream = (): AssistantMessageEventStream => {
        dispatched += 1;
        const result = createAssistantMessageEventStream();
        if (reason === "stop") result.push({ type: "done", reason, message });
        else result.push({ type: "error", reason, error: message });
        result.end(message);
        return result;
      };
      const runtime = {
        model,
        models: { getModel: () => (registered ? model : undefined), streamSimple: stream },
        streams: { streamSimple: stream },
        apiKey: "offline-noncredential",
      } as unknown as ResolvedModelRuntime;
      const accounted = createPiCompactionModels(runtime, async (response) => {
        started += 1;
        assert.equal(response.usage.totalTokens, 44);
        await gate;
        finished += 1;
      });
      const result = accounted.streamSimple(model, { messages: [] });
      let published = false;
      const first = result.result().then((value) => {
        published = true;
        return value;
      });
      const second = result.result();
      await Promise.resolve();
      await Promise.resolve();
      assert.equal(started, 1);
      assert.equal(published, false, "terminal result cannot finish before accounting completes");
      releaseAccounting();
      const messages = await Promise.all([first, second]);
      assert.equal(messages[0], messages[1]);
      assert.equal(messages[0].stopReason, reason);
      assert.equal(dispatched, 1);
      assert.equal(finished, 1);
    }
});

test("a compaction summary sends the same split system blocks as the chat's turn", async (t) => {
  const chatId = "chat-split-head";
  const head = "Stable instructions that every turn of this chat shares.";
  const tail = "Frozen state for this chat.";
  rememberStableHead(chatId, head);
  t.after(() => rememberStableHead(chatId, undefined));
  const model = {
    id: "offline-messages",
    provider: "offline",
    api: "anthropic-messages",
  } as ResolvedModelRuntime["model"];
  for (const registered of [true, false]) {
    const sent: unknown[] = [];
    // The provider's transport: builds one cached system block, then lets the hook replace the payload.
    const transport = (
      _model: Model<Api>,
      context: { systemPrompt?: string; messages: Array<{ role: string; content?: unknown }> },
      options?: { onPayload?: (payload: unknown, model: Model<Api>) => unknown },
    ) => {
      const stream = createAssistantMessageEventStream();
      void (async () => {
        const [first] = context.messages;
        const systemPrompt =
          context.systemPrompt ??
          (first?.role === "system" && typeof first.content === "string" ? first.content : "");
        const payload = {
          system: [{ type: "text", text: systemPrompt, cache_control: { type: "ephemeral" } }],
          messages: [],
        };
        sent.push((await options?.onPayload?.(payload, _model)) ?? payload);
        const message = fauxAssistantMessage("summary");
        stream.push({ type: "done", reason: "stop", message });
        stream.end(message);
      })();
      return stream;
    };
    const runtime = {
      model,
      models: { getModel: () => (registered ? model : undefined), streamSimple: transport },
      streams: { streamSimple: withPromptCacheBreakpoints(transport as never) },
      apiKey: "offline-noncredential",
    } as unknown as ResolvedModelRuntime;
    const context = { systemPrompt: `${head}\n\n${tail}`, messages: [] };
    await runtime.streams
      .streamSimple(model, normalizeContext(context), { sessionId: chatId })
      .result();
    await createPiCompactionModels(runtime).completeSimple(model, context, { sessionId: chatId });
    const [turn, summary] = sent as Array<{
      system: Array<{ text: string; cache_control?: unknown }>;
    }>;
    assert.equal(turn.system.length, 2, "the turn caches its stable head on its own");
    assert.equal(turn.system[0].text, `${head}\n\n`);
    assert.deepEqual(
      summary.system,
      turn.system,
      registered ? "registered model" : "connection-bound model",
    );
  }
});

test("journal synchronization stores the exact enriched skill turn once", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const message: ChatMessage = {
    id: "skill-user",
    role: "user",
    content: "Review this",
    createdAt: 10,
  };
  const enriched = "<skill>Exact private instructions</skill>\n\nReview this";

  await syncChatMessagesToPiSession(
    session,
    [message],
    model,
    false,
    new Map([[message.id, enriched]]),
  );
  await syncChatMessagesToPiSession(session, [message], model, false);

  const context = await session.buildContext();
  assert.equal(context.messages.length, 1);
  assert.equal(context.messages[0]?.role, "user");
  assert.equal(context.messages[0]?.role === "user" ? context.messages[0].content : "", enriched);
});

test("durable journals are private and delete with their chat", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-session-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });

  const session = await store.openChat("chat-privacy-test");
  await session.appendMessage(user("private"));
  const metadata = await session.getMetadata();
  assert.equal((await stat(root)).mode & 0o777, 0o700);
  assert.equal((await stat(path.dirname(metadata.path))).mode & 0o777, 0o700);
  assert.equal((await stat(metadata.path)).mode & 0o777, 0o600);

  await store.deleteChat("chat-privacy-test");
  await assert.rejects(stat(metadata.path), { code: "ENOENT" });
});

test("deleteChat waits for an in-flight quarantine instead of refusing, even when its recovery failed", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-quarantined-delete-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });

  const pending = await store.openChat("chat-quarantined-pending");
  await pending.appendMessage(user("interrupted"));
  const pendingPath = (await pending.getMetadata()).path;
  let settleRecovery!: () => void;
  store.quarantineChatUntilRecovered(
    "chat-quarantined-pending",
    new Promise<void>((resolve) => {
      settleRecovery = resolve;
    }),
  );
  let deleted = false;
  const deletion = store.deleteChat("chat-quarantined-pending").then(() => {
    deleted = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(deleted, false, "deletion waits for the recovery to settle");
  settleRecovery();
  await deletion;
  await assert.rejects(stat(pendingPath), { code: "ENOENT" });
  assert.equal(await store.hasChatHistory("chat-quarantined-pending"), false);

  const failed = await store.openChat("chat-quarantined-failed");
  await failed.appendMessage(user("unrecoverable"));
  const failedPath = (await failed.getMetadata()).path;
  store.quarantineChatUntilRecovered(
    "chat-quarantined-failed",
    Promise.reject(new Error("recovery failed")),
  );
  await store.deleteChat("chat-quarantined-failed");
  await assert.rejects(stat(failedPath), { code: "ENOENT" });
  assert.equal(await store.hasChatHistory("chat-quarantined-failed"), false);
});

test("deleteChat keeps a failed recovery's quarantine until the journal deletion succeeds", async (t) => {
  const temporary = await mkdtemp(path.join(os.tmpdir(), "aiden-pi-quarantined-delete-fail-"));
  t.after(async () => {
    await chmod(path.join(temporary, "sessions"), 0o700).catch(() => undefined);
    await rm(temporary, { recursive: true, force: true });
  });
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  const session = await store.openChat("chat-quarantined-undeletable");
  await session.appendMessage(user("unrecoverable"));
  const journal = (await session.getMetadata()).path;
  store.quarantineChatUntilRecovered(
    "chat-quarantined-undeletable",
    Promise.reject(new Error("recovery failed")),
  );
  const locked = path.dirname(journal);
  await chmod(locked, 0o500);
  await assert.rejects(store.deleteChat("chat-quarantined-undeletable"));
  await chmod(locked, 0o700);
  await stat(journal);
  await assert.rejects(
    store.openChat("chat-quarantined-undeletable"),
    /indeterminate write/u,
    "a failed deletion leaves the indeterminate journal fail-closed",
  );

  await store.deleteChat("chat-quarantined-undeletable");
  await assert.rejects(stat(journal), { code: "ENOENT" });
  assert.equal(await store.hasChatHistory("chat-quarantined-undeletable"), false);
  assert.ok(
    await store.openChat("chat-quarantined-undeletable"),
    "a completed deletion releases the quarantine",
  );
});

test("private history inspection preserves indexed, current, legacy, and quarantined journals without opening sessions", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-history-");
  const store = new PiCompactionSessionStore({
    root: async () => {
      throw new Error("inspection must not initialize the repository");
    },
    readOnlyRoot: async () => root,
  });
  assert.equal(await store.hasChatHistory("empty"), false);
  assert.deepEqual(await readdir(root), []);
  await writeFile(
    path.join(root, "aiden-journal-index.json"),
    JSON.stringify({ version: 1, chats: { indexed: [path.join(root, "old.jsonl.corrupt-1")] } }),
  );
  assert.equal(await store.hasChatHistory("indexed"), true);
  await unlink(path.join(root, "aiden-journal-index.json"));
  for (const [chatId, file, version] of [
    ["current", "current.jsonl", 4],
    ["legacy", "legacy.jsonl", 3],
    ["backup", "legacy.jsonl.v3-backup", 3],
    ["quarantine", "current.jsonl.corrupt-1", 4],
  ] as const) {
    const header = JSON.stringify({
      ...(version === 4 ? { kind: "header" } : { type: "session" }),
      version,
      id: chatId,
      metadata: { kind: "aiden-chat-compaction-v1", chatId },
    });
    await writeFile(path.join(root, file), `${header}\n{"private":"untouched"}\n`);
    assert.equal(await store.hasChatHistory(chatId), true);
    assert.equal(
      await readFile(path.join(root, file), "utf8"),
      `${header}\n{"private":"untouched"}\n`,
    );
  }
  assert.equal(await store.hasChatHistory("unrelated-empty"), false);
  assert.equal((await readdir(root)).length, 4);
  const header = JSON.stringify({
    kind: "header",
    version: 4,
    id: "multibyte-body",
    metadata: { kind: "aiden-chat-compaction-v1", chatId: "multibyte-body" },
  });
  const contents = `${header}\n${"x".repeat(65_536 - Buffer.byteLength(header) - 2)}€`;
  await writeFile(path.join(root, "multibyte.jsonl"), contents);
  assert.equal(
    await store.hasChatHistory("multibyte-body"),
    true,
    "decode only the complete header when the scan ends inside a multibyte body character",
  );
  assert.equal(await store.hasChatHistory("still-unrelated"), false);
  store.quarantineChatUntilRecovered("recovering", new Promise<void>(() => {}));
  assert.equal(await store.hasChatHistory("recovering"), true);
});

test("private history inspection fails closed on corrupt index, malformed journals, and unreadable paths", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-history-corrupt-");
  const store = new PiCompactionSessionStore({ root: async () => root });
  const indexPath = path.join(root, "aiden-journal-index.json");
  for (const contents of [
    "{broken",
    JSON.stringify({ version: 1, chats: { other: "not-an-array" } }),
  ]) {
    await writeFile(indexPath, contents);
    await assert.rejects(store.hasChatHistory("empty"));
    assert.equal(await readFile(indexPath, "utf8"), contents);
  }
  await unlink(indexPath);
  const journal = path.join(root, "unknown.jsonl.corrupt-1");
  await writeFile(journal, "{broken private history");
  await assert.rejects(store.hasChatHistory("empty"));
  assert.equal(await readFile(journal, "utf8"), "{broken private history");
  await unlink(journal);
  await symlink(path.join(root, "missing-private-file"), journal);
  await assert.rejects(store.hasChatHistory("empty"), /symbolic link/u);
  const absentRoot = path.join(root, "absent");
  assert.equal(
    await new PiCompactionSessionStore({ root: async () => absentRoot }).hasChatHistory("empty"),
    false,
  );
  await assert.rejects(stat(absentRoot), { code: "ENOENT" });
});

test("header-only sessions created by old empty-chat reads are empty, but private body entries preserve them", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-header-only-");
  const original = new PiCompactionSessionStore({ root: async () => root });
  const session = await original.openChat("empty-chat-read");
  assert.equal(
    await original.hasChatHistory("empty-chat-read"),
    true,
    "an active session stays protected",
  );
  const inspect = () =>
    new PiCompactionSessionStore({ root: async () => root }).hasChatHistory("empty-chat-read");
  assert.equal(
    await inspect(),
    false,
    "a persisted index plus valid header alone is not private history",
  );
  const metadata = await session.getMetadata();
  await appendFile(metadata.path, " \t\n\r\n");
  assert.equal(await inspect(), false, "trailing JSON whitespace is still empty");
  await session.appendMessage(user("private retained work"));
  assert.equal(await inspect(), true);
  assert.match(await readFile(metadata.path, "utf8"), /private retained work/u);
  await unlink(metadata.path);
  assert.equal(await inspect(), true, "an unresolved indexed path stays protected");
});

test("completed migration of an empty legacy journal is disposable with indexed backup and receipt", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-empty-migration-");
  const chatId = "empty-promoted-chat";
  const promoted = path.join(root, "empty.jsonl");
  const header = {
    type: "session",
    version: 3,
    id: chatId,
    timestamp: "2026-08-31T12:00:00.000Z",
    cwd: root,
    metadata: { kind: "aiden-chat-compaction-v1", chatId },
  };
  await writeFile(promoted, `${JSON.stringify(header)}\n`);
  const migration = await migratePiSessionJournal(promoted, chatId);
  assert.equal(migration.receipt.counts.entries, 0);
  const inspect = () =>
    new PiCompactionSessionStore({ root: async () => root }).hasChatHistory(chatId);
  assert.equal(await inspect(), false, "discovery recognizes actual empty migration scaffolding");
  const index = JSON.stringify({
    version: 1,
    chats: { [chatId]: [promoted, migration.receipt.backupPath, migration.receiptPath] },
  });
  await writeFile(path.join(root, "aiden-journal-index.json"), index);
  assert.equal(
    await inspect(),
    false,
    "indexed migration artifacts alone are not conversation history",
  );
  const originalPromoted = await readFile(promoted, "utf8");
  const originalBackup = await readFile(migration.receipt.backupPath, "utf8");
  const originalReceipt = await readFile(migration.receiptPath, "utf8");
  await appendFile(promoted, '{"private":"preserve additional content"}\n');
  assert.equal(await inspect(), true);
  await writeFile(promoted, originalPromoted);
  await appendFile(migration.receipt.backupPath, '{"private":"preserve backup history"}\n');
  assert.equal(await inspect(), true);
  await writeFile(migration.receipt.backupPath, originalBackup);
  await writeFile(
    migration.receiptPath,
    JSON.stringify({ ...migration.receipt, validation: "failed" }),
  );
  assert.equal(await inspect(), true);
  await writeFile(migration.receiptPath, originalReceipt);
  await unlink(migration.receipt.backupPath);
  assert.equal(await inspect(), true, "incomplete artifact sets remain protected");
  await writeFile(migration.receipt.backupPath, originalBackup);
  await writeFile(migration.receiptPath, "{invalid receipt");
  await assert.rejects(inspect());
  assert.equal(await readFile(promoted, "utf8"), originalPromoted);
});

test("Pi 0.84.4 rollback backups count as history only when they hold conversation", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-084-backup-history-");
  const inspect = (chatId: string) =>
    new PiCompactionSessionStore({ root: async () => root }).hasChatHistory(chatId);
  const oldHeader = (chatId: string) =>
    JSON.stringify({
      kind: "header",
      version: 4,
      id: chatId,
      createdAt: 1,
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId },
    });

  // An owned header-only journal promoted on open leaves a header-only backup.
  const empty = path.join(root, "empty.jsonl");
  await writeFile(empty, `${oldHeader("empty-084")}\n`, { mode: 0o600 });
  await upgradeOldPiV4File(empty);
  assert.equal(await readFile(`${empty}.pi084-backup`, "utf8"), `${oldHeader("empty-084")}\n`);
  assert.equal(
    await inspect("empty-084"),
    false,
    "a header-only backup is not conversation history",
  );

  // A backup with a private body stays protected even when the promoted file is gone.
  const withBody = path.join(root, "body.jsonl");
  const bodySource = `${oldHeader("body-084")}\n${JSON.stringify({
    kind: "entry",
    seq: 1,
    id: "m",
    parentId: null,
    timestamp: 2,
    type: "message",
    message: { role: "user", content: "private", timestamp: 2 },
  })}\n`;
  await writeFile(withBody, bodySource, { mode: 0o600 });
  await upgradeOldPiV4File(withBody);
  await unlink(withBody);
  assert.equal(await inspect("body-084"), true);
  assert.equal(await inspect("unrelated-084"), false);

  // An empty v3 journal migrated to v4 by 0.84.4 and then promoted again
  // keeps only migration scaffolding in both the promoted file and backup.
  const chatId = "empty-migrated-084";
  const promoted = path.join(root, "migrated.jsonl");
  await writeFile(
    promoted,
    `${JSON.stringify({
      type: "session",
      version: 3,
      id: chatId,
      timestamp: "2026-08-31T12:00:00.000Z",
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId },
    })}\n`,
  );
  await migratePiSessionJournal(promoted, chatId);
  const current = (await readFile(promoted, "utf8"))
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  const [header, metadataValue, , started, finished] = current;
  const v4 =
    [
      {
        kind: "header",
        version: 4,
        id: chatId,
        createdAt: header.createdAt,
        cwd: header.cwd,
        metadata: metadataValue.value,
      },
      { kind: "lane", seq: 1, lane: "main", leafId: null },
      started.value,
      finished.value,
    ]
      .map((item) => JSON.stringify(item))
      .join("\n") + "\n";
  await writeFile(promoted, v4);
  await upgradeOldPiV4File(promoted);
  assert.equal(await readFile(`${promoted}.pi084-backup`, "utf8"), v4);
  assert.equal(await inspect(chatId), false, "0.84.4 migration scaffolding is disposable");
  await appendFile(
    `${promoted}.pi084-backup`,
    `${JSON.stringify({ kind: "lane", seq: 4, lane: "main", leafId: null })}\n`,
  );
  assert.equal(await inspect(chatId), true, "any extra backup content is preserved");
});

test("opening a chat promotes its legacy v3 journal before current repository discovery", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-v3-open-");
  const root = path.join(temporary, "sessions");
  const directory = path.join(root, "--legacy--");
  await mkdir(directory, { recursive: true });
  const journalPath = path.join(directory, "legacy-chat.jsonl");
  const fixture = (
    await readFile(path.resolve("main/services/fixtures/pi-legacy/uncompacted.jsonl"), "utf8")
  ).split("\n");
  const header = JSON.parse(fixture[0]!) as Record<string, unknown>;
  header.id = "chat-v3-open";
  header.cwd = root;
  header.metadata = { kind: "aiden-chat-compaction-v1", chatId: "chat-v3-open" };
  fixture[0] = JSON.stringify(header);
  await writeFile(journalPath, fixture.join("\n"), { mode: 0o600 });

  const session = await new PiCompactionSessionStore({ root: async () => root }).openChat(
    "chat-v3-open",
  );
  assert.match(JSON.stringify(await session.buildContext()), /Inspect the image/u);
  assert.equal(JSON.parse((await readFile(journalPath, "utf8")).split("\n")[0]!).v, 4);
  assert.equal((await stat(`${journalPath}.v3-backup`)).mode & 0o777, 0o600);
  assert.equal((await stat(`${journalPath}.migration-v1.json`)).mode & 0o777, 0o600);

  await unlink(`${journalPath}.migration-v1.json`);
  const reopened = await new PiCompactionSessionStore({ root: async () => root }).openChat(
    "chat-v3-open",
  );
  assert.match(JSON.stringify(await reopened.buildContext()), /Inspect the image/u);
  assert.equal((await stat(`${journalPath}.migration-v1.json`)).mode & 0o777, 0o600);
});

test("a corrupt legacy duplicate is quarantined when valid v4 history exists", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-v3-duplicate-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const currentStore = new PiCompactionSessionStore({ root: async () => root });
  const current = await currentStore.openChat("chat-v3-duplicate");
  await current.appendMessage(user("valid current history", 10));

  const legacyDirectory = path.join(root, "--corrupt-legacy--");
  await mkdir(legacyDirectory, { recursive: true });
  const corruptPath = path.join(legacyDirectory, "duplicate.jsonl");
  await writeFile(
    corruptPath,
    [
      JSON.stringify({
        type: "session",
        version: 3,
        id: "chat-v3-duplicate",
        timestamp: "2026-08-31T12:00:00.000Z",
        cwd: root,
        metadata: { kind: "aiden-chat-compaction-v1", chatId: "chat-v3-duplicate" },
      }),
      JSON.stringify({
        type: "message",
        id: "broken",
        parentId: "missing",
        timestamp: "2026-08-31T12:00:01.000Z",
        message: { role: "user", content: "broken", timestamp: 1 },
      }),
      "",
    ].join("\n"),
    { mode: 0o600 },
  );

  const reopened = await new PiCompactionSessionStore({ root: async () => root }).openChat(
    "chat-v3-duplicate",
  );
  assert.match(JSON.stringify(await reopened.buildContext()), /valid current history/u);
  await assert.rejects(stat(corruptPath), { code: "ENOENT" });
});

test("reopen rolls back a transaction interrupted by process death", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-crash-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const firstStore = new PiCompactionSessionStore({ root: async () => root });
  const first = await firstStore.openChat("chat-crash-test");
  await first.appendMessage(user("committed", 10));
  await first.appendCustomEntry(AIDEN_PI_TRANSACTION, {
    transactionId: "interrupted",
    phase: "begin",
  });
  await first.appendMessage(user("partial duplicate", 20));

  const reopened = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-crash-test");
  assert.deepEqual(
    (await reopened.buildContext()).messages.map((message) =>
      message.role === "user" ? message.content : message.role,
    ),
    ["committed"],
  );
});

test("reopen rolls back a Pi batch until visible persistence commits the turn", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-turn-crash-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const first = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-turn-crash");
  await first.appendMessage(user("visible user", 10));
  await beginPiGenerationTurn(first);
  await appendPiMessages(first, [
    assistant(compactionFixture().model, {
      text: "invisible assistant",
      timestamp: 20,
    }),
  ]);
  const reopened = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-turn-crash");
  assert.deepEqual(
    (await reopened.buildContext()).messages.map((message) => message.role),
    ["user"],
  );
});

test("repairing a committed failed turn preserves the outer visible transaction", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-repair-visible-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  const session = await store.openChat("chat-repair-visible");
  const { models, model } = compactionFixture();

  const failedLease = await beginPiVisibleTurnLease(session);
  await appendPiMessages(session, [user("failed request", 10)]);
  const failed = assistant(model, {
    stopReason: "aborted",
    text: "partial",
    timestamp: 20,
  });
  await appendPiMessages(session, [failed]);
  await failedLease.commit("visible-failed-assistant");

  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: false, reserveTokens: 16_384, keepRecentTokens: 20_000 },
  });
  const repaired = await coordinator.prepareForPrompt();
  assert.equal(repaired.errorMessage, undefined);
  assert.deepEqual(
    (await session.buildContext()).messages.map((message) => message.role),
    ["user", "assistant"],
  );
  const openTransactions = new Set<string>();
  for (const entry of await session.getBranch()) {
    if (entry.type !== "custom" || entry.customType !== AIDEN_PI_TRANSACTION) continue;
    const marker = entry.data as { transactionId?: string; phase?: string };
    if (!marker.transactionId) continue;
    if (marker.phase === "begin") openTransactions.add(marker.transactionId);
    if (marker.phase === "commit") openTransactions.delete(marker.transactionId);
  }
  assert.deepEqual([...openTransactions], []);

  const successfulLease = await beginPiVisibleTurnLease(session);
  await appendPiMessages(session, [user("next request", 30)]);
  await appendPiMessages(session, [assistant(model, { text: "next answer", timestamp: 40 })]);
  await successfulLease.commit("visible-next-assistant");

  const reopened = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-repair-visible");
  assert.deepEqual(
    (await reopened.buildContext()).messages.map((message) => message.role),
    ["user", "assistant", "user", "assistant"],
  );
  assert.match(JSON.stringify(await reopened.buildContext()), /next answer/u);
});

test("failed outer-transaction repair restores the original committed leaf", async () => {
  const session = await memorySession("failed-outer-repair");
  const { models, model } = compactionFixture();
  const lease = await beginPiVisibleTurnLease(session);
  await appendPiMessages(session, [user("failed request", 10)]);
  const failed = assistant(model, {
    stopReason: "aborted",
    text: "durable partial",
    timestamp: 20,
  });
  await appendPiMessages(session, [failed]);
  await lease.commit("visible-failed");

  const appendCustomEntry = session.appendCustomEntry.bind(session);
  session.appendCustomEntry = async (customType, data) => {
    if (customType === AIDEN_PI_TRANSACTION && (data as { phase?: unknown })?.phase === "commit") {
      throw new Error("injected enclosing commit repair failure");
    }
    return appendCustomEntry(customType, data);
  };
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: false, reserveTokens: 16_384, keepRecentTokens: 20_000 },
  }).prepareForPrompt();

  assert.equal(result.failureCode, undefined);
  assert.deepEqual(
    (await session.buildContext()).messages.map((message) => message.role),
    ["user", "assistant"],
  );
  const openTransactions = new Set<string>();
  for (const entry of await session.getBranch()) {
    if (entry.type !== "custom" || entry.customType !== AIDEN_PI_TRANSACTION) continue;
    const marker = entry.data as { transactionId?: string; phase?: string };
    if (!marker.transactionId) continue;
    if (marker.phase === "begin") openTransactions.add(marker.transactionId);
    if (marker.phase === "commit") openTransactions.delete(marker.transactionId);
  }
  assert.deepEqual([...openTransactions], []);
});

test("retry exhaustion reconciles a visible partial before persisting its marker", async () => {
  const session = await memorySession("retry-visible-reconcile");
  const { models, model } = compactionFixture();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    providerRetry: { enabled: true, maxRetries: 1, baseDelayMs: 0 },
  });
  coordinator.beginPrompt();
  const lease = await beginPiVisibleTurnLease(session);
  await appendPiMessages(session, [user("retry request", 10)]);

  const first = assistant(model, {
    stopReason: "error",
    errorMessage: "503 first failure",
    text: "first partial",
    timestamp: 20,
  });
  await appendPiMessages(session, [first]);
  assert.equal((await coordinator.check(first)).shouldRetry, true);

  const second = assistant(model, {
    stopReason: "error",
    errorMessage: "503 second failure",
    text: "visible partial",
    timestamp: 30,
  });
  await appendPiMessages(session, [second]);
  const exhausted = await coordinator.check(second);
  assert.equal(exhausted.failureCode, "retry-exhausted");
  assert.deepEqual(
    (await session.buildContext()).messages.map((message) => message.role),
    ["user", "assistant", "assistant"],
  );

  const visible: ChatMessage = {
    id: "visible-retry-exhausted",
    role: "assistant",
    content: "visible partial",
    createdAt: 40,
  };
  await syncChatMessagesToPiSession(session, [visible], model, true);
  await lease.commit(visible.id, { markerAlreadyPersisted: true });
  await syncChatMessagesToPiSession(session, [visible], model, true);

  const context = await session.buildContext();
  assert.deepEqual(
    context.messages.map((message) => message.role),
    ["user", "assistant", "assistant"],
  );
  assert.match(JSON.stringify(context), /visible partial/u);
  assert.equal(context.messages.length, 3);
});

test("journal quarantine blocks reuse until recovery settles", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-quarantine-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  await store.openChat("chat-quarantine");
  let releaseRecovery!: () => void;
  const recovery = new Promise<void>((resolve) => {
    releaseRecovery = resolve;
  });
  store.quarantineChatUntilRecovered("chat-quarantine", recovery);

  await assert.rejects(store.openChat("chat-quarantine"), /indeterminate write/u);
  releaseRecovery();
  await recovery;
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.ok(await store.openChat("chat-quarantine"));

  store.quarantineChatUntilRecovered(
    "chat-quarantine",
    Promise.reject(new Error("recovery failed")),
  );
  await new Promise<void>((resolve) => setImmediate(resolve));
  await assert.rejects(store.openChat("chat-quarantine"), /indeterminate write/u);
});

test("newest corrupt duplicate is quarantined and older valid history reopens", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-fallback-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const repo = new JsonlSessionRepo({
    fileSystem: new NodeExecutionEnv({ cwd: root }),
    sessionsRoot: root,
  });
  const older = await repo.create(
    {
      id: "chat-fallback-test",
      cwd: root,
    },
    TODO_CONTEXT,
  );
  const olderPort = createPiSessionPort(older);
  await older.setValue(
    { namespace: "aiden", key: "session-metadata", kind: "value" },
    { kind: "aiden-chat-compaction-v1", chatId: "chat-fallback-test" },
    TODO_CONTEXT,
  );
  await olderPort.appendMessage(user("older valid", 10));
  await new Promise((resolve) => setTimeout(resolve, 2));
  const olderMetadata = older.metadata;
  const newerPath = path.join(
    path.dirname(olderMetadata.path),
    `9999-12-31T23-59-59-999Z_chat-fallback-test.jsonl`,
  );
  await writeFile(newerPath, `${await readFile(olderMetadata.path, "utf8")}{not-json\n`, {
    mode: 0o600,
  });

  const reopened = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-fallback-test");
  assert.match(JSON.stringify(await reopened.buildContext()), /older valid/u);
});

test("corrupt indexed headers delete with private chat data", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-corrupt-delete-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  const session = await store.openChat("chat-corrupt-delete");
  await session.appendMessage(user("PRIVATE BODY", 10));
  const metadata = await session.getMetadata();
  const lines = (await readFile(metadata.path, "utf8")).split("\n");
  lines[0] = `{broken-header,"chatId":"chat-corrupt-delete"}`;
  await writeFile(metadata.path, lines.join("\n"));

  await store.deleteChat("chat-corrupt-delete");
  await assert.rejects(stat(metadata.path), { code: "ENOENT" });
});

test("deleting one chat never matches another journal's body text", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-delete-owner-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  await store.openChat("chat-a");
  const other = await store.openChat("chat-b");
  await other.appendMessage(user('{"chatId":"chat-a","id":"chat-a"}', 10));
  const otherPath = (await other.getMetadata()).path;
  await store.deleteChat("chat-a");
  assert.equal((await stat(otherPath)).isFile(), true);
});

test("reopen repairs a torn final JSONL line and retains the committed prefix", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-torn-tail-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const first = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-torn-tail");
  await first.appendMessage(user("durable prefix", 10));
  const metadata = await first.getMetadata();
  await appendFile(metadata.path, '{"type":"custom","id":"torn');
  const reopened = await new PiCompactionSessionStore({
    root: async () => root,
  }).openChat("chat-torn-tail");
  assert.match(JSON.stringify(await reopened.buildContext()), /durable prefix/u);
  assert.equal((await readFile(metadata.path, "utf8")).endsWith("\n"), true);
});

test("startup reconciliation removes indexed orphan journals", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-orphan-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  const orphan = await store.openChat("chat-orphan-test");
  const metadata = await orphan.getMetadata();

  await store.reconcileChats(new Set());
  await assert.rejects(stat(metadata.path), { code: "ENOENT" });
});

test("a torn journal index is set aside intact and indexed journals are still deleted", async (t) => {
  const temporary = await temporaryDirectory(t, "aiden-pi-torn-index-");
  const root = path.join(temporary, "sessions");
  await mkdir(root, { recursive: true });
  const store = new PiCompactionSessionStore({ root: async () => root });
  const doomed = await store.openChat("chat-torn-index-a");
  const doomedPath = (await doomed.getMetadata()).path;
  const indexPath = path.join(root, "aiden-journal-index.json");
  const torn = (await readFile(indexPath, "utf8")).slice(0, 12);
  await writeFile(indexPath, torn);

  // A later mutation must not discard the unreadable bytes it replaces.
  await store.openChat("chat-torn-index-b");
  const preserved = (await readdir(root)).filter(
    (name) => name.startsWith(".aiden-journal-index.json.") && name.endsWith(".corrupt"),
  );
  assert.equal(preserved.length, 1);
  assert.equal(await readFile(path.join(root, preserved[0]!), "utf8"), torn);
  assert.equal(typeof JSON.parse(await readFile(indexPath, "utf8")).chats, "object");

  await store.deleteChat("chat-torn-index-a");
  await assert.rejects(stat(doomedPath), { code: "ENOENT" });
});

test(
  "an unreadable journal index fails closed instead of being replaced",
  { skip: process.platform === "win32" || process.getuid?.() === 0 },
  async (t) => {
    const temporary = await mkdtemp(path.join(os.tmpdir(), "aiden-pi-unreadable-index-"));
    t.after(async () => {
      await chmod(path.join(temporary, "sessions", "aiden-journal-index.json"), 0o600).catch(
        () => undefined,
      );
      await rm(temporary, { recursive: true, force: true });
    });
    const root = path.join(temporary, "sessions");
    await mkdir(root, { recursive: true });
    const store = new PiCompactionSessionStore({ root: async () => root });
    await store.openChat("chat-unreadable-a");
    const indexPath = path.join(root, "aiden-journal-index.json");
    const before = await readFile(indexPath, "utf8");
    await chmod(indexPath, 0o000);

    await assert.rejects(store.reconcileChats(new Set()), { code: "EACCES" });
    await assert.rejects(store.openChat("chat-unreadable-b"), { code: "EACCES" });
    await chmod(indexPath, 0o600);
    assert.equal(await readFile(indexPath, "utf8"), before);
  },
);

test("disabled skills project visible history without old expanded inputs, results, or compactions", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const visible: ChatMessage[] = [
    { id: "skill-user", role: "user", content: "Review this code", createdAt: 10 },
    { id: "skill-answer", role: "assistant", content: "The code looks sound", createdAt: 20 },
  ];
  await syncChatMessagesToPiSession(
    session,
    visible,
    model,
    false,
    new Map([["skill-user", "HIDDEN_SKILL_INSTRUCTIONS Review this code"]]),
  );
  await session.appendMessage({
    ...assistant(model),
    content: [{ type: "toolCall", id: "skill-call", name: "skill_review", arguments: {} }],
  });
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "skill-call",
    toolName: "skill_review",
    content: [{ type: "text", text: "HIDDEN_SKILL_RESULT" }],
    isError: false,
    timestamp: 30,
  });
  await session.appendCompaction({
    id: "old-compaction",
    summary: "HIDDEN_SKILL_SUMMARY",
    retainedTail: [],
    tokensBefore: 100,
  });
  const durableBefore = JSON.stringify(await session.getEntries());
  const projected = await projectVisibleHistoryWithoutSkills(session, visible, model);
  for (const view of [
    await projected.buildContext(),
    await projected.getBranch(),
    await projected.getEntries(),
  ]) {
    assert.doesNotMatch(JSON.stringify(view), /HIDDEN_SKILL/u);
    assert.match(JSON.stringify(view), /Review this code/u);
    assert.match(JSON.stringify(view), /The code looks sound/u);
  }
  assert.equal(
    JSON.stringify(await session.getEntries()),
    durableBefore,
    "visible projection never deletes or rewrites durable history",
  );
  const call = {
    ...assistant(model),
    content: [{ type: "toolCall" as const, id: "normal-call", name: "read_file", arguments: {} }],
  };
  await projected.appendMessage(call);
  await projected.appendMessage({
    role: "toolResult",
    toolCallId: "normal-call",
    toolName: "read_file",
    content: [{ type: "text", text: "CURRENT_TOOL_RESULT" }],
    isError: false,
    timestamp: 40,
  });
  const context = JSON.stringify(await projected.buildContext());
  assert.doesNotMatch(context, /HIDDEN_SKILL/u);
  assert.match(context, /normal-call/u);
  assert.match(context, /CURRENT_TOOL_RESULT/u);
  await projected.appendCompaction({
    id: "new-compaction",
    summary: "CLEAN_CURRENT_SUMMARY",
    retainedTail: [],
    tokensBefore: 100,
  });
  assert.match(JSON.stringify(await projected.buildContext()), /CLEAN_CURRENT_SUMMARY/u);
  assert.doesNotMatch(JSON.stringify(await projected.buildContext()), /HIDDEN_SKILL/u);
  assert.match(JSON.stringify(await session.getEntries()), /HIDDEN_SKILL_INSTRUCTIONS/u);
});

test("with skills off, the design canvas notes a turn journaled are in the next turn's context, so unchanged counts add nothing", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const notes = (messages: readonly AgentMessage[]) =>
    messages.flatMap((message) => {
      const sections = (message as { sections?: Record<string, string> }).sections;
      return message.role === "system" && sections && CANVAS_STATUS_SECTION in sections
        ? [sections[CANVAS_STATUS_SECTION]!]
        : [];
    });
  const first: ChatMessage[] = [
    { id: "u1", role: "user", content: "Sketch a pricing page", createdAt: 10 },
  ];
  await syncChatMessagesToPiSession(session, first, model, false);
  const turnOne = await projectVisibleHistoryWithoutSkills(session, first, model);
  const warnings: unknown[] = [];
  const line = "The canvas has 2 frames, 0 open comments.";
  const sentFirst = await withJournaledCanvasStatusNote(
    turnOne,
    (await turnOne.buildContext()).messages,
    line,
    11,
    (error) => warnings.push(error),
  );
  assert.deepEqual(notes(sentFirst), [`Design canvas when this was noted: ${line}`]);
  // The reply, an old skill tool call, and the next request.
  await session.appendMessage({
    ...assistant(model),
    content: [{ type: "toolCall", id: "skill-call", name: "skill_review", arguments: {} }],
  });
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "skill-call",
    toolName: "skill_review",
    content: [{ type: "text", text: "HIDDEN_SKILL_RESULT" }],
    isError: false,
    timestamp: 12,
  });
  // Mid-reply, the report on a page the turn wrote is journaled as it is sent.
  const [inspectNote] = withDesignInspectNote(
    { messages: [] },
    [
      {
        path: "design/pricing.html",
        findings: ["line 4 of design/pricing.html: ReferenceError: x is not defined"],
      },
    ],
    13,
  ).messages;
  await session.appendMessage(inspectNote as AgentMessage);
  const second: ChatMessage[] = [
    ...first,
    { id: "a1", role: "assistant", content: "Here is the layout", createdAt: 20 },
    { id: "u2", role: "user", content: "Tighten it", createdAt: 30 },
  ];
  await syncChatMessagesToPiSession(session, second, model, false);

  const turnTwo = await projectVisibleHistoryWithoutSkills(session, second, model);
  const context = (await turnTwo.buildContext()).messages;
  assert.doesNotMatch(JSON.stringify(context), /HIDDEN_SKILL/u);
  // The note sits where the first turn sent it, so that request's prefix holds.
  assert.deepEqual(context.slice(0, sentFirst.length), sentFirst);
  const inspectNotes = context.filter((message) => {
    const sections = (message as { sections?: Record<string, string> }).sections;
    return message.role === "system" && sections && DESIGN_PAGE_INSPECT_SECTION in sections;
  });
  assert.deepEqual(
    inspectNotes,
    [inspectNote],
    "the page report stays in the history the next turn sends",
  );
  const sentSecond = await withJournaledCanvasStatusNote(turnTwo, context, line, 31, (error) =>
    warnings.push(error),
  );
  assert.equal(sentSecond.length, context.length, "unchanged counts add no note");
  const changed = await withJournaledCanvasStatusNote(
    turnTwo,
    context,
    "The canvas has 3 frames, 0 open comments.",
    32,
    (error) => warnings.push(error),
  );
  assert.equal(notes(changed).length, 2);
  assert.equal(warnings.length, 0);
});

test("with skills off, the on-demand tools a turn declared are still recorded for the next turn, and a newer record wins", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  const first: ChatMessage[] = [
    { id: "u1", role: "user", content: "/visualize the funnel", createdAt: 10 },
  ];
  await syncChatMessagesToPiSession(session, first, model, false);
  const turnOne = await projectVisibleHistoryWithoutSkills(session, first, model);
  assert.deepEqual(
    onDemandDeclaredOfBranch(await turnOne.getBranch()),
    [],
    "a chat with no record carries none",
  );
  // A /visualize turn preloads render_artifact and never calls it; the run records what it declared.
  await turnOne.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, {
    names: ["render_ui", "render_artifact"],
  });
  await session.appendMessage({
    ...assistant(model),
    content: [{ type: "toolCall", id: "skill-call", name: "skill_review", arguments: {} }],
  });
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "skill-call",
    toolName: "skill_review",
    content: [{ type: "text", text: "HIDDEN_SKILL_RESULT" }],
    isError: false,
    timestamp: 12,
  });
  const second: ChatMessage[] = [
    ...first,
    { id: "a1", role: "assistant", content: "Here is the funnel", createdAt: 20 },
    { id: "u2", role: "user", content: "Thanks", createdAt: 30 },
  ];
  await syncChatMessagesToPiSession(session, second, model, false);

  const turnTwo = await projectVisibleHistoryWithoutSkills(session, second, model);
  assert.deepEqual(
    onDemandDeclaredOfBranch(await turnTwo.getBranch()),
    ["render_ui", "render_artifact"],
    "the next turn reads the list the last one declared, so it keeps declaring render_artifact in its place",
  );
  const context = JSON.stringify(await turnTwo.buildContext());
  assert.doesNotMatch(
    context,
    /HIDDEN_SKILL|render_artifact/u,
    "the record is never model context, and skill-era entries stay hidden",
  );

  // A turn that declares a different list journals a new record, and the turn after reads that one.
  await turnTwo.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, { names: ["render_ui"] });
  assert.deepEqual(onDemandDeclaredOfBranch(await turnTwo.getBranch()), ["render_ui"]);
  const turnThree = await projectVisibleHistoryWithoutSkills(session, second, model);
  assert.deepEqual(onDemandDeclaredOfBranch(await turnThree.getBranch()), ["render_ui"]);
});

test("aiden.on-demand-declared.v1 written inside a committed turn lease survives a later turn rollback", async () => {
  const { model } = compactionFixture();
  const session = await memorySession();
  await syncChatMessagesToPiSession(
    session,
    [{ id: "u1", role: "user", content: "Load render_artifact", createdAt: 10 }],
    model,
    false,
  );

  // Turn 1 writes its on-demand tool record inside its visible-turn lease before commit.
  const turnOneLease = await beginPiVisibleTurnLease(session);
  assert.equal(turnOneLease.started, true);
  await session.appendMessage({
    ...assistant(model),
    content: [{ type: "text", text: "Loaded render_artifact." }],
  });
  await session.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, {
    names: ["render_artifact", "preview_visual"],
  });
  await turnOneLease.commit("a1");

  // Turn 2 opens its own lease, loads another tool, then rolls back.
  const turnTwoLease = await beginPiVisibleTurnLease(session);
  assert.equal(turnTwoLease.started, true);
  await session.appendCustomEntry(ON_DEMAND_DECLARED_ENTRY, {
    names: ["render_artifact", "preview_visual", "make_schedule"],
  });
  await turnTwoLease.rollback();

  // Turn 1's committed declaration survives Turn 2's rollback; Turn 2's uncommitted one is gone.
  assert.deepEqual(onDemandDeclaredOfBranch(await session.getBranch()), [
    "render_artifact",
    "preview_visual",
  ]);
});

test("skill-free visible context compacts and reopens through the real JSONL repository", async (t) => {
  const root = await temporaryDirectory(t, "aiden-skill-free-jsonl-");
  const { model, models, faux } = compactionFixture();
  let compactedVisibleContext = false;
  faux.setResponses([
    (context) => {
      const text = JSON.stringify(context);
      assert.doesNotMatch(text, /HIDDEN_SKILL/u);
      assert.match(text, /Visible user request/u);
      compactedVisibleContext = true;
      return fauxAssistantMessage(structuredSummary("CLEAN_SKILL_FREE_CHECKPOINT"));
    },
  ]);
  const store = new PiCompactionSessionStore({ root: async () => root });
  const session = await store.openChat("skill-free-persistent");
  const messages: ChatMessage[] = [
    {
      id: "visible-one",
      role: "user",
      content: `Visible user request ${"x".repeat(2000)}`,
      createdAt: 10,
    },
    {
      id: "visible-two",
      role: "assistant",
      content: `Visible response ${"y".repeat(1000)}`,
      createdAt: 20,
    },
    { id: "visible-three", role: "user", content: "Continue with the next part", createdAt: 30 },
    { id: "visible-four", role: "assistant", content: "Current answer", createdAt: 40 },
  ];
  await syncChatMessagesToPiSession(
    session,
    messages,
    model,
    false,
    new Map([["visible-one", "HIDDEN_SKILL_EXPANSION"]]),
  );
  const projected = await projectVisibleHistoryWithoutSkills(session, messages, model);
  const coordinator = new PiCompactionCoordinator({
    session: projected,
    model,
    models,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  const result = await coordinator.compact();
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(compactedVisibleContext, true);
  const expected = (await projected.buildContext()).messages;
  const reopened = await new PiCompactionSessionStore({ root: async () => root }).openChat(
    "skill-free-persistent",
  );
  assert.deepEqual((await reopened.buildContext()).messages, expected);
  assert.match(
    JSON.stringify(await reopened.getEntries()),
    /HIDDEN_SKILL_EXPANSION/u,
    "rich history is still durable when the user re-enables skills",
  );
  assert.doesNotMatch(JSON.stringify(await reopened.buildContext()), /HIDDEN_SKILL/u);
});

for (const entryPoint of ["check", "pressure", "prepare"] as const) {
  for (const changedIdentity of ["model", "provider"] as const) {
    test(`model ownership: ${entryPoint} ignores stale ${changedIdentity} usage`, async () => {
      const { models, model } = compactionFixture();
      const session = await memorySession();
      const previous = { ...model, [changedIdentity === "model" ? "id" : "provider"]: "previous" };
      await session.appendMessage(user("short history", 10));
      const last = assistant(previous, { input: 999_999, timestamp: 20 });
      await session.appendMessage(last);
      const coordinator = new PiCompactionCoordinator({
        session,
        models,
        model,
        thinkingLevel: "off",
        settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
      });
      const result =
        entryPoint === "check"
          ? await coordinator.check(last)
          : entryPoint === "pressure"
            ? await coordinator.checkContextPressure()
            : await coordinator.prepareForPrompt();
      assert.equal(result.compacted, false);
      assert.equal(result.shouldRetry, false);
      assert.equal(result.errorMessage, undefined);
      assert.equal(
        (await session.getEntries()).some((entry) => entry.type === "compaction"),
        false,
      );
    });
  }
}

for (const entryPoint of ["check", "pressure"] as const) {
  test(`model ownership: ${entryPoint} measures content after switching to a smaller model`, async () => {
    const { faux, models, model } = compactionFixture();
    faux.setResponses(
      Array.from({ length: 10 }, () => fauxAssistantMessage(structuredSummary("switched model"))),
    );
    const session = await memorySession();
    const previous = { ...model, id: "previous" };
    await session.appendMessage(user("large history " + "x".repeat(8_000), 10));
    await session.appendMessage(assistant(previous, { input: 1, output: 0, timestamp: 20 }));
    await session.appendMessage(user("next", 30));
    const last = assistant(previous, { input: 1, output: 0, timestamp: 40 });
    await session.appendMessage(last);
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    });
    const result =
      entryPoint === "check"
        ? await coordinator.check(last)
        : await coordinator.checkContextPressure();
    assert.equal(result.compacted, true);
    assert.equal(result.shouldRetry, false);
  });
}

for (const entryPoint of ["check", "pressure"] as const) {
  test(`model ownership: ${entryPoint} rejects foreign fallback usage after a zero-usage response`, async () => {
    const { models, model } = compactionFixture();
    const session = await memorySession();
    await session.appendMessage(user("old", 10));
    await session.appendMessage(
      assistant({ ...model, provider: "previous-provider" }, { input: 999_999, timestamp: 20 }),
    );
    await session.appendMessage(user("new", 30));
    const last = assistant(model, { input: 0, output: 0, timestamp: 40 });
    await session.appendMessage(last);
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    });
    const result =
      entryPoint === "check"
        ? await coordinator.check(last)
        : await coordinator.checkContextPressure();
    assert.equal(result.compacted, false);
    assert.equal(result.errorMessage, undefined);
  });

  test(`model ownership: ${entryPoint} remeasures a reopened checkpoint for the new model`, async (t) => {
    const directory = await temporaryDirectory(t, "aiden-model-switch-");
    const { faux, models, model } = compactionFixture();
    faux.setResponses(
      Array.from({ length: 10 }, () =>
        fauxAssistantMessage(structuredSummary("new model checkpoint")),
      ),
    );
    const initial = await new PiCompactionSessionStore({ root: async () => directory }).openChat(
      "switch",
    );
    const last = assistant({ ...model, id: "previous" }, { input: 1, output: 0, timestamp: 20 });
    await initial.appendCompaction({
      id: "prior-checkpoint",
      summary: "old summary",
      tokensBefore: 10,
      retainedTail: [user("retained " + "x".repeat(8_000), 10), last],
    });
    await initial.appendMessage(user("new turn", 30));
    const session = await new PiCompactionSessionStore({ root: async () => directory }).openChat(
      "switch",
    );
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model,
      thinkingLevel: "off",
      settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    });
    const result =
      entryPoint === "check"
        ? await coordinator.check(last)
        : await coordinator.checkContextPressure();
    assert.equal(result.compacted, true);
    assert.equal(result.shouldRetry, false);
  });
}

test("foreign response labels preserve transient retry and success resets its allowance", async () => {
  const { models, model } = compactionFixture();
  const session = await memorySession();
  await session.appendMessage(user("work", 10));
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  const foreign = { ...model, id: "provider-response-alias" };
  const failed = assistant(foreign, {
    stopReason: "error",
    errorMessage: "503 Service Unavailable",
    input: 0,
    output: 0,
  });
  for (let retry = 1; retry <= 5; retry += 1) {
    assert.equal((await coordinator.check(failed)).shouldRetry, true);
  }
  assert.equal((await coordinator.check(failed)).failureCode, "retry-exhausted");
  assert.equal((await coordinator.check(failed)).shouldRetry, true);
  assert.equal((await coordinator.check(assistant(foreign, { input: 10 }))).compacted, false);
  assert.equal((await coordinator.check(failed)).shouldRetry, true);
});

for (const contextWindow of [8_192, 16_384, 16_385, 20_000, 32_000]) {
  test(`default LLM budgets do not compact short history in a ${contextWindow}-token model`, async () => {
    const { faux, models, model } = compactionFixture();
    const smallModel = { ...model, contextWindow };
    let summaryRequests = 0;
    faux.setResponses(
      Array.from({ length: 10 }, () => () => {
        summaryRequests += 1;
        return fauxAssistantMessage(structuredSummary("unnecessary summary"));
      }),
    );
    const session = await memorySession();
    await session.appendMessage(user("short request", 10));
    const last = assistant(smallModel, {
      input: Math.floor(contextWindow / 2),
      output: 20,
      timestamp: 20,
    });
    await session.appendMessage(last);
    const result = await new PiCompactionCoordinator({
      session,
      models,
      model: smallModel,
      thinkingLevel: "off",
    }).check(last);
    assert.equal(result.errorMessage, undefined);
    assert.equal(result.compacted, false);
    assert.equal(summaryRequests, 0);
    assert.equal(
      (await session.getEntries()).filter((entry) => entry.type === "compaction").length,
      0,
    );
  });
}

for (const mode of ["manual", "automatic"] as const) {
  test(`${mode} small-model compaction reduces retained content and survives restart`, async (t) => {
    const directory = await temporaryDirectory(t, "aiden-small-budget-");
    const { faux, models, model } = compactionFixture();
    const smallModel = { ...model, contextWindow: 8_192 };
    faux.setResponses(
      Array.from({ length: 10 }, () => fauxAssistantMessage(structuredSummary("small model"))),
    );
    const store = new PiCompactionSessionStore({ root: async () => directory });
    const session = await store.openChat("small-budget");
    await session.appendMessage(user("OLD_PAYLOAD " + "x".repeat(8_000), 10));
    await session.appendMessage(assistant(smallModel, { input: 2_000, timestamp: 15 }));
    await session.appendMessage(user("middle context " + "y".repeat(16_000), 20));
    await session.appendMessage(assistant(smallModel, { input: 6_000, timestamp: 25 }));
    await session.appendMessage(user("recent request", 30));
    const last = assistant(smallModel, { input: 7_000, timestamp: 40 });
    await session.appendMessage(last);
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model: smallModel,
      thinkingLevel: "off",
    });
    const result = mode === "manual" ? await coordinator.compact() : await coordinator.check(last);
    assert.equal(result.errorMessage, undefined);
    assert.equal(result.compacted, true);
    assert.equal(result.shouldRetry, false);
    const reopened = await new PiCompactionSessionStore({ root: async () => directory }).openChat(
      "small-budget",
    );
    const messages = (await reopened.buildContext()).messages;
    assert.equal(JSON.stringify(messages).includes("OLD_PAYLOAD"), false);
    assert.equal(JSON.stringify(messages).includes("recent request"), true);
    await reopened.appendMessage(user("next request", Date.now() + 1_000));
    const next = assistant(smallModel, { input: 300, timestamp: Date.now() + 2_000 });
    await reopened.appendMessage(next);
    const afterRestart = await new PiCompactionCoordinator({
      session: reopened,
      models,
      model: smallModel,
      thinkingLevel: "off",
    }).check(next);
    assert.equal(afterRestart.compacted, false);
    assert.equal(
      (await reopened.getEntries()).filter((entry) => entry.type === "compaction").length,
      1,
    );
  });
}

for (const contextWindow of [1, 7]) {
  test(`an enabled ${contextWindow}-token model fails before creating a zero-output summary`, async () => {
    const { models, model } = compactionFixture();
    const session = await memorySession();
    assert.throws(
      () =>
        new PiCompactionCoordinator({
          session,
          models,
          model: { ...model, contextWindow },
          thinkingLevel: "off",
        }),
      /insufficient output reserve for compaction/u,
    );
    assert.equal(
      (await session.getEntries()).some((entry) => entry.type === "compaction"),
      false,
    );
    const disabled = new PiCompactionCoordinator({
      session,
      models,
      model: { ...model, contextWindow },
      thinkingLevel: "off",
      settings: { enabled: false, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    });
    assert.equal((await disabled.check(assistant(model))).compacted, false);
  });
}

test("budgets that exactly fit the window keep the upstream threshold", async () => {
  const { faux, models, model } = compactionFixture();
  const exactModel = { ...model, contextWindow: 36_384 };
  faux.setResponses([fauxAssistantMessage(structuredSummary("exact budgets"))]);
  const session = await memorySession();
  await session.appendMessage(user("older history", 10));
  const last = assistant(exactModel, { input: 20_000, output: 1, timestamp: 20 });
  await session.appendMessage(last);
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: exactModel,
    thinkingLevel: "off",
  }).check(last);
  assert.equal(result.compacted, true);
});

for (const reserveTokens of [0, 1]) {
  test(`explicit enabled reserve ${reserveTokens} cannot send a zero-output summary`, async () => {
    const { models, model } = compactionFixture();
    const session = await memorySession();
    const settings = { enabled: true, reserveTokens, keepRecentTokens: 1 };
    assert.throws(
      () =>
        new PiCompactionCoordinator({
          session,
          models,
          model: { ...model, contextWindow: 8_192 },
          thinkingLevel: "off",
          settings,
        }),
      /insufficient output reserve for compaction/u,
    );
    const disabled = new PiCompactionCoordinator({
      session,
      models,
      model: { ...model, contextWindow: 8_192 },
      thinkingLevel: "off",
      settings: { ...settings, enabled: false },
    });
    assert.equal((await disabled.check(assistant(model))).compacted, false);
    assert.equal(
      (await session.getEntries()).some((entry) => entry.type === "compaction"),
      false,
    );
  });
}

for (const mode of ["manual", "automatic"] as const) {
  test(`${mode} long-history small-model summary recovers through bounded local preparation`, async () => {
    const { faux, models, model } = compactionFixture();
    const smallModel = { ...model, contextWindow: 8_192 };
    let providerRequests = 0;
    faux.setResponses([
      (context) => {
        providerRequests += 1;
        assert.ok(
          JSON.stringify(context).length < 20_000,
          "the provider receives the reduced summary, not the full history",
        );
        return fauxAssistantMessage(structuredSummary("bounded-recovery"));
      },
    ]);
    const session = await memorySession();
    for (let turn = 0; turn < 10; turn += 1) {
      await session.appendMessage(user("old context " + "x".repeat(8_000), turn * 2));
      await session.appendMessage(assistant(smallModel, { input: 7_000, timestamp: turn * 2 + 1 }));
    }
    await session.appendMessage(user("recent request", 30));
    const last = assistant(smallModel, { input: 7_000, timestamp: 31 });
    await session.appendMessage(last);
    const entriesBefore = await session.getEntries();
    const coordinator = new PiCompactionCoordinator({
      session,
      models,
      model: smallModel,
      thinkingLevel: "off",
    });
    const result = mode === "manual" ? await coordinator.compact() : await coordinator.check(last);
    assert.equal(result.compacted, true, result.errorMessage);
    assert.equal(result.shouldRetry, false);
    assert.equal(providerRequests, 1);
    assert.deepEqual((await session.getEntries()).slice(0, entriesBefore.length), entriesBefore);
    assert.equal(
      (await session.getEntries()).filter((entry) => entry.type === "compaction").length,
      1,
    );
    assert.match(JSON.stringify(result.messages), /bounded-recovery/u);
  });
}

test("summary preflight includes output reserve and fails closed when no channel can shrink", async () => {
  const { faux, models, model } = compactionFixture();
  let providerRequests = 0;
  let retries = 0;
  let localCompiles = 0;
  faux.setResponses([
    () => {
      providerRequests += 1;
      return fauxAssistantMessage(structuredSummary("must not be requested"));
    },
  ]);
  const session = await memorySession();
  await session.appendMessage(user("short old request", 10));
  await session.appendMessage(assistant(model, { timestamp: 20 }));
  const events: PiCompactionEvent[] = [];
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: { ...model, maxTokens: 1_000 },
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 900, keepRecentTokens: 100 },
    compileVcc: async () => {
      localCompiles += 1;
      throw new Error("Local compiler unavailable.");
    },
    onEvent: (event) => events.push(event),
    summaryRetryCallbacks: {
      onRetryScheduled: () => {
        retries += 1;
      },
      onRetryAttemptStart: () => {
        retries += 1;
      },
      onRetryFinished: () => {
        retries += 1;
      },
    },
  }).compact();
  assert.equal(result.failureCode, "compaction-failed");
  // Everything is retained, so there is no history to reduce; the output
  // reserve alone overflows and the local budget rejection is reported.
  assert.match(result.errorMessage ?? "", /summary exceeds/u);
  assert.equal(localCompiles, 0);
  assert.equal(providerRequests, 0);
  assert.equal(retries, 0);
  assert.deepEqual(
    events.map((event) => event.type),
    ["start", "end"],
  );
  assert.equal(
    (await session.getEntries()).some((entry) => entry.type === "compaction"),
    false,
  );
});

test("oversized recovery keeps the journal intact when local reduction fails", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 8_192 };
  let providerRequests = 0;
  faux.setResponses([
    () => {
      providerRequests += 1;
      return fauxAssistantMessage(structuredSummary("must not be requested"));
    },
  ]);
  const session = await memorySession();
  await session.appendMessage(user(`old ${"x".repeat(40_000)}`, 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 11 }));
  await session.appendMessage(user(`latest ${"l".repeat(1_200)}`, 20));
  await session.appendMessage(assistant(smallModel, { timestamp: 21 }));
  const before = await session.getEntries();
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 1_000, keepRecentTokens: 200 },
    compileVcc: async () => {
      throw new Error("Local compiler unavailable.");
    },
  }).compact();
  assert.equal(result.failureCode, "compaction-failed");
  assert.match(result.errorMessage ?? "", /Local compiler unavailable/u);
  assert.equal(providerRequests, 0);
  assert.deepEqual(await session.getEntries(), before);
});

test("summary preflight reduces high-density Unicode before the provider call", async () => {
  const { faux, models, model } = compactionFixture();
  let providerRequests = 0;
  faux.setResponses([
    (context) => {
      providerRequests += 1;
      assert.ok(JSON.stringify(context).length < 20_000);
      return fauxAssistantMessage(structuredSummary("unicode-recovery"));
    },
  ]);
  const session = await memorySession();
  const smallModel = { ...model, contextWindow: 8_192 };
  await session.appendMessage(user("漢".repeat(20_000), 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 20 }));
  await session.appendMessage(user("retained suffix " + "x".repeat(16_000), 30));
  await session.appendMessage(assistant(smallModel, { timestamp: 40 }));
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
  }).compact();
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(providerRequests, 1);
  assert.equal(
    (await session.getEntries()).filter((entry) => entry.type === "compaction").length,
    1,
  );
});

test("switching a long chat from a million-token model to a 272k model compacts before provider I/O", async () => {
  const { faux, models, model } = compactionFixture();
  const currentModel = { ...model, contextWindow: 272_000, maxTokens: 128_000 };
  const oldModel = { ...currentModel, id: "old-million-token-model", contextWindow: 1_000_000 };
  const session = await memorySession();
  for (let turn = 0; turn < 20; turn += 1) {
    await session.appendMessage(user(`Old turn ${turn} ${"x".repeat(55_000)}`, turn * 2));
    await session.appendMessage(assistant(oldModel, { timestamp: turn * 2 + 1 }));
  }
  let providerRequests = 0;
  faux.setResponses([
    (context) => {
      providerRequests += 1;
      assert.ok(
        JSON.stringify(context).length < 30_000,
        "the oversized old history stays out of the new-model request",
      );
      return fauxAssistantMessage(structuredSummary("model-switch-recovered"));
    },
  ]);
  const before = await session.getEntries();
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: currentModel,
    thinkingLevel: "off",
  }).checkContextPressure({
    contextTokens: 260_000,
    compressibleHistoryMessages: 40,
    shouldCompact: true,
  });
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(providerRequests, 1);
  const entries = await session.getEntries();
  assert.deepEqual(entries.slice(0, before.length), before);
  assert.equal(entries.filter((entry) => entry.type === "compaction").length, 1);
  assert.match(JSON.stringify(result.messages), /model-switch-recovered/u);
});

function requestText(context: unknown): string {
  return JSON.stringify(context);
}

/** Deterministic local reducer: shrinks channels carrying the oversized marker only. */
type ReducerCall = {
  texts: string;
  previousSummary?: string;
  isSplitTurn: boolean;
  contextWindow: number;
};

/**
 * Deterministic local reducer. With `fill`, it returns the largest summary the
 * real compiler's acceptance rule allows for the window it was given
 * (`summary + 64 < contextWindow - reserveTokens`).
 */
function channelReducer(seen: ReducerCall[], options: { fill?: boolean } = {}) {
  return async (
    input: Parameters<
      NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
    >[0],
  ) => {
    const texts = JSON.stringify(input.preparation.messagesToSummarize);
    seen.push({
      texts,
      previousSummary: input.preparation.previousSummary,
      isSplitTurn: input.preparation.isSplitTurn,
      contextWindow: input.contextWindow,
    });
    if (!texts.includes("OVERSIZED_HISTORY")) throw new VccError("insufficient_reduction");
    const fillTokens = options.fill
      ? Math.max(0, input.contextWindow - input.preparation.settings.reserveTokens - 64 - 16)
      : 0;
    return {
      summary: `REDUCED_HISTORY_CANARY ${"r".repeat(fillTokens * 4)}`,
      retainedTail: [],
      tokensBefore: input.preparation.tokensBefore,
      details: { engine: "vcc" as const, version: 1 },
    } as unknown as Awaited<
      ReturnType<
        NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
      >
    >;
  };
}

test("oversized recovery keeps the split-turn prefix in its own Pi summary channel", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 8_192 };
  const requests: string[] = [];
  faux.setResponses([
    (context) => {
      requests.push(requestText(context));
      return fauxAssistantMessage(structuredSummary("history-half"));
    },
    (context) => {
      requests.push(requestText(context));
      return fauxAssistantMessage(splitSummary("prefix-half"));
    },
  ]);
  const session = await memorySession("oversized-split-turn");
  await session.appendMessage(user(`OVERSIZED_HISTORY ${"x".repeat(40_000)}`, 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 11 }));
  await session.appendMessage(user("PREFIX_REQUEST_CANARY please continue the work", 20));
  await session.appendMessage(
    assistant(smallModel, { text: `prefix progress ${"p".repeat(1_600)}`, timestamp: 21 }),
  );
  const last = assistant(smallModel, {
    text: `retained suffix ${"s".repeat(2_400)}`,
    timestamp: 22,
  });
  await session.appendMessage(last);
  const seen: ReducerCall[] = [];
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 1_000, keepRecentTokens: 500 },
    compileVcc: channelReducer(seen),
  }).compact();
  assert.equal(result.compacted, true, result.errorMessage);
  // Only the oversized history is reduced; the prefix request fits and stays raw.
  assert.equal(seen.length, 1);
  assert.equal(seen[0]!.isSplitTurn, false);
  assert.equal(seen[0]!.previousSummary, undefined);
  assert.match(seen[0]!.texts, /OVERSIZED_HISTORY/u);
  assert.doesNotMatch(seen[0]!.texts, /PREFIX_REQUEST_CANARY/u);
  assert.equal(requests.length, 2);
  assert.match(requests[0]!, /REDUCED_HISTORY_CANARY/u);
  assert.doesNotMatch(requests[0]!, /PREFIX_REQUEST_CANARY/u);
  assert.match(requests[1]!, /PREFIX of a turn/u);
  assert.match(requests[1]!, /PREFIX_REQUEST_CANARY/u);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  const summary = checkpoint?.type === "compaction" ? checkpoint.summary : "";
  assert.match(summary, /history-half/u);
  assert.match(summary, /Turn Context \(split turn\)/u);
  assert.match(summary, /prefix-half/u);
});

test("oversized recovery merges the prior checkpoint through Pi's previous-summary update", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 8_192 };
  const requests: string[] = [];
  faux.setResponses([
    fauxAssistantMessage(structuredSummary("PRIOR_GOAL_CANARY")),
    (context) => {
      requests.push(requestText(context));
      return fauxAssistantMessage(structuredSummary("updated-after-recovery"));
    },
  ]);
  const session = await memorySession("oversized-previous-summary");
  const settings = { enabled: true, reserveTokens: 1_000, keepRecentTokens: 200 };
  await session.appendMessage(user(`first goal ${"a".repeat(2_000)}`, 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 11 }));
  await session.appendMessage(user("first follow-up", 12));
  await session.appendMessage(assistant(smallModel, { timestamp: 13 }));
  const seen: ReducerCall[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings,
    compileVcc: channelReducer(seen),
  });
  assert.equal((await coordinator.compact()).compacted, true);
  assert.equal(seen.length, 0, "a fitting summary does not enter recovery");
  await session.appendMessage(user(`OVERSIZED_HISTORY ${"x".repeat(40_000)}`, 20));
  await session.appendMessage(assistant(smallModel, { timestamp: 21 }));
  await session.appendMessage(user(`latest request ${"l".repeat(1_200)}`, 22));
  await session.appendMessage(assistant(smallModel, { timestamp: 23 }));
  const result = await coordinator.compact();
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(seen.length, 1);
  assert.equal(
    seen[0]!.previousSummary,
    undefined,
    "the local reducer never re-embeds the prior checkpoint",
  );
  assert.equal(requests.length, 1);
  assert.match(requests[0]!, /REDUCED_HISTORY_CANARY/u);
  assert.match(requests[0]!, /<previous-summary>[\s\S]*PRIOR_GOAL_CANARY/u);
  const compactions = (await session.getEntries()).filter((entry) => entry.type === "compaction");
  assert.equal(compactions.length, 2);
  assert.match(
    compactions[1]?.type === "compaction" ? compactions[1].summary : "",
    /updated-after-recovery/u,
  );
});

test("oversized recovery budgets the reduction against the prior checkpoint and final request reserves", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 8_192 };
  const requests: string[] = [];
  faux.setResponses([
    // A large prior checkpoint that Pi's update request must carry again.
    fauxAssistantMessage(structuredSummary(`PRIOR_GOAL_CANARY ${"g".repeat(14_000)}`)),
    (context) => {
      requests.push(requestText(context));
      return fauxAssistantMessage(structuredSummary("fits-after-budgeted-reduction"));
    },
  ]);
  const session = await memorySession("oversized-budget-boundary");
  const settings = { enabled: true, reserveTokens: 1_000, keepRecentTokens: 200 };
  await session.appendMessage(user(`first goal ${"a".repeat(2_000)}`, 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 11 }));
  await session.appendMessage(user("first follow-up", 12));
  await session.appendMessage(assistant(smallModel, { timestamp: 13 }));
  const seen: ReducerCall[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings,
    compileVcc: channelReducer(seen, { fill: true }),
  });
  assert.equal((await coordinator.compact()).compacted, true);
  await session.appendMessage(user(`OVERSIZED_HISTORY ${"x".repeat(40_000)}`, 20));
  await session.appendMessage(assistant(smallModel, { timestamp: 21 }));
  await session.appendMessage(user(`latest request ${"l".repeat(1_200)}`, 22));
  await session.appendMessage(assistant(smallModel, { timestamp: 23 }));
  const result = await coordinator.compact();
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(seen.length, 1, "the first budgeted reduction already fits");
  // Reserve-only budgeting would allow ~7,100 reduced tokens beside a ~3,500
  // token prior checkpoint, which the final 8,192-token request cannot hold.
  assert.ok(
    seen[0]!.contextWindow - settings.reserveTokens < 4_500,
    `budget ${seen[0]!.contextWindow}`,
  );
  assert.equal(requests.length, 1);
  assert.match(requests[0]!, /<previous-summary>[\s\S]*PRIOR_GOAL_CANARY/u);
  assert.match(requests[0]!, /REDUCED_HISTORY_CANARY/u);
  const compactions = (await session.getEntries()).filter((entry) => entry.type === "compaction");
  assert.equal(compactions.length, 2);
});

test("oversized recovery fails closed as a local-compiler cause when no reduction fits", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 8_192 };
  let providerRequests = 0;
  faux.setResponses([
    () => {
      providerRequests += 1;
      return fauxAssistantMessage(structuredSummary("must not be requested"));
    },
  ]);
  const session = await memorySession("oversized-no-fit");
  await session.appendMessage(user(`OVERSIZED_HISTORY ${"x".repeat(40_000)}`, 10));
  await session.appendMessage(assistant(smallModel, { timestamp: 11 }));
  await session.appendMessage(user(`latest ${"l".repeat(1_200)}`, 20));
  await session.appendMessage(assistant(smallModel, { timestamp: 21 }));
  const before = await session.getEntries();
  let compiles = 0;
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 1_000, keepRecentTokens: 200 },
    // Ignores the window it is given, as a pathological estimate mismatch would.
    compileVcc: async (input) => {
      compiles += 1;
      return {
        summary: "漢".repeat(8_000),
        retainedTail: [],
        tokensBefore: input.preparation.tokensBefore,
        details: { engine: "vcc" as const, version: 1 },
      } as unknown as Awaited<
        ReturnType<
          NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
        >
      >;
    },
  }).compact();
  assert.equal(result.compacted, false);
  assert.match(result.errorMessage ?? "", /could not reduce context enough/iu);
  assert.ok(compiles >= 1 && compiles <= 3, `bounded local retries (${compiles})`);
  assert.equal(providerRequests, 0);
  assert.deepEqual(await session.getEntries(), before);
});

test("compaction failure diagnostics keep the later cause after budget recovery starts", () => {
  const budget = new CompactionSummaryBudgetError(9_000, 800, 410, 8_192);
  const base = { reason: "manual", sessionFailed: false, budgetFailure: budget };
  const local = compactionFailureDiagnosticFields({
    ...base,
    error: new VccError("timeout"),
    recoveryStage: "local-compiler",
  });
  assert.equal(local.compactionFailure, "local-compiler");
  assert.equal(local.localCompilerCause, "timeout");
  assert.equal(local.recoveryStage, "local-compiler");
  assert.equal(local.overBudgetTokens, 2_018);
  const provider = compactionFailureDiagnosticFields({
    ...base,
    error: new CompactionError("summarization_failed", "Summarization failed"),
    recoveryStage: "semantic-summary",
  });
  assert.equal(provider.compactionFailure, "summary-provider");
  assert.equal(provider.recoveryStage, "semantic-summary");
  const again = new CompactionSummaryBudgetError(8_000, 800, 410, 8_192);
  const stillOver = compactionFailureDiagnosticFields({
    ...base,
    error: again,
    recoveryStage: "semantic-summary",
  });
  assert.equal(stillOver.compactionFailure, "summary-budget");
  assert.equal(stillOver.inputTokens, 8_000);
  assert.equal(
    compactionFailureDiagnosticFields({
      ...base,
      error: new Error("hook"),
      hostFailure: "policy",
      recoveryStage: "semantic-summary",
    }).compactionFailure,
    "host-policy",
  );
  assert.equal(
    compactionFailureDiagnosticFields({
      ...base,
      error: new Error("journal"),
      sessionFailed: true,
      recoveryStage: "checkpoint",
    }).compactionFailure,
    "journal",
  );
  assert.equal(
    compactionFailureDiagnosticFields({
      ...base,
      error: new Error("unclassified"),
      recoveryStage: "local-compiler",
    }).compactionFailure,
    "budget-recovery",
  );
  assert.equal(
    compactionFailureDiagnosticFields({
      reason: "manual",
      sessionFailed: false,
      error: new Error("unclassified"),
    }).compactionFailure,
    "other",
  );
});

test("renderer compaction defaults match the pi runtime defaults they describe", () => {
  assert.equal(DEFAULT_COMPACTION_RESERVE_TOKENS, DEFAULT_COMPACTION_SETTINGS.reserveTokens);
  assert.equal(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS, DEFAULT_COMPACTION_SETTINGS.keepRecentTokens);
});

test("proactive LLM compaction skips system-only input without changing manual compaction", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("manual request remains explicit"))]);
  const session = await memorySession("system-only-proactive");
  await session.appendMessage({ role: "system", content: "Required policy", timestamp: 1 });
  await session.appendMessage(user("Keep this current request", 2));
  const before = await session.getEntries();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  const result = await coordinator.checkContextPressure({
    contextTokens: 950,
    compressibleHistoryMessages: 1,
    shouldCompact: true,
  });
  assert.equal(result.compacted, false);
  assert.equal(
    faux.state.callCount,
    0,
    "system instructions are excluded from the serialized summary conversation",
  );
  assert.deepEqual(
    await session.getEntries(),
    before,
    "no checkpoint or journal rewrite for empty conversation",
  );
  const manual = await coordinator.compact();
  assert.equal(manual.compacted, true);
  assert.equal(
    faux.state.callCount,
    1,
    "explicit manual operation preserves its existing semantics",
  );
});

test("proactive empty-input handling leaves a previous checkpoint and its current tail intact", async () => {
  const { faux, models, model } = compactionFixture();
  faux.setResponses([fauxAssistantMessage(structuredSummary("unexpected replacement"))]);
  const session = await memorySession("system-only-prior-checkpoint");
  await session.appendCompaction({
    id: "prior-system-checkpoint",
    summary: "PRIOR_DECISION_73",
    tokensBefore: 900,
    retainedTail: [
      { role: "system", content: "Required policy", timestamp: 1 },
      user("Current request", 2),
    ],
  });
  // A trailing checkpoint alone short-circuits prepareCompaction; exercise an
  // actual subsequent preparation carrying the existing previousSummary.
  await session.appendMessage({ role: "system", content: "Updated required policy", timestamp: 3 });
  const prepared = prepareCompaction(await session.getBranch(), {
    ...DEFAULT_COMPACTION_SETTINGS,
    reserveTokens: 100,
    keepRecentTokens: 100,
  });
  assert.ok(
    prepared.ok && prepared.value,
    "the fixture reaches a real preparation after the checkpoint",
  );
  assert.equal(prepared.value.previousSummary, "PRIOR_DECISION_73");
  const before = await session.getEntries();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
  });
  const result = await coordinator.checkContextPressure({
    contextTokens: 950,
    compressibleHistoryMessages: 1,
    shouldCompact: true,
  });
  assert.equal(result.compacted, false);
  assert.equal(faux.state.callCount, 0);
  assert.deepEqual(await session.getEntries(), before);
  assert.ok(
    (await session.buildContext()).messages.some(
      (message) => message.role === "compactionSummary" && message.summary === "PRIOR_DECISION_73",
    ),
  );
});

test("system-only proactive input retains local VCC compaction behavior", async () => {
  const { faux, models, model } = compactionFixture();
  const session = await memorySession("system-only-vcc");
  const current = user("Current request", 2);
  await session.appendMessage({ role: "system", content: "Required policy", timestamp: 1 });
  await session.appendMessage(current);
  let localCompiles = 0;
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    engine: "vcc",
    settings: { enabled: true, reserveTokens: 100, keepRecentTokens: 100 },
    compileVcc: async (input) => {
      localCompiles += 1;
      return {
        summary: "LOCAL_POLICY_STATE",
        retainedTail: [current],
        tokensBefore: input.preparation.tokensBefore,
        details: { engine: "vcc" as const, version: 1 },
      } as unknown as Awaited<
        ReturnType<
          NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
        >
      >;
    },
  }).checkContextPressure({
    contextTokens: 950,
    compressibleHistoryMessages: 1,
    shouldCompact: true,
  });
  assert.equal(result.compacted, true);
  assert.equal(localCompiles, 1);
  assert.equal(faux.state.callCount, 0);
  assert.ok(
    (await session.buildContext()).messages.some(
      (message) => message.role === "user" && message.content === current.content,
    ),
  );
});

test("proactive LLM compaction still summarizes a genuine active-turn prefix beside system history", async () => {
  const faux = fauxProvider({
    api: "openai-completions",
    provider: "active-prefix-summary",
    models: [{ id: "summary", contextWindow: 16_000, maxTokens: 4_000 }],
  });
  const models = createModels();
  models.setProvider(faux.provider);
  const model = faux.getModel();
  const requests: string[] = [];
  faux.setResponses(
    Array.from({ length: 4 }, () => (context) => {
      requests.push(JSON.stringify(context));
      return fauxAssistantMessage(structuredSummary("preserve active evidence"));
    }),
  );
  const session = await memorySession("system-plus-active-prefix");
  await session.appendMessage({ role: "system", content: "Required policy", timestamp: 1 });
  await session.appendMessage(user("ACTIVE_REQUEST_91", 2));
  for (let index = 0; index < 100; index += 1) {
    const response = assistant(model, {
      input: 0,
      output: 0,
      timestamp: index * 2 + 3,
      stopReason: "toolUse",
    });
    response.content = [
      { type: "toolCall", id: `active-${index}`, name: "read_file", arguments: {} },
    ];
    await session.appendMessage(response);
    await session.appendMessage({
      role: "toolResult",
      toolCallId: `active-${index}`,
      toolName: "read_file",
      isError: false,
      content: [{ type: "text", text: `EVIDENCE_${index}`.padEnd(512, "x") }],
      timestamp: index * 2 + 4,
    });
  }
  const before = await session.getEntries();
  const result = await new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
  }).checkContextPressure({
    contextTokens: 13_000,
    compressibleHistoryMessages: 1,
    shouldCompact: true,
  });
  assert.equal(result.compacted, true);
  assert.equal(
    faux.state.callCount,
    2,
    "mixed channels preserve the existing history and split-prefix summary operations",
  );
  assert.ok(
    requests.some(
      (request) => request.includes("ACTIVE_REQUEST_91") && request.includes("EVIDENCE_0"),
    ),
  );
  assert.deepEqual((await session.getEntries()).slice(0, before.length), before);
  assert.ok(
    result.messages?.some(
      (message) => message.role === "toolResult" && message.toolCallId === "active-99",
    ),
    "latest complete tool evidence remains in retained tail",
  );
});

test("dirCache enables cold restart openChat recovery and tolerates corrupt dirCache metadata", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-dircache-");
  const first = new PiCompactionSessionStore({ root: async () => root });
  for (let i = 0; i < 6; i++) {
    const s = await first.openChat(`cached-chat-${i}`);
    await s.appendMessage({ role: "user", content: `turn-${i}`, timestamp: 100 + i });
  }
  const indexPath = path.join(root, "aiden-journal-index.json");
  const savedIndex = JSON.parse(await readFile(indexPath, "utf8")) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache?: { signature: string; files: Record<string, unknown> };
  };
  assert.equal(savedIndex.version, 1);
  assert.equal(Object.keys(savedIndex.chats).length, 6);
  assert.ok(savedIndex.dirCache);
  assert.equal(Object.keys(savedIndex.dirCache.files).length, 6);

  // Appending to one chat changes only that file; a restarted store reopens both cleanly.
  const second = new PiCompactionSessionStore({ root: async () => root });
  const reopened0 = await second.openChat("cached-chat-0");
  assert.equal((await reopened0.buildContext()).messages.length, 1);

  // A malformed optional dirCache field must fall back cleanly without quarantining valid chats.
  const damaged = { ...savedIndex, dirCache: { signature: 123, files: "invalid" } };
  await writeFile(indexPath, JSON.stringify(damaged));
  const third = new PiCompactionSessionStore({ root: async () => root });
  const reopened3 = await third.openChat("cached-chat-3");
  assert.equal((await reopened3.buildContext()).messages.length, 1);
  const corruptCopies = (await readdir(root)).filter((name) =>
    name.startsWith(".aiden-journal-index.json."),
  );
  assert.equal(corruptCopies.length, 0);

  // A stale validationVersion or ill-typed owner field discards dirCache and re-inspects cleanly.
  const currentIndex = JSON.parse(await readFile(indexPath, "utf8")) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache: { signature: string; validationVersion: number; files: Record<string, unknown> };
  };
  const firstRel = Object.keys(currentIndex.dirCache.files)[0]!;
  for (const dirCache of [
    { ...currentIndex.dirCache, validationVersion: 0 },
    {
      ...currentIndex.dirCache,
      files: {
        ...currentIndex.dirCache.files,
        [firstRel]: { ...(currentIndex.dirCache.files[firstRel] as object), legacyOwnerId: null },
      },
    },
  ]) {
    await writeFile(indexPath, JSON.stringify({ ...currentIndex, dirCache }));
    const recovered = await new PiCompactionSessionStore({ root: async () => root }).openChat(
      "cached-chat-3",
    );
    assert.equal((await recovered.buildContext()).messages.length, 1);
  }
});

test("dirCache invalidates per-file metadata when ctime changes with identical ino/size/mtime or legacy stamp", async (t) => {
  const { stat, utimes } = await import("node:fs/promises");
  const root = await temporaryDirectory(t, "aiden-pi-dircache-ctime-");
  const first = new PiCompactionSessionStore({ root: async () => root });
  const s1 = await first.openChat("chat-aaaa");
  await s1.appendMessage({ role: "user", content: "hello", timestamp: 100 });

  const indexPath = path.join(root, "aiden-journal-index.json");
  const saved = JSON.parse(await readFile(indexPath, "utf8")) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache: {
      signature: string;
      files: Record<string, { stamp: string; ownerId?: string }>;
    };
  };
  const [rel] = Object.keys(saved.dirCache.files);
  assert.ok(rel);
  const abs = path.join(root, rel);

  // Stamp must carry all 6 change-sensitive fields (dev:ino:mode:size:mtimeMs:ctimeMs).
  assert.equal(saved.dirCache.files[rel]!.stamp.split(":").length, 6);

  // Rewrite in-place with equal byte length (changing owner chat-aaaa -> chat-bbbb)
  // and restore exact mtimeMs so only ctimeMs advances.
  const beforeStat = await stat(abs);
  const original = await readFile(abs, "utf8");
  const rewritten = original.replace(/chat-aaaa/gu, "chat-bbbb");
  assert.equal(Buffer.byteLength(rewritten), Buffer.byteLength(original));
  await new Promise((resolve) => setTimeout(resolve, 15));
  await writeFile(abs, rewritten, "utf8");
  await utimes(abs, beforeStat.atime, beforeStat.mtime);

  // A new store reading the persisted index must NOT reuse the stale chat-aaaa metadata.
  const second = new PiCompactionSessionStore({ root: async () => root });
  await second.deleteChat("chat-bbbb");
  await assert.rejects(
    () => stat(abs),
    { code: "ENOENT" },
    "reinspection must discover rewritten owner chat-bbbb despite preserved mtime",
  );

  // Also verify a legacy 3-field stamp forces reinspection rather than matching.
  const third = new PiCompactionSessionStore({ root: async () => root });
  const s2 = await third.openChat("chat-legacy-stamp");
  await s2.appendMessage({ role: "user", content: "hi", timestamp: 200 });
  const idx2 = JSON.parse(await readFile(indexPath, "utf8")) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache: {
      signature: string;
      files: Record<string, { stamp: string; ownerId?: string; currentHeaderOwnerId?: string }>;
    };
  };
  const [rel2] = Object.keys(idx2.dirCache.files);
  assert.ok(rel2);
  const st2 = await stat(path.join(root, rel2));
  idx2.dirCache.signature = "stale-signature";
  idx2.dirCache.files[rel2] = {
    stamp: `${st2.ino}:${st2.size}:${st2.mtimeMs}`,
    ownerId: "wrong-owner",
    currentHeaderOwnerId: "wrong-owner",
  };
  await writeFile(indexPath, JSON.stringify(idx2));
  const fourth = new PiCompactionSessionStore({ root: async () => root });
  const reopened = await fourth.openChat("chat-legacy-stamp");
  assert.equal((await reopened.buildContext()).messages.length, 1);
});

test("staged media recovery learns explicit and fallback image caps and retries without compaction", async () => {
  const session = await memorySession("media-count-recovery");
  const faux = fauxProvider({
    models: [{ id: "vision-model", input: ["text", "image"], contextWindow: 8_000 }],
  });
  const model = faux.getModel();
  const models = createModels();
  models.setProvider(faux.provider);

  for (let index = 0; index < 6; index += 1) {
    await session.appendMessage({
      role: "user",
      content: [
        { type: "text", text: `mockup ${index}` },
        { type: "image", data: `img-${index}`, mimeType: "image/png" },
      ],
      timestamp: 100 + index,
    });
  }
  const failed = assistant(model, {
    stopReason: "error",
    errorMessage: "Request may contain at most 4 images.",
    timestamp: 200,
  });
  await session.appendMessage(failed);

  const mediaLimits = new MediaLimitStore();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    mediaLimits,
    mediaSessionId: "chat-media-1",
  });

  const result = await coordinator.check(failed);
  assert.equal(result.compacted, false, "media recovery must not run full compaction");
  assert.equal(result.shouldRetry, true);
  assert.equal(result.mediaRecovery, true);
  assert.equal(result.retryDelayMs, 0);
  assert.equal(result.messages?.length, 6, "failed assistant tail is removed for retry");
  assert.equal(faux.state.callCount, 0, "summary model is never invoked");

  const route = mediaRouteForModel(model);
  const learned = mediaLimits.limitsFor("chat-media-1", route);
  assert.equal(learned.maxImages, 4);
  assert.equal(learned.keepImages, 3, "25% headroom window between trigger and target");
  assert.equal(
    mediaLimits.limitsFor("chat-other-session", route).maxImages,
    4,
    "explicit count cap is shared by route",
  );

  // Generic image-count error without an explicit number halves the sent count for this session only.
  const genericFailed = assistant(model, {
    stopReason: "error",
    errorMessage: "Too many images in request",
    timestamp: 201,
  });
  const second = await coordinator.check(genericFailed, {
    liveMessages: [...(result.messages ?? []), genericFailed],
  });
  assert.equal(second.compacted, false);
  assert.equal(second.shouldRetry, true);
  assert.equal(second.mediaRecovery, true);
  assert.equal(mediaLimits.limitsFor("chat-media-1", route).maxImages, 2);
  assert.equal(
    mediaLimits.limitsFor("chat-other-session", route).maxImages,
    4,
    "fallback halved cap stays scoped to the session",
  );
});

test("HTTP 413 with inline images halves the route byte budget, restores it when a text-only retry still 413s, and falls back to compaction", async () => {
  const session = await memorySession("media-413-recovery");
  const faux = fauxProvider({
    models: [{ id: "vision-413", input: ["text", "image"], contextWindow: 8_000 }],
  });
  faux.setResponses([fauxAssistantMessage(structuredSummary("413 fallback"))]);
  const model = faux.getModel();
  const models = createModels();
  models.setProvider(faux.provider);

  const blob = "a".repeat(2 * 1024 * 1024);
  for (let index = 0; index < 3; index += 1) {
    await session.appendMessage({
      role: "user",
      content: [
        { type: "text", text: `turn ${index} ${"detail ".repeat(40)}` },
        { type: "image", data: blob, mimeType: "image/png" },
      ],
      timestamp: 100 + index * 2,
    });
    await session.appendMessage(
      assistant(model, {
        text: `reply ${index} ${"context ".repeat(40)}`,
        timestamp: 101 + index * 2,
      }),
    );
  }
  const failed413 = assistant(model, {
    stopReason: "error",
    errorMessage: "Anthropic API error (413): request_too_large",
    timestamp: 200,
  });
  await session.appendMessage(failed413);

  const mediaLimits = new MediaLimitStore();
  const route = mediaRouteForModel(model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    mediaLimits,
    mediaSessionId: "chat-413",
    settings: { keepRecentTokens: 100, reserveTokens: 200 },
  });

  // First 413: 3 x 2 MiB = 6 MiB -> halves byte cap to 3 MiB (keepBytes 2.25 MiB) -> keeps 1 image.
  const first = await coordinator.check(failed413);
  assert.equal(first.compacted, false);
  assert.equal(first.shouldRetry, true);
  assert.equal(first.mediaRecovery, true);
  assert.equal(mediaLimits.limitsFor("chat-413", route).maxBytes, 3 * 1024 * 1024);
  assert.equal(faux.state.callCount, 0);

  // Second 413: 1 x 2 MiB = 2 MiB -> halves byte cap to 1 MiB -> drops remaining image (0 images).
  const secondFailed = assistant(model, {
    stopReason: "error",
    errorMessage: "413 Payload Too Large",
    timestamp: 201,
  });
  const second = await coordinator.check(secondFailed, {
    liveMessages: [...(first.messages ?? []), secondFailed],
  });
  assert.equal(second.compacted, false);
  assert.equal(second.shouldRetry, true);
  assert.equal(second.mediaRecovery, true);
  assert.equal(mediaLimits.limitsFor("chat-413", route).maxBytes, 1024 * 1024);

  // Third 413: 0 inline images remain -> falls back cleanly to full text compaction.
  const thirdFailed = assistant(model, {
    stopReason: "error",
    errorMessage: "413 Payload Too Large",
    timestamp: 202,
  });
  const third = await coordinator.check(thirdFailed, {
    liveMessages: [...(second.messages ?? []), thirdFailed],
  });
  assert.equal(third.compacted, true, "falls back to full compaction once no images remain");
  assert.equal(third.shouldRetry, true);
  assert.equal(faux.state.callCount, 1);

  // A 413 with no images left proves images were not the cause: restore the byte cap.
  const restored = mediaLimits.limitsFor("chat-413", route);
  assert.equal(restored.maxBytes, SCREENSHOT_TRIM_LIMITS.maxBytes);
  assert.notEqual(restored.allowDropAll, true);
});

async function seedV4SessionFile(root: string, chatId: string, createdAt: number): Promise<string> {
  const subdir = path.join(root, "sessions");
  await mkdir(subdir, { recursive: true });
  const filePath = path.join(subdir, `${chatId}.jsonl`);
  const header = JSON.stringify({
    v: 4,
    kind: "header",
    id: chatId,
    storageVersion: 1,
    createdAt,
    cwd: root,
  });
  const metadata = JSON.stringify({
    kind: "value",
    op: "set",
    seq: 1,
    namespace: "aiden",
    key: "session-metadata",
    value: { kind: "aiden-chat-compaction-v1", chatId },
  });
  const lane = JSON.stringify({
    kind: "value",
    op: "set",
    seq: 2,
    namespace: "pi.branch.tip",
    key: "main",
    value: null,
  });
  await writeFile(filePath, `${header}\n${metadata}\n${lane}\n`, { mode: 0o600 });
  return filePath;
}

test("warm deleteChat and reconcileChats open zero unrelated .jsonl files across hundreds of sessions and preserve dirCache for next openChatIfEligible", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-warm-delete-");
  const totalSessions = 200;
  const sessionPaths = new Map<string, string>();
  for (let i = 0; i < totalSessions; i++) {
    const id = `bulk-chat-${String(i).padStart(3, "0")}`;
    sessionPaths.set(id, await seedV4SessionFile(root, id, 1_000 + i));
  }

  // Warm dirIndex and persisted dirCache via a single chat open.
  const store = new PiCompactionSessionStore({ root: async () => root });
  const opened0 = await store.openChatIfEligible("bulk-chat-000");
  assert.ok(opened0.session);

  const openedJsonlPaths: string[] = [];
  const originalOpen = fsPromises.open.bind(fsPromises);
  t.mock.method(fsPromises, "open", (filePath: unknown, ...rest: unknown[]) => {
    const p = String(filePath);
    if (p.includes(".jsonl")) openedJsonlPaths.push(path.resolve(p));
    return (originalOpen as (...args: unknown[]) => Promise<unknown>)(filePath, ...rest);
  });

  // Warm deleteChat must open zero unrelated .jsonl files and keep dirCache persisted.
  await store.deleteChat("bulk-chat-001");
  const deletedOwnPath = path.resolve(sessionPaths.get("bulk-chat-001")!);
  const unrelatedDeleteOpens = openedJsonlPaths.filter(
    (p) => p !== deletedOwnPath && p !== `${deletedOwnPath}.pi084-backup`,
  );
  assert.deepEqual(unrelatedDeleteOpens, []);
  await assert.rejects(() => stat(sessionPaths.get("bulk-chat-001")!), { code: "ENOENT" });

  const indexAfterDelete = JSON.parse(
    await readFile(path.join(root, "aiden-journal-index.json"), "utf8"),
  ) as {
    version: number;
    dirCache?: {
      signature: string;
      files: Record<string, { stamp: string; historyHeaderValid?: boolean }>;
    };
  };
  assert.equal(indexAfterDelete.version, 1);
  assert.ok(indexAfterDelete.dirCache);
  assert.equal(Object.keys(indexAfterDelete.dirCache.files).length, totalSessions - 1);

  // Next openChatIfEligible on the same store must not trigger a cold re-index.
  openedJsonlPaths.length = 0;
  const opened2 = await store.openChatIfEligible("bulk-chat-002");
  assert.ok(opened2.session);
  assert.deepEqual(
    openedJsonlPaths.filter((p) => p !== path.resolve(sessionPaths.get("bulk-chat-002")!)),
    [],
  );

  // Next openChatIfEligible on a restarted store reading persisted dirCache must also skip unrelated files.
  openedJsonlPaths.length = 0;
  const restarted = new PiCompactionSessionStore({ root: async () => root });
  const opened3 = await restarted.openChatIfEligible("bulk-chat-003");
  assert.ok(opened3.session);
  assert.deepEqual(
    openedJsonlPaths.filter((p) => p !== path.resolve(sessionPaths.get("bulk-chat-003")!)),
    [],
  );

  // Sequential deletions via reconcileChats must perform O(1) opens per deleted chat (0 unrelated opens).
  openedJsonlPaths.length = 0;
  const deletedByReconcile = new Set([
    "bulk-chat-004",
    "bulk-chat-005",
    "bulk-chat-006",
    "bulk-chat-007",
    "bulk-chat-008",
  ]);
  const validChatIds = new Set(
    [...sessionPaths.keys()].filter((id) => !deletedByReconcile.has(id)),
  );
  await restarted.reconcileChats(validChatIds);
  const deletedAbsPaths = new Set<string>();
  for (const id of deletedByReconcile) {
    const resolved = path.resolve(sessionPaths.get(id)!);
    deletedAbsPaths.add(resolved);
    deletedAbsPaths.add(`${resolved}.pi084-backup`);
  }
  assert.deepEqual(
    openedJsonlPaths.filter((p) => !deletedAbsPaths.has(p)),
    [],
  );
  for (const id of deletedByReconcile) {
    await assert.rejects(() => stat(sessionPaths.get(id)!), { code: "ENOENT" });
  }
});

test("deleteChat removes legacy v3 journals including invalid UTF-8 headers with a lossy no-follow scan", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-legacy-delete-");
  const sessions = path.join(root, "sessions");
  await mkdir(sessions, { recursive: true });
  await seedV4SessionFile(root, "warm-other-legacy", 4_000);

  const legacyHeader = (id: string) =>
    JSON.stringify({
      type: "session",
      version: 3,
      id,
      timestamp: "2026-08-31T12:00:00.000Z",
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId: id },
    });
  const legacyMessage = JSON.stringify({
    type: "message",
    id: "m1",
    parentId: null,
    timestamp: "2026-08-31T12:00:01.000Z",
    message: { role: "user", content: "legacy private body", timestamp: 1 },
  });
  const validLegacyPath = path.join(sessions, "legacy-valid.jsonl");
  await writeFile(validLegacyPath, `${legacyHeader("legacy-valid")}\n${legacyMessage}\n`, {
    mode: 0o600,
  });

  const corruptLegacyPath = path.join(sessions, "legacy-corrupt.jsonl");
  const corruptHeader = Buffer.concat([
    Buffer.from(
      `{"type":"session","version":3,"id":"legacy-corrupt","timestamp":"2026-08-31T12:00:00.000Z","cwd":"${root}/`,
      "utf8",
    ),
    Buffer.from([0x80]),
    Buffer.from(
      `","metadata":{"kind":"aiden-chat-compaction-v1","chatId":"legacy-corrupt"}}`,
      "utf8",
    ),
  ]);
  await writeFile(
    corruptLegacyPath,
    Buffer.concat([corruptHeader, Buffer.from(`\n${legacyMessage}\n`, "utf8")]),
    { mode: 0o600 },
  );

  // Warm dirCache (strict parsing records the corrupted legacy header as invalid).
  const writer = new PiCompactionSessionStore({ root: async () => root });
  await writer.openChat("warm-other-legacy");

  const openedJsonlPaths: string[] = [];
  const originalOpen = fsPromises.open.bind(fsPromises);
  t.mock.method(fsPromises, "open", (filePath: unknown, ...rest: unknown[]) => {
    const p = String(filePath);
    if (p.includes(".jsonl")) openedJsonlPaths.push(path.resolve(p));
    return (originalOpen as (...args: unknown[]) => Promise<unknown>)(filePath, ...rest);
  });

  const deleter = new PiCompactionSessionStore({ root: async () => root });
  // Before deletion the corrupted strict header fails hasChatHistory closed.
  await assert.rejects(deleter.hasChatHistory("legacy-corrupt"));

  // Invalid UTF-8 in cwd still identifies the legacy owner through the lossy fallback.
  await deleter.deleteChat("legacy-corrupt");
  await assert.rejects(stat(corruptLegacyPath), { code: "ENOENT" });
  assert.deepEqual(
    openedJsonlPaths.filter((p) => p !== path.resolve(corruptLegacyPath)),
    [],
  );
  assert.equal(await deleter.hasChatHistory("legacy-corrupt"), false);

  // A warm valid legacy journal deletes through dirIndex without re-opening it or unrelated files.
  openedJsonlPaths.length = 0;
  await deleter.deleteChat("legacy-valid");
  await assert.rejects(stat(validLegacyPath), { code: "ENOENT" });
  assert.deepEqual(openedJsonlPaths, []);
});

test(
  "deleteChat and reconcileChats tolerate stray symlinks, FIFOs, and unreadable entries while hasChatHistory stays fail-closed",
  { skip: process.platform === "win32" },
  async (t) => {
    const root = await temporaryDirectory(t, "aiden-pi-stray-entries-");
    const deletePath = await seedV4SessionFile(root, "chat-delete-me", 4_100);
    const keepPath = await seedV4SessionFile(root, "chat-keep", 4_101);
    const orphanPath = await seedV4SessionFile(root, "chat-orphan", 4_102);
    const writer = new PiCompactionSessionStore({ root: async () => root });
    await writer.openChat("chat-keep");

    const sessions = path.join(root, "sessions");
    const strayLink = path.join(sessions, "stray-link.jsonl");
    await symlink(path.join(root, "missing-stray-target"), strayLink);
    const strayFifo = path.join(sessions, "stray-fifo.jsonl");
    execFileSync("mkfifo", [strayFifo]);
    const unreadable = path.join(sessions, "stray-unreadable.jsonl");
    await writeFile(unreadable, "{private\n", { mode: 0o600 });
    const canMakeUnreadable = process.platform !== "win32" && process.getuid?.() !== 0;
    if (canMakeUnreadable) await chmod(unreadable, 0o000);
    t.after(async () => {
      if (canMakeUnreadable) await chmod(unreadable, 0o600).catch(() => undefined);
    });

    // hasChatHistory remains fail-closed on the same tree.
    await assert.rejects(
      new PiCompactionSessionStore({ root: async () => root }).hasChatHistory("chat-keep"),
      /symbolic link/u,
    );

    const deleter = new PiCompactionSessionStore({ root: async () => root });
    await deleter.deleteChat("chat-delete-me");
    await assert.rejects(stat(deletePath), { code: "ENOENT" });
    assert.equal((await stat(keepPath)).isFile(), true);
    await assert.rejects(stat(path.join(root, "missing-stray-target")), { code: "ENOENT" });

    const reconciler = new PiCompactionSessionStore({ root: async () => root });
    await reconciler.reconcileChats(new Set(["chat-keep"]));
    await assert.rejects(stat(orphanPath), { code: "ENOENT" });
    assert.equal((await stat(keepPath)).isFile(), true);
    assert.equal((await lstat(strayLink)).isSymbolicLink(), true);
    assert.equal((await lstat(strayFifo)).isFIFO(), true);
  },
);

test("warm hasChatHistory opens zero .jsonl files for unindexed or empty chats while staying read-only and failing closed", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-warm-history-");
  const sessionPaths = new Map<string, string>();
  for (let i = 0; i < 40; i++) {
    const id = `hist-chat-${String(i).padStart(2, "0")}`;
    sessionPaths.set(id, await seedV4SessionFile(root, id, 2_000 + i));
  }

  // Add auxiliary files (.jsonl.v3-backup, .jsonl.migration-v1.json, .jsonl.pi084-backup) for other chats.
  const legacyMessage = JSON.stringify({
    type: "message",
    id: "legacy-m1",
    parentId: null,
    timestamp: "2026-08-31T12:00:01.000Z",
    message: { role: "user", content: "legacy private body", timestamp: 1 },
  });
  const migratedPath = path.join(root, "sessions", "migrated-other.jsonl");
  const legacyHeader = JSON.stringify({
    type: "session",
    version: 3,
    id: "migrated-other",
    timestamp: "2026-08-31T12:00:00.000Z",
    cwd: root,
    metadata: { kind: "aiden-chat-compaction-v1", chatId: "migrated-other" },
  });
  await writeFile(migratedPath, `${legacyHeader}\n${legacyMessage}\n`, { mode: 0o600 });
  const migration = await migratePiSessionJournal(migratedPath, "migrated-other");

  const oldV4Path = path.join(root, "sessions", "old-v4-other.jsonl");
  const oldV4Header = JSON.stringify({
    kind: "header",
    version: 4,
    id: "old-v4-other",
    createdAt: 1,
    cwd: root,
    metadata: { kind: "aiden-chat-compaction-v1", chatId: "old-v4-other" },
  });
  await writeFile(
    oldV4Path,
    `${oldV4Header}\n${JSON.stringify({
      kind: "entry",
      seq: 1,
      id: "old-v4-m1",
      parentId: null,
      timestamp: 2,
      type: "message",
      message: { role: "user", content: "old v4 private body", timestamp: 2 },
    })}\n`,
    { mode: 0o600 },
  );
  await upgradeOldPiV4File(oldV4Path);

  // Owned-but-unindexed primary journal with a body (forces the tree-skip path).
  const ownedBodyPath = await seedV4SessionFile(root, "owned-body-other", 2_100);
  await appendFile(
    ownedBodyPath,
    `${JSON.stringify({
      kind: "entry",
      seq: 3,
      id: "owned-m1",
      parentId: null,
      timestamp: 2,
      type: "message",
      message: { role: "user", content: "owned private body", timestamp: 2 },
    })}\n`,
  );

  // Owned-but-unindexed legacy backup with a body.
  const backupBodyPath = path.join(root, "sessions", "backup-body-other.jsonl.v3-backup");
  await writeFile(
    backupBodyPath,
    `${JSON.stringify({
      type: "session",
      version: 3,
      id: "backup-body-other",
      timestamp: "2026-08-31T12:00:00.000Z",
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId: "backup-body-other" },
    })}\n${legacyMessage}\n`,
    { mode: 0o600 },
  );

  const corruptOwnedPath = path.join(root, "sessions", "quarantined-other.jsonl.corrupt-1");
  const corruptOwnedContents = `${JSON.stringify({
    kind: "header",
    version: 4,
    id: "quarantined-other",
    metadata: { kind: "aiden-chat-compaction-v1", chatId: "quarantined-other" },
  })}\n{"partial":true}\n`;

  // Warm persisted dirCache via a writer store.
  const writer = new PiCompactionSessionStore({ root: async () => root });
  await writer.openChat("hist-chat-00");
  const indexBefore = await readFile(path.join(root, "aiden-journal-index.json"), "utf8");
  const indexBeforeParsed = JSON.parse(indexBefore) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache: {
      signature: string;
      validationVersion?: number;
      files: Record<string, unknown>;
    };
  };
  assert.equal(indexBeforeParsed.dirCache.validationVersion, 1);
  assert.equal(indexBeforeParsed.chats["owned-body-other"], undefined);

  // Create a strictly read-only store that forbids repository initialization.
  const readOnlyStore = new PiCompactionSessionStore({
    root: async () => {
      throw new Error("hasChatHistory must not initialize repository");
    },
    readOnlyRoot: async () => root,
  });

  const openedJsonlPaths: string[] = [];
  const originalOpen = fsPromises.open.bind(fsPromises);
  t.mock.method(fsPromises, "open", (filePath: unknown, ...rest: unknown[]) => {
    const p = String(filePath);
    if (p.includes(".jsonl")) openedJsonlPaths.push(path.resolve(p));
    return (originalOpen as (...args: unknown[]) => Promise<unknown>)(filePath, ...rest);
  });

  // Unindexed empty chat opens zero .jsonl files.
  assert.equal(await readOnlyStore.hasChatHistory("unindexed-empty"), false);
  assert.deepEqual(openedJsonlPaths, []);
  // Index file was never modified.
  assert.equal(await readFile(path.join(root, "aiden-journal-index.json"), "utf8"), indexBefore);

  // Warm-positive tree-skip path: an owned, unindexed primary journal with a body returns true
  // while opening only its own file. A weakened owner check would skip it and return false.
  openedJsonlPaths.length = 0;
  assert.equal(await readOnlyStore.hasChatHistory("owned-body-other"), true);
  assert.deepEqual(
    openedJsonlPaths.filter((p: string) => !p.includes("owned-body-other")),
    [],
  );

  // Warm-positive auxiliary backup: owned legacy backup bodies are not skipped.
  openedJsonlPaths.length = 0;
  assert.equal(await readOnlyStore.hasChatHistory("backup-body-other"), true);
  assert.deepEqual(
    openedJsonlPaths.filter((p: string) => !p.includes("backup-body-other")),
    [],
  );

  // Migrated and upgraded chats return true through their own cached records, opening zero unrelated files.
  for (const ownedChat of ["migrated-other", "old-v4-other"]) {
    openedJsonlPaths.length = 0;
    assert.equal(await readOnlyStore.hasChatHistory(ownedChat), true);
    assert.deepEqual(
      openedJsonlPaths.filter((p: string) => !p.includes(ownedChat)),
      [],
    );
  }

  // Header-only indexed chat opens only its own file, zero unrelated files.
  openedJsonlPaths.length = 0;
  assert.equal(await readOnlyStore.hasChatHistory("hist-chat-00"), false);
  assert.deepEqual(
    openedJsonlPaths.filter((p) => p !== path.resolve(sessionPaths.get("hist-chat-00")!)),
    [],
  );

  // Quarantines stay out of the persisted dirCache so it cannot grow without bound;
  // the owning chat still resolves true by inspecting its own quarantine only.
  assert.deepEqual(
    Object.keys(indexBeforeParsed.dirCache.files).filter((rel) => rel.includes(".corrupt-")),
    [],
  );
  await writeFile(corruptOwnedPath, corruptOwnedContents, { mode: 0o600 });
  openedJsonlPaths.length = 0;
  assert.equal(await readOnlyStore.hasChatHistory("quarantined-other"), true);
  assert.deepEqual(openedJsonlPaths, [path.resolve(corruptOwnedPath)]);
  await unlink(corruptOwnedPath);

  // Legacy version: 1 dirCache record missing historyHeaderValid cleanly re-inspects that file only.
  const parsedIndex = JSON.parse(indexBefore) as {
    version: number;
    chats: Record<string, string[]>;
    dirCache: { signature: string; files: Record<string, Record<string, unknown>> };
  };
  const targetRel = "sessions/hist-chat-05.jsonl";
  delete parsedIndex.dirCache.files[targetRel]!.historyHeaderValid;
  await writeFile(path.join(root, "aiden-journal-index.json"), JSON.stringify(parsedIndex));
  openedJsonlPaths.length = 0;
  assert.equal(await readOnlyStore.hasChatHistory("unindexed-empty"), false);
  assert.deepEqual(openedJsonlPaths, [path.resolve(sessionPaths.get("hist-chat-05")!)]);

  // Restore warm index and verify fail-closed checks:
  await writeFile(path.join(root, "aiden-journal-index.json"), indexBefore);

  // 1) Symlink anywhere in root rejects immediately.
  const linkPath = path.join(root, "sessions", "evil.jsonl");
  await symlink(path.join(root, "nonexistent"), linkPath);
  await assert.rejects(readOnlyStore.hasChatHistory("unindexed-empty"), /symbolic link/u);
  await unlink(linkPath);

  // 2) Corrupt header in any file rejects immediately (and only opens the modified file).
  const corruptTarget = sessionPaths.get("hist-chat-10")!;
  const savedTargetBytes = await readFile(corruptTarget);
  await new Promise((resolve) => setTimeout(resolve, 15));
  await writeFile(corruptTarget, "{corrupt header\n");
  openedJsonlPaths.length = 0;
  await assert.rejects(readOnlyStore.hasChatHistory("unindexed-empty"));
  assert.deepEqual(openedJsonlPaths, [path.resolve(corruptTarget)]);
  await writeFile(corruptTarget, savedTargetBytes);

  // 3) Malformed migration receipt rejects immediately.
  const savedReceipt = await readFile(migration.receiptPath);
  await new Promise((resolve) => setTimeout(resolve, 15));
  await writeFile(migration.receiptPath, "{broken receipt");
  await assert.rejects(readOnlyStore.hasChatHistory("unindexed-empty"));
  await writeFile(migration.receiptPath, savedReceipt);
});

test("modifying a file's ctime, mtime, or size invalidates only that file's cached record in deleteChat and hasChatHistory", async (t) => {
  const { utimes } = await import("node:fs/promises");
  const root = await temporaryDirectory(t, "aiden-pi-stamp-invalidation-");
  const sessionPaths = new Map<string, string>();
  for (let i = 0; i < 25; i++) {
    const id = `stamp-chat-${String(i).padStart(2, "0")}`;
    sessionPaths.set(id, await seedV4SessionFile(root, id, 3_000 + i));
  }

  // Warm dirCache.
  const writer = new PiCompactionSessionStore({ root: async () => root });
  await writer.openChat("stamp-chat-00");

  const openedJsonlPaths: string[] = [];
  const originalOpen = fsPromises.open.bind(fsPromises);
  t.mock.method(fsPromises, "open", (filePath: unknown, ...rest: unknown[]) => {
    const p = String(filePath);
    if (p.includes(".jsonl")) openedJsonlPaths.push(path.resolve(p));
    return (originalOpen as (...args: unknown[]) => Promise<unknown>)(filePath, ...rest);
  });

  const reader = new PiCompactionSessionStore({
    root: async () => {
      throw new Error("must stay read-only");
    },
    readOnlyRoot: async () => root,
  });

  // 1) Size change on stamp-chat-05 invalidates only stamp-chat-05 in hasChatHistory.
  const sizeTarget = sessionPaths.get("stamp-chat-05")!;
  await appendFile(sizeTarget, " \n");
  openedJsonlPaths.length = 0;
  assert.equal(await reader.hasChatHistory("unrelated-probe"), false);
  assert.deepEqual(openedJsonlPaths, [path.resolve(sizeTarget)]);

  // Re-warm cache so stamp-chat-05 is clean again.
  await writer.openChat("stamp-chat-01");

  // 2) mtime change on stamp-chat-06 invalidates only stamp-chat-06 in hasChatHistory.
  const mtimeTarget = sessionPaths.get("stamp-chat-06")!;
  const st6 = await stat(mtimeTarget);
  await utimes(mtimeTarget, st6.atime, new Date(st6.mtimeMs + 2_000));
  openedJsonlPaths.length = 0;
  assert.equal(await reader.hasChatHistory("unrelated-probe"), false);
  assert.deepEqual(openedJsonlPaths, [path.resolve(mtimeTarget)]);

  // Re-warm cache so stamp-chat-06 is clean again.
  await writer.openChat("stamp-chat-02");

  // 3) ctime-only change (identical ino/size/mtime) rewriting owner stamp-chat-07 -> stamp-chat-99
  // invalidates only stamp-chat-07 in both hasChatHistory and deleteChat.
  const ctimeTarget = sessionPaths.get("stamp-chat-07")!;
  const st7 = await stat(ctimeTarget);
  const original7 = await readFile(ctimeTarget, "utf8");
  const rewritten7 = original7.replace(/stamp-chat-07/gu, "stamp-chat-99");
  assert.equal(Buffer.byteLength(rewritten7), Buffer.byteLength(original7));
  await new Promise((resolve) => setTimeout(resolve, 15));
  await writeFile(ctimeTarget, rewritten7, "utf8");
  await utimes(ctimeTarget, st7.atime, st7.mtime);

  openedJsonlPaths.length = 0;
  assert.equal(await reader.hasChatHistory("stamp-chat-99"), false);
  assert.deepEqual(openedJsonlPaths, [path.resolve(ctimeTarget)]);

  openedJsonlPaths.length = 0;
  const deleter = new PiCompactionSessionStore({ root: async () => root });
  await deleter.deleteChat("stamp-chat-99");
  assert.deepEqual(openedJsonlPaths, [
    path.resolve(ctimeTarget),
    `${path.resolve(ctimeTarget)}.pi084-backup`,
  ]);
  await assert.rejects(() => stat(ctimeTarget), { code: "ENOENT" });
});

test("PiCompactionCoordinator precomputes and auto-compacts against the 384k Claude working cap", async () => {
  const catalog = parseModelCatalog({
    anthropic: {
      models: {
        "claude-opus-5-5": {
          name: "Claude Opus 5.5",
          family: "claude-opus",
          limit: { context: 1_000_000, output: 128_000 },
        },
      },
    },
  });
  const anthropicProvider = {
    id: "anthropic",
    kind: "anthropic" as const,
    label: "Anthropic",
    baseUrl: "https://api.anthropic.com",
    models: ["claude-opus-5-5"],
    needsKey: true,
    isPreset: true,
  };
  const limits = resolveProviderRuntimeLimits(catalog, anthropicProvider, "claude-opus-5-5");
  const built = buildModel(anthropicProvider, "claude-opus-5-5", limits);
  assert.equal(built.contextWindow, 384_000);

  const { faux, models, model: fixtureModel } = compactionFixture();
  const cappedModel: Model<Api> = {
    ...fixtureModel,
    contextWindow: built.contextWindow,
    maxTokens: built.maxTokens,
  };
  let summaryCalls = 0;
  faux.setResponses([
    () => {
      summaryCalls += 1;
      return fauxAssistantMessage(structuredSummary("precomputed-384k-checkpoint"));
    },
    () => {
      summaryCalls += 1;
      return fauxAssistantMessage(structuredSummary("threshold-384k-checkpoint"));
    },
  ]);

  const session = await memorySession("claude-384k-cap");
  const registry = createCompactionPrecomputes();

  // Trigger is 384,000 - 16,384 = 367,616; 80% precompute start is 294,092.8.
  await appendCompressibleHistory(session, cappedModel, "capped-turn");
  const atPrecompute = assistant(cappedModel, {
    input: 300_000,
    text: "still below 367,616 compaction trigger but above 80% precompute threshold",
    timestamp: Date.now() + 1_000,
  });
  const beforePrecompute = (await session.buildContext()).messages;
  await session.appendMessage(atPrecompute);

  const events: PiCompactionEvent[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: cappedModel,
    thinkingLevel: "off",
    onEvent: (event) => events.push(event),
    settings: {
      enabled: true,
      reserveTokens: DEFAULT_COMPACTION_RESERVE_TOKENS,
      keepRecentTokens: 100,
    },
    cachedPrefix: async () => ({
      conversationId: "claude-384k-cap",
      modelKey: sideCallModelKey(cappedModel),
      provider: cappedModel.provider,
      modelId: cappedModel.id,
      context: normalizeContext({
        systemPrompt: "You are a coding agent.",
        messages: beforePrecompute as Message[],
      }),
      options: {},
      requestStartedAt: Date.now(),
      expiresAt: Date.now() + 300_000,
      response: atPrecompute,
    }),
    approvedMemoryFacts: async () => [],
    precompute: {
      registry,
      chatKey: "claude-384k-cap",
      allowed: () => true,
    },
  });

  const precomputeCheck = await coordinator.check(atPrecompute);
  assert.equal(precomputeCheck.compacted, false);
  assert.equal(registry.has("claude-384k-cap"), true);
  for (let tick = 0; tick < 50 && registry.running("claude-384k-cap"); tick += 1) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.equal(summaryCalls, 1, "background precompute should run near 80% of 367,616");

  // Crossing 367,616 triggers auto-compaction well before 983k.
  const atTrigger = assistant(cappedModel, {
    input: 368_000,
    text: "crossed 367,616 working trigger",
    timestamp: Date.now() + 2_000,
  });
  await session.appendMessage(atTrigger);
  const compactCheck = await coordinator.check(atTrigger);
  assert.equal(compactCheck.compacted, true);
  assert.ok(events.some((event) => event.type === "end" && event.reason === "threshold"));
});

test("learned fallback media bounds survive threshold compaction", async () => {
  const session = await memorySession("media-bounds-survive-compaction");
  const faux = fauxProvider({
    models: [{ id: "vision-compact", input: ["text", "image"], contextWindow: 8_000 }],
  });
  faux.setResponses([fauxAssistantMessage(structuredSummary("media summary"))]);
  const model = faux.getModel();
  const models = createModels();
  models.setProvider(faux.provider);

  for (let index = 0; index < 4; index += 1) {
    await session.appendMessage({
      role: "user",
      content: [
        { type: "text", text: `mockup ${index} ${"detail ".repeat(60)}` },
        { type: "image", data: `img-${index}`, mimeType: "image/png" },
      ],
      timestamp: 100 + index,
    });
  }
  const failed = assistant(model, {
    stopReason: "error",
    errorMessage: "Too many images in request",
    timestamp: 200,
  });
  const mediaLimits = new MediaLimitStore();
  const route = mediaRouteForModel(model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    mediaLimits,
    mediaSessionId: "chat-media-survive",
    settings: { keepRecentTokens: 100, reserveTokens: 200 },
  });

  const recovered = await coordinator.check(failed);
  assert.equal(recovered.shouldRetry, true);
  assert.equal(recovered.mediaRecovery, true);
  assert.equal(mediaLimits.limitsFor("chat-media-survive", route).maxImages, 2);

  const compacted = await coordinator.compact();
  assert.equal(compacted.compacted, true);
  assert.equal(faux.state.callCount, 1);
  assert.equal(
    mediaLimits.limitsFor("chat-media-survive", route).maxImages,
    2,
    "threshold compaction keeps learned session bounds instead of re-learning the same rejection",
  );
});

test("media recovery still retries when compaction is disabled", async () => {
  const session = await memorySession("media-recovery-compaction-off");
  const faux = fauxProvider({
    models: [{ id: "vision-no-compact", input: ["text", "image"], contextWindow: 8_000 }],
  });
  const model = faux.getModel();
  const models = createModels();
  models.setProvider(faux.provider);

  for (let index = 0; index < 6; index += 1) {
    await session.appendMessage({
      role: "user",
      content: [
        { type: "text", text: `mockup ${index}` },
        { type: "image", data: `img-${index}`, mimeType: "image/png" },
      ],
      timestamp: 100 + index,
    });
  }
  const failed = assistant(model, {
    stopReason: "error",
    errorMessage: "Request may contain at most 4 images.",
    timestamp: 200,
  });
  const mediaLimits = new MediaLimitStore();
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    mediaLimits,
    mediaSessionId: "chat-media-off",
    settings: { enabled: false },
  });

  const recovered = await coordinator.check(failed);
  assert.equal(recovered.shouldRetry, true);
  assert.equal(recovered.mediaRecovery, true);
  assert.equal(recovered.compacted, false);
  assert.equal(mediaLimits.limitsFor("chat-media-off", mediaRouteForModel(model)).maxImages, 4);
  assert.equal(faux.state.callCount, 0);
});

test("a token/context overflow 413 compacts instead of stripping images as a payload 413", async () => {
  const session = await memorySession("media-context-413");
  const faux = fauxProvider({
    models: [{ id: "vision-ctx-413", input: ["text", "image"], contextWindow: 8_000 }],
  });
  faux.setResponses([fauxAssistantMessage(structuredSummary("context 413 summary"))]);
  const model = faux.getModel();
  const models = createModels();
  models.setProvider(faux.provider);

  await session.appendMessage({
    role: "user",
    content: [
      { type: "text", text: "Look at this" },
      { type: "image", data: "img-0", mimeType: "image/png" },
    ],
    timestamp: 1,
  });
  const failed = assistant(model, {
    stopReason: "error",
    errorMessage: "Anthropic API error (413): prompt is too long: 210000 tokens > 200000 maximum",
    timestamp: 2,
  });
  const mediaLimits = new MediaLimitStore();
  const route = mediaRouteForModel(model);
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model,
    thinkingLevel: "off",
    mediaLimits,
    mediaSessionId: "chat-context-413",
    settings: { keepRecentTokens: 100, reserveTokens: 200 },
  });

  const result = await coordinator.check(failed);
  assert.equal(result.mediaRecovery, undefined);
  assert.equal(result.compacted, true);
  assert.equal(
    mediaLimits.limitsFor("chat-context-413", route).maxImages,
    SCREENSHOT_TRIM_LIMITS.maxImages,
  );
  assert.equal(
    mediaLimits.limitsFor("chat-context-413", route).maxBytes,
    SCREENSHOT_TRIM_LIMITS.maxBytes,
  );
});

test("an oversized single-step tail with long thinking and a large file write is summarized instead of pinned in retainedTail", async () => {
  const { faux, models, model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000, maxTokens: 32_768 };
  const summaryRequests: string[] = [];
  faux.setResponses([
    (context) => {
      summaryRequests.push(JSON.stringify(context));
      return fauxAssistantMessage(
        structuredSummary("Wrote inkline.html; next open it in Aiden browser."),
      );
    },
  ]);

  const session = await memorySession("oversized-single-step-tail");
  await session.appendMessage(
    user("make a black and white side scroller in a single html file then open it", 10),
  );
  await session.appendMessage({
    ...assistant(model128k, { input: 12_665, output: 84, timestamp: 20 }),
    content: [{ type: "toolCall", id: "call-list", name: "list_dir", arguments: { path: "." } }],
    stopReason: "toolUse",
  });
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "call-list",
    toolName: "list_dir",
    content: [{ type: "text", text: "[empty directory]" }],
    isError: false,
    timestamp: 25,
  });
  const hugeStep: AssistantMessage = {
    ...assistant(model128k, { input: 14_919, output: 109_464, timestamp: 30 }),
    content: [
      {
        type: "thinking",
        thinking: `THINKING_CANARY_${"t".repeat(289_000)}`,
        thinkingSignature: "reasoning_content",
      },
      { type: "text", text: "I'll write the complete side-scroller to inkline.html." },
      {
        type: "toolCall",
        id: "call-write",
        name: "write_file",
        arguments: {
          path: "inkline.html",
          content: `<!doctype html>GAME_HEAD_${"g".repeat(77_500)}_GAME_TAIL</html>`,
        },
      },
    ],
    stopReason: "toolUse",
  };
  await session.appendMessage(hugeStep);
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "call-write",
    toolName: "write_file",
    content: [{ type: "text", text: "Wrote 77523 chars to inkline.html." }],
    isError: false,
    timestamp: 35,
  });

  const events: PiCompactionEvent[] = [];
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: model128k,
    thinkingLevel: "off",
    onEvent: (event) => events.push(event),
  });

  const result = await coordinator.check(hugeStep);
  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(result.shouldRetry, false);
  assert.equal(summaryRequests.length, 1);
  assert.equal(summaryRequests[0]!.includes("THINKING_CANARY"), false);
  assert.ok(summaryRequests[0]!.includes("inkline.html"));
  assert.ok(summaryRequests[0]!.includes("GAME_HEAD_"));
  assert.ok(summaryRequests[0]!.includes("characters omitted"));
  assert.ok(summaryRequests[0]!.length < 15_000);

  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.ok(checkpoint && checkpoint.type === "compaction");
  assert.deepEqual(checkpoint.retainedTail, []);
  assert.match(checkpoint.summary, /<modified-files>\ninkline\.html\n<\/modified-files>/u);
  const endEvent = events.find((event) => event.type === "end");
  assert.ok(endEvent && endEvent.type === "end" && endEvent.result);
  assert.ok(endEvent.result.estimatedTokensAfter < 1_000);

  // Original journal message remains untouched.
  const originalEntry = (await session.getEntries()).find(
    (entry) => entry.type === "message" && entry.message.timestamp === 30,
  );
  assert.ok(originalEntry && originalEntry.type === "message");
  assert.ok(JSON.stringify(originalEntry.message).includes("THINKING_CANARY"));
});

test("boundPreparationRetainedTail advances past an oversized step to keep a fitting suffix in a split turn", () => {
  const { model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000 };
  const hugeStep: AssistantMessage = {
    ...assistant(model128k, { timestamp: 20 }),
    content: [
      { type: "thinking", thinking: "t".repeat(240_000), thinkingSignature: "reasoning_content" },
      {
        type: "toolCall",
        id: "c1",
        name: "write_file",
        arguments: { path: "big.html", content: "x".repeat(40_000) },
      },
    ],
    stopReason: "toolUse",
  };
  const hugeResult = {
    role: "toolResult" as const,
    toolCallId: "c1",
    toolName: "write_file",
    content: [{ type: "text" as const, text: "Wrote big.html." }],
    isError: false,
    timestamp: 21,
  };
  const smallStep: AssistantMessage = {
    ...assistant(model128k, { timestamp: 30 }),
    content: [
      { type: "toolCall", id: "c2", name: "browser_open", arguments: { path: "big.html" } },
    ],
    stopReason: "toolUse",
  };
  const smallResult = {
    role: "toolResult" as const,
    toolCallId: "c2",
    toolName: "browser_open",
    content: [{ type: "text" as const, text: "Opened big.html." }],
    isError: false,
    timestamp: 31,
  };

  const bounded = boundPreparationRetainedTail(
    {
      messagesToSummarize: [],
      turnPrefixMessages: [user("Build and open big.html", 10)],
      retainedTail: [hugeStep, hugeResult, smallStep, smallResult],
      isSplitTurn: true,
      tokensBefore: 115_000,
      previousSummary: undefined,
      fileOps: { read: new Set(), written: new Set(), edited: new Set() },
      settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    },
    model128k,
  );

  assert.equal(bounded.isSplitTurn, true);
  assert.deepEqual(bounded.retainedTail, [smallStep, smallResult]);
  assert.equal(bounded.turnPrefixMessages.length, 3);
  assert.equal(bounded.fileOps.written.has("big.html"), true);
});

test("CompactionSummaryBudgetError recovery feeds unclipped payloads to VCC so base64 and data URIs are scrubbed", async () => {
  const { faux, models, model } = compactionFixture();
  const smallModel = { ...model, contextWindow: 1_200, maxTokens: 150 };
  const rawBase64 = `RAWB64CANARY${"QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0NTY3ODk".repeat(45)}RAWB64END`;
  const dataUri = `data:image/png;base64,${"iVBORw0KGgoAAAANSUhEUgAA".repeat(160)}DATAURIEND`;
  assert.ok(rawBase64.length > 3_500);
  assert.ok(dataUri.length > 3_500);

  const summaryRequests: string[] = [];
  faux.setResponses([
    (context) => {
      summaryRequests.push(JSON.stringify(context));
      return fauxAssistantMessage(structuredSummary("Recovered with scrubbed payloads."));
    },
  ]);

  const session = await memorySession("budget-recovery-vcc-scrub");
  await session.appendMessage(user(`Investigate uploaded artifacts ${"a".repeat(2_000)}`, 10));
  await session.appendMessage({
    ...assistant(smallModel, { input: 600, output: 100, timestamp: 20 }),
    content: [
      { type: "text", text: `Inspecting payloads ${"b".repeat(2_000)}` },
      {
        type: "toolCall",
        id: "call-blob",
        name: "write_file",
        arguments: {
          path: "artifact.bin",
          rawPayload: rawBase64,
          previewUri: dataUri,
        },
      },
    ],
    stopReason: "toolUse",
  });
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "call-blob",
    toolName: "write_file",
    content: [{ type: "text", text: `Saved artifact.bin ${"c".repeat(1_500)}` }],
    isError: false,
    timestamp: 25,
  });
  await session.appendMessage(user("Continue with next step.", 30));
  const last = assistant(smallModel, { input: 1_100, text: "Ready.", timestamp: 40 });
  await session.appendMessage(last);

  let vccCalls = 0;
  let sawFullPayloadsInVccInput = false;
  const coordinator = new PiCompactionCoordinator({
    session,
    models,
    model: smallModel,
    thinkingLevel: "off",
    settings: { enabled: true, reserveTokens: 150, keepRecentTokens: 80 },
    compileVcc: async (input) => {
      vccCalls += 1;
      const serialized = JSON.stringify(input.preparation.messagesToSummarize);
      if (serialized.includes(rawBase64) && serialized.includes(dataUri)) {
        sawFullPayloadsInVccInput = true;
      }
      return compileVcc(input) as unknown as Awaited<
        ReturnType<
          NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
        >
      >;
    },
  });

  const result = await coordinator.check(last);
  assert.equal(result.compacted, true, result.errorMessage);
  assert.ok(vccCalls >= 1, "budget recovery should invoke local VCC reduction");
  assert.equal(
    sawFullPayloadsInVccInput,
    true,
    "VCC recovery must receive unclipped payloads so its scrubber matches full base64/data-URI runs",
  );
  assert.equal(summaryRequests.length, 1);
  assert.doesNotMatch(summaryRequests[0]!, /RAWB64CANARY|RAWB64END|iVBORw0KGgo|DATAURIEND/u);
});

test("boundPreparationRetainedTail never orphans toolResult across intervening system, custom, branchSummary, or user messages", () => {
  const { model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000 };
  const hugeToolCall: AssistantMessage = {
    ...assistant(model128k, { timestamp: 20 }),
    content: [
      { type: "thinking", thinking: "t".repeat(260_000), thinkingSignature: "reasoning_content" },
      {
        type: "toolCall",
        id: "call-orphan-check",
        name: "write_file",
        arguments: { path: "app.ts", content: "x".repeat(40_000) },
      },
    ],
    stopReason: "toolUse",
  };
  const matchingResult: AgentMessage = {
    role: "toolResult",
    toolCallId: "call-orphan-check",
    toolName: "write_file",
    content: [{ type: "text", text: "Wrote app.ts." }],
    isError: false,
    timestamp: 25,
  };
  const smallAssistant = assistant(model128k, { text: "All set.", timestamp: 30 });
  const basePrep = {
    messagesToSummarize: [] as AgentMessage[],
    turnPrefixMessages: [user("Update app.ts", 10)] as AgentMessage[],
    isSplitTurn: true,
    tokensBefore: 115_000,
    previousSummary: undefined,
    fileOps: { read: new Set<string>(), written: new Set<string>(), edited: new Set<string>() },
    settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
  };

  const interveningCases: Array<{ name: string; middle: AgentMessage }> = [
    { name: "system", middle: { role: "system", content: "runtime note", timestamp: 22 } },
    {
      name: "custom",
      middle: {
        role: "custom",
        customType: "hook-note",
        content: [{ type: "text", text: "hook note" }],
        display: true,
        timestamp: 22,
      },
    },
    {
      name: "branchSummary",
      middle: {
        role: "branchSummary",
        summary: "branch note",
        fromId: "entry-1",
        timestamp: 22,
      },
    },
  ];

  for (const { name, middle } of interveningCases) {
    const input: CompactionPreparation = {
      ...basePrep,
      retainedTail: [hugeToolCall, middle, matchingResult, smallAssistant],
    };
    const bounded = boundPreparationRetainedTail(input, model128k);
    assert.deepEqual(
      bounded.retainedTail,
      [smallAssistant],
      `intervening ${name} must not produce a retainedTail starting with an orphaned toolResult`,
    );
  }

  // Interleaved user message between toolCall and toolResult must not be chosen
  // as a turn boundary in loop 1; advance to the clean newer user turn instead.
  const interleavedUser = user("interleaved steering note", 22);
  const nextTurnUser = user("Now run tests.", 35);
  const boundedWithNextTurn = boundPreparationRetainedTail(
    {
      ...basePrep,
      isSplitTurn: false,
      turnPrefixMessages: [],
      retainedTail: [
        hugeToolCall,
        interleavedUser,
        matchingResult,
        assistant(model128k, { text: "Noted.", timestamp: 30 }),
        nextTurnUser,
      ],
    },
    model128k,
  );
  assert.deepEqual(boundedWithNextTurn.retainedTail, [nextTurnUser]);
  assert.equal(boundedWithNextTurn.isSplitTurn, false);

  // When the interleaved user message is still unanswered, keep the whole step
  // rather than orphaning toolResult or summarizing the message away.
  const boundedWithoutNextTurn = boundPreparationRetainedTail(
    {
      ...basePrep,
      isSplitTurn: false,
      turnPrefixMessages: [],
      retainedTail: [hugeToolCall, interleavedUser, matchingResult],
    },
    model128k,
  );
  assert.deepEqual(boundedWithoutNextTurn.retainedTail, [
    hugeToolCall,
    interleavedUser,
    matchingResult,
  ]);
});

test("boundPreparationRetainedTail never summarizes away input the model has not answered", () => {
  const { model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000 };
  const bound = (retainedTail: AgentMessage[], isSplitTurn = false) =>
    boundPreparationRetainedTail(
      {
        messagesToSummarize: [user("Older question", 1), assistant(model128k, { timestamp: 2 })],
        turnPrefixMessages: isSplitTurn ? [user("Compare the files", 3)] : [],
        retainedTail,
        isSplitTurn,
        tokensBefore: 115_000,
        previousSummary: undefined,
        fileOps: { read: new Set<string>(), written: new Set<string>(), edited: new Set<string>() },
        settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
      },
      model128k,
    ).retainedTail;
  const step = (timestamp: number, ids: string[], thinking = ""): AssistantMessage => ({
    ...assistant(model128k, { timestamp, stopReason: "toolUse" }),
    content: [
      { type: "thinking", thinking, thinkingSignature: "reasoning_content" },
      ...ids.map(
        (id): ToolCall => ({
          type: "toolCall",
          id,
          name: "read_file",
          arguments: { path: `${id}.txt` },
        }),
      ),
    ],
  });
  const result = (toolCallId: string, text: string, timestamp: number): AgentMessage => ({
    role: "toolResult",
    toolCallId,
    toolName: "read_file",
    content: [{ type: "text", text }],
    isError: false,
    timestamp,
  });
  const pasted = user(`Review this document: ${"d".repeat(180_000)}`, 20);
  const answered = assistant(model128k, { text: "a".repeat(180_000), timestamp: 10 });

  assert.deepEqual(bound([pasted]), [pasted], "a prompt sent just now");
  assert.deepEqual(bound([answered, pasted]), [pasted], "only the answered reply before it moves");
  for (const stopReason of ["error", "aborted", "length"] as const) {
    const failed = assistant(model128k, { stopReason, timestamp: 21 });
    assert.deepEqual(
      bound([pasted, failed]),
      [pasted, failed],
      `a prompt whose reply: ${stopReason}`,
    );
  }

  const reads = [
    step(30, ["left", "right"]),
    result("left", "l".repeat(100_000), 31),
    result("right", "r".repeat(100_000), 32),
  ];
  assert.deepEqual(bound(reads, true), reads, "tool results the model has not read");
  const oldStep = [step(25, ["old"], "t".repeat(180_000)), result("old", "Done.", 26)];
  assert.deepEqual(bound([...oldStep, ...reads], true), reads, "earlier steps still move");
  const screenshot: AgentMessage = {
    role: "toolResult",
    toolCallId: "shot",
    toolName: "screenshot",
    content: [{ type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" }],
    isError: false,
    timestamp: 41,
  };
  const capture = [step(40, ["shot"], "t".repeat(180_000)), screenshot];
  assert.deepEqual(bound(capture, true), capture, "an unread image, which a summary cannot quote");
  const open = [step(50, ["pending"], "t".repeat(180_000))];
  assert.deepEqual(bound(open, true), open, "a tool call whose result is still to come");

  // A short unread result is quoted in full, so an oversized step still moves.
  assert.deepEqual(
    bound([step(60, ["w"], "t".repeat(180_000)), result("w", "Wrote.", 61)], true),
    [],
  );
});

test("boundPreparationRetainedTail keeps the recent steps that fit when one long turn is oversized", () => {
  const { model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000 };
  const question = user("q".repeat(100_000), 10);
  const step: AssistantMessage = {
    ...assistant(model128k, { stopReason: "toolUse", timestamp: 20 }),
    content: [{ type: "toolCall", id: "read", name: "read_file", arguments: { path: "a.txt" } }],
  };
  const read: AgentMessage = {
    role: "toolResult",
    toolCallId: "read",
    toolName: "read_file",
    content: [{ type: "text", text: "r".repeat(40_000) }],
    isError: false,
    timestamp: 21,
  };
  const answer = assistant(model128k, { text: "a".repeat(40_000), timestamp: 30 });
  const older = user("Older question", 1);
  const bounded = boundPreparationRetainedTail(
    {
      messagesToSummarize: [older],
      turnPrefixMessages: [],
      retainedTail: [question, step, read, answer],
      isSplitTurn: false,
      tokensBefore: 115_000,
      previousSummary: undefined,
      fileOps: { read: new Set<string>(), written: new Set<string>(), edited: new Set<string>() },
      settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    },
    model128k,
  );
  assert.deepEqual(bounded.retainedTail, [step, read, answer]);
  assert.deepEqual(bounded.messagesToSummarize, [older]);
  assert.deepEqual(bounded.turnPrefixMessages, [question]);
  assert.equal(bounded.isSplitTurn, true);
});

test("compaction keeps a large new prompt word for word, before the request and on an overflow retry", async () => {
  const { faux, models, model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000, maxTokens: 16_384 };
  const prompt = `Review this document: ${"d".repeat(180_000)}`;
  const coordinatorFor = async (id: string) => {
    const session = await memorySession(id);
    await session.appendMessage(user("Older question", 10));
    await session.appendMessage(assistant(model128k, { input: 90_000, timestamp: 20 }));
    await session.appendMessage(user(prompt, 30));
    faux.setResponses([fauxAssistantMessage(structuredSummary("Older question answered."))]);
    return {
      session,
      coordinator: new PiCompactionCoordinator({
        session,
        models,
        model: model128k,
        thinkingLevel: "off",
      }),
    };
  };

  const preflight = await coordinatorFor("unanswered-prompt-preflight");
  const checked = await preflight.coordinator.checkContextPressure({
    contextTokens: 135_000,
    compressibleHistoryMessages: 2,
    shouldCompact: true,
  });
  assert.equal(checked.compacted, true, checked.errorMessage);
  assert.deepEqual(checked.messages?.slice(-1), [user(prompt, 30)]);

  const overflow = await coordinatorFor("unanswered-prompt-overflow");
  const failed = assistant(model128k, {
    stopReason: "error",
    errorMessage: "maximum context length exceeded",
    timestamp: 40,
  });
  await overflow.session.appendMessage(failed);
  const retried = await overflow.coordinator.check(failed);
  assert.equal(retried.compacted, true, retried.errorMessage);
  assert.equal(retried.shouldRetry, true);
  assert.deepEqual(retried.messages?.slice(-1), [user(prompt, 30)]);
});

test("boundPreparationRetainedTail treats branchSummary as a turn start", () => {
  const { model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000 };
  const hugeUser = user(`Huge initial prompt ${"u".repeat(120_000)}`, 10);
  const hugeAssistant = assistant(model128k, {
    text: `Huge reply ${"a".repeat(200_000)}`,
    timestamp: 20,
  });
  const branchSummary: AgentMessage = {
    role: "branchSummary",
    summary: "Switched branch to fix-compaction.",
    fromId: "branch-entry-1",
    timestamp: 30,
  };
  const smallAssistant = assistant(model128k, { text: "Continuing on branch.", timestamp: 40 });

  // Clean cut directly at branchSummary ends split-turn mode and moves earlier messages to messagesToSummarize.
  const cleanCut = boundPreparationRetainedTail(
    {
      messagesToSummarize: [],
      turnPrefixMessages: [user("Earlier prefix", 5)],
      retainedTail: [hugeUser, hugeAssistant, branchSummary, smallAssistant],
      isSplitTurn: true,
      tokensBefore: 115_000,
      previousSummary: undefined,
      fileOps: { read: new Set(), written: new Set(), edited: new Set() },
      settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    },
    model128k,
  );
  assert.equal(cleanCut.isSplitTurn, false);
  assert.deepEqual(cleanCut.retainedTail, [branchSummary, smallAssistant]);
  assert.deepEqual(cleanCut.turnPrefixMessages, []);
  assert.equal(cleanCut.messagesToSummarize.length, 3);

  // Split cut after branchSummary starts turnPrefixMessages at branchSummary.
  const splitAfterBranch = boundPreparationRetainedTail(
    {
      messagesToSummarize: [],
      turnPrefixMessages: [user("Earlier prefix", 5)],
      retainedTail: [hugeUser, branchSummary, hugeAssistant, smallAssistant],
      isSplitTurn: true,
      tokensBefore: 115_000,
      previousSummary: undefined,
      fileOps: { read: new Set(), written: new Set(), edited: new Set() },
      settings: { enabled: true, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    },
    model128k,
  );
  assert.equal(splitAfterBranch.isSplitTurn, true);
  assert.deepEqual(splitAfterBranch.retainedTail, [smallAssistant]);
  assert.deepEqual(splitAfterBranch.turnPrefixMessages, [branchSummary, hugeAssistant]);
  assert.equal(splitAfterBranch.messagesToSummarize.length, 2);
});

test("compactMessagesForLlmSummary bounds huge arrays, wide objects, deep nesting, cycles, BigInt, and non-object args without throwing", () => {
  const { model } = compactionFixture();

  // 1) Huge array of short strings + trailing path key
  const hugeArrayMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 10 }),
    content: [
      {
        type: "toolCall",
        id: "call-arr",
        name: "batch_write",
        arguments: {
          items: Array.from({ length: 5_000 }, (_, index) => `item-${index}`),
          path: "src/app.ts",
        },
      },
    ],
  };

  // 2) Wide object with 5,000 keys + trailing path key
  const wideArgs: Record<string, string> = {};
  for (let index = 0; index < 5_000; index += 1) {
    wideArgs[`k${index}`] = `v${index}`;
  }
  wideArgs.path = "src/wide.ts";
  const wideObjMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 20 }),
    content: [{ type: "toolCall", id: "call-wide", name: "patch", arguments: wideArgs }],
  };

  // 3) Deeply nested (> 8 levels) with oversized leaf string
  let deep: ToolCall["arguments"] = { leaf: `DEEP_CANARY_${"d".repeat(50_000)}` };
  for (let depth = 0; depth < 9; depth += 1) {
    deep = { nested: deep };
  }
  const deepMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 30 }),
    content: [{ type: "toolCall", id: "call-deep", name: "inspect", arguments: deep }],
  };

  // 4) Circular reference, diamond shared object, and BigInt
  const shared = { tag: "shared-ok" };
  const circularArgs: Record<string, unknown> = {
    path: "src/cycle.ts",
    first: shared,
    second: shared,
    big: 9007199254740993n,
  };
  circularArgs.self = circularArgs;
  const circularMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 40 }),
    content: [
      {
        type: "toolCall",
        id: "call-cycle",
        name: "eval",
        arguments: circularArgs as unknown as ToolCall["arguments"],
      },
    ],
  };

  // 5) Top-level non-object arguments and thinking-only message
  const nonObjectMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 50 }),
    content: [
      {
        type: "toolCall",
        id: "call-null",
        name: "noop",
        arguments: null as unknown as ToolCall["arguments"],
      },
      {
        type: "toolCall",
        id: "call-str",
        name: "raw",
        arguments: `RAW_HEAD_${"r".repeat(10_000)}_RAW_TAIL` as unknown as ToolCall["arguments"],
      },
      {
        type: "toolCall",
        id: "call-arr-top",
        name: "list",
        arguments: [1, 2, 3] as unknown as ToolCall["arguments"],
      },
    ],
  };
  const thinkingOnlyMsg: AssistantMessage = {
    ...assistant(model, { timestamp: 60 }),
    content: [{ type: "thinking", thinking: "private reasoning" }],
  };

  const compacted = compactMessagesForLlmSummary([
    hugeArrayMsg,
    wideObjMsg,
    deepMsg,
    circularMsg,
    nonObjectMsg,
    thinkingOnlyMsg,
  ]) as AssistantMessage[];

  const arrCall = compacted[0]!.content[0]!;
  assert.equal(arrCall.type, "toolCall");
  assert.equal(arrCall.arguments.path, "src/app.ts");
  assert.ok(JSON.stringify(arrCall.arguments).length < 5_000);
  assert.match(JSON.stringify(arrCall.arguments), /more items omitted/u);

  const wideCall = compacted[1]!.content[0]!;
  assert.equal(wideCall.type, "toolCall");
  assert.equal(wideCall.arguments.path, "src/wide.ts");
  assert.ok(JSON.stringify(wideCall.arguments).length < 5_500);
  assert.match(JSON.stringify(wideCall.arguments), /more keys omitted/u);

  const deepCall = compacted[2]!.content[0]!;
  assert.equal(deepCall.type, "toolCall");
  const deepSerialized = JSON.stringify(deepCall.arguments);
  assert.doesNotMatch(deepSerialized, /DEEP_CANARY/u);
  assert.match(deepSerialized, /\[nested content omitted\]/u);
  assert.ok(deepSerialized.length < 500);

  const cycleCall = compacted[3]!.content[0]!;
  assert.equal(cycleCall.type, "toolCall");
  const cycleSerialized = JSON.stringify(cycleCall.arguments);
  assert.equal(cycleCall.arguments.path, "src/cycle.ts");
  assert.equal(cycleCall.arguments.self, "[circular]");
  assert.equal(cycleCall.arguments.big, "9007199254740993");
  assert.deepEqual(cycleCall.arguments.first, { tag: "shared-ok" });
  assert.deepEqual(cycleCall.arguments.second, { tag: "shared-ok" });
  assert.ok(cycleSerialized.includes("shared-ok"));

  const nullCall = compacted[4]!.content[0]!;
  const strCall = compacted[4]!.content[1]!;
  const topArrCall = compacted[4]!.content[2]!;
  assert.equal(nullCall.type, "toolCall");
  assert.deepEqual(nullCall.arguments, {});
  assert.equal(strCall.type, "toolCall");
  assert.ok(typeof strCall.arguments.value === "string");
  assert.match(strCall.arguments.value, /characters omitted/u);
  assert.equal(topArrCall.type, "toolCall");
  assert.deepEqual(topArrCall.arguments, { value: [1, 2, 3] });

  assert.deepEqual(compacted[5]!.content, []);
  assert.equal(thinkingOnlyMsg.content.length, 1, "original message must not be mutated");
});

test("proactive checkContextPressure compacts an oversized retainedTail when a newer turn follows, but skips single-turn oversized tails", async () => {
  const { faux, models, model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000, maxTokens: 16_384 };
  faux.setResponses([fauxAssistantMessage(structuredSummary("Compacted oversized prior turn."))]);

  // Case 1: system + oversized prior step + newer user turn -> compacts cleanly, keeping newer user turn
  const withNewerTurn = await memorySession("proactive-oversized-tail-newer-turn");
  await withNewerTurn.appendMessage({ role: "system", content: "Policy", timestamp: 1 });
  const hugeStep: AssistantMessage = {
    ...assistant(model128k, { input: 10_000, output: 90_000, timestamp: 20 }),
    content: [
      { type: "thinking", thinking: "t".repeat(260_000), thinkingSignature: "reasoning_content" },
      {
        type: "toolCall",
        id: "call-big",
        name: "write_file",
        arguments: { path: "game.html", content: "x".repeat(60_000) },
      },
    ],
    stopReason: "toolUse",
  };
  await withNewerTurn.appendMessage(hugeStep);
  await withNewerTurn.appendMessage({
    role: "toolResult",
    toolCallId: "call-big",
    toolName: "write_file",
    content: [{ type: "text", text: "Wrote game.html." }],
    isError: false,
    timestamp: 25,
  });
  const newerUser = user("Now open game.html.", 30);
  await withNewerTurn.appendMessage(newerUser);

  const compacted = await new PiCompactionCoordinator({
    session: withNewerTurn,
    models,
    model: model128k,
    thinkingLevel: "off",
  }).checkContextPressure({
    contextTokens: 120_000,
    compressibleHistoryMessages: 3,
    shouldCompact: true,
  });

  assert.equal(compacted.compacted, true, compacted.errorMessage);
  assert.equal(faux.state.callCount, 1);
  const checkpoint = [...(await withNewerTurn.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.ok(checkpoint && checkpoint.type === "compaction");
  assert.deepEqual(checkpoint.retainedTail, [newerUser]);

  // Case 2: single active turn with an oversized toolResult and NO newer turn -> skips compaction
  const singleTurn = await memorySession("proactive-oversized-single-turn");
  await singleTurn.appendMessage({ role: "system", content: "Policy", timestamp: 1 });
  await singleTurn.appendMessage(user("Read the oversized payload.", 10));
  await singleTurn.appendMessage({
    ...assistant(model128k, { input: 500, output: 50, timestamp: 20 }),
    content: [{ type: "toolCall", id: "call-read", name: "oversized_read", arguments: {} }],
    stopReason: "toolUse",
  });
  await singleTurn.appendMessage({
    role: "toolResult",
    toolCallId: "call-read",
    toolName: "oversized_read",
    content: [{ type: "text", text: "x".repeat(400_000) }],
    isError: false,
    timestamp: 25,
  });

  const skipped = await new PiCompactionCoordinator({
    session: singleTurn,
    models,
    model: model128k,
    thinkingLevel: "off",
  }).checkContextPressure({
    contextTokens: 120_000,
    compressibleHistoryMessages: 1,
    shouldCompact: true,
  });

  assert.equal(skipped.compacted, false);
  assert.equal(
    faux.state.callCount,
    1,
    "no summary request should be made for single-turn active output",
  );
});

test("engine vcc compacts cleanly when boundPreparationRetainedTail trims an oversized retainedTail", async () => {
  const { faux, models, model } = compactionFixture();
  const model128k = { ...model, contextWindow: 128_000, maxTokens: 16_384 };
  const session = await memorySession("vcc-trimmed-oversized-tail");
  await session.appendMessage(user("Build page.html", 10));
  const hugeStep: AssistantMessage = {
    ...assistant(model128k, { input: 12_000, output: 95_000, timestamp: 20 }),
    content: [
      { type: "thinking", thinking: "t".repeat(260_000), thinkingSignature: "reasoning_content" },
      {
        type: "toolCall",
        id: "call-vcc-write",
        name: "write_file",
        arguments: { path: "page.html", content: "x".repeat(60_000) },
      },
    ],
    stopReason: "toolUse",
  };
  await session.appendMessage(hugeStep);
  await session.appendMessage({
    role: "toolResult",
    toolCallId: "call-vcc-write",
    toolName: "write_file",
    content: [{ type: "text", text: "Wrote page.html." }],
    isError: false,
    timestamp: 25,
  });
  const followUp = user("Verify page.html.", 30);
  await session.appendMessage(followUp);

  const result = await new PiCompactionCoordinator({
    session,
    models,
    model: model128k,
    thinkingLevel: "off",
    engine: "vcc",
    compileVcc: async (input) =>
      compileVcc(input) as unknown as Awaited<
        ReturnType<
          NonNullable<ConstructorParameters<typeof PiCompactionCoordinator>[0]["compileVcc"]>
        >
      >,
  }).compact();

  assert.equal(result.compacted, true, result.errorMessage);
  assert.equal(faux.state.callCount, 0);
  const checkpoint = [...(await session.getEntries())]
    .reverse()
    .find((entry) => entry.type === "compaction");
  assert.ok(checkpoint && checkpoint.type === "compaction");
  assert.deepEqual(checkpoint.retainedTail, [followUp]);
});

test("batched reconcileChats deletes 50 orphans across 500 sessions with O(1) index writes, zero unrelated opens, and preserves dirCache", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-batch-reconcile-huge-");
  const totalSessions = 500;
  const orphanCount = 50;
  const sessionPaths = new Map<string, string>();
  const indexChats: Record<string, string[]> = {};

  for (let i = 0; i < totalSessions; i++) {
    const id = `batch-chat-${String(i).padStart(4, "0")}`;
    const filePath = await seedV4SessionFile(root, id, 10_000 + i);
    sessionPaths.set(id, filePath);
    indexChats[id] = [filePath];
  }

  // Also add an unindexed legacy v3 orphan, an invalid-UTF8 legacy v3 orphan, and auxiliary files.
  const sessionsDir = path.join(root, "sessions");
  const legacyMessage = JSON.stringify({
    type: "message",
    id: "m1",
    parentId: null,
    timestamp: "2026-08-31T12:00:01.000Z",
    message: { role: "user", content: "legacy body", timestamp: 1 },
  });
  const legacyOrphanPath = path.join(sessionsDir, "legacy-batch-orphan.jsonl");
  await writeFile(
    legacyOrphanPath,
    `${JSON.stringify({
      type: "session",
      version: 3,
      id: "legacy-batch-orphan",
      timestamp: "2026-08-31T12:00:00.000Z",
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId: "legacy-batch-orphan" },
    })}\n${legacyMessage}\n`,
    { mode: 0o600 },
  );

  const corruptUtf8OrphanPath = path.join(sessionsDir, "legacy-utf8-orphan.jsonl");
  const corruptHeader = Buffer.concat([
    Buffer.from(
      `{"type":"session","version":3,"id":"legacy-utf8-orphan","timestamp":"2026-08-31T12:00:00.000Z","cwd":"${root}/`,
      "utf8",
    ),
    Buffer.from([0x80]),
    Buffer.from(
      `","metadata":{"kind":"aiden-chat-compaction-v1","chatId":"legacy-utf8-orphan"}}`,
      "utf8",
    ),
  ]);
  await writeFile(
    corruptUtf8OrphanPath,
    Buffer.concat([corruptHeader, Buffer.from(`\n${legacyMessage}\n`, "utf8")]),
    { mode: 0o600 },
  );
  // Register only a missing primary path so the unindexed invalid-UTF8 sibling must be caught by lossy fallback.
  indexChats["legacy-utf8-orphan"] = [path.join(sessionsDir, "legacy-utf8-orphan-missing.jsonl")];

  const auxOrphanPath = path.join(sessionsDir, "aux-batch-orphan.jsonl");
  await writeFile(
    auxOrphanPath,
    `${JSON.stringify({
      type: "session",
      version: 3,
      id: "aux-batch-orphan",
      timestamp: "2026-08-31T12:00:00.000Z",
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId: "aux-batch-orphan" },
    })}\n${legacyMessage}\n`,
    { mode: 0o600 },
  );
  const auxMigration = await migratePiSessionJournal(auxOrphanPath, "aux-batch-orphan");

  await writeFile(
    path.join(root, "aiden-journal-index.json"),
    `${JSON.stringify({ version: 1, chats: indexChats })}\n`,
    { mode: 0o600 },
  );

  // Warm dirCache via one valid chat open.
  const warmup = new PiCompactionSessionStore({ root: async () => root });
  await warmup.openChat(`batch-chat-${String(orphanCount).padStart(4, "0")}`);

  const validChatIds = new Set<string>();
  const orphanIds = new Set<string>([
    "legacy-batch-orphan",
    "legacy-utf8-orphan",
    "aux-batch-orphan",
  ]);
  for (let i = 0; i < totalSessions; i++) {
    const id = `batch-chat-${String(i).padStart(4, "0")}`;
    if (i < orphanCount) orphanIds.add(id);
    else validChatIds.add(id);
  }

  let indexAtomicWrites = 0;
  let lstatCalls = 0;
  const openedJsonlPaths: string[] = [];
  const origOpen = fs.promises.open;
  const origLstat = fs.promises.lstat;
  const restore = () => {
    fs.promises.open = origOpen;
    fs.promises.lstat = origLstat;
    syncBuiltinESMExports();
  };
  t.after(restore);

  fs.promises.lstat = (async (...args: Parameters<typeof fs.promises.lstat>) => {
    lstatCalls += 1;
    return origLstat.apply(fs.promises, args);
  }) as typeof fs.promises.lstat;
  fs.promises.open = (async (...args: Parameters<typeof fs.promises.open>) => {
    const p = String(args[0]);
    if (p.includes(".jsonl")) openedJsonlPaths.push(path.resolve(p));
    if (p.includes(".aiden-journal-index.json.") && p.endsWith(".tmp")) {
      indexAtomicWrites += 1;
    }
    return origOpen.apply(fs.promises, args);
  }) as typeof fs.promises.open;
  syncBuiltinESMExports();

  try {
    const reconciler = new PiCompactionSessionStore({ root: async () => root });
    await reconciler.reconcileChats(validChatIds);
  } finally {
    restore();
  }

  // Batched deletion performs exactly 2 index writes (pre-scan removal + post-scan dirCache), not 2*K.
  assert.equal(indexAtomicWrites, 2);
  // Two tree scans total (before + after), not 2*K + 1.
  assert.ok(lstatCalls < totalSessions * 3, `expected <= 2 tree scans, got ${lstatCalls} lstats`);

  const allowedOpenedPaths = new Set<string>([
    path.resolve(corruptUtf8OrphanPath),
    path.resolve(auxOrphanPath),
    `${path.resolve(auxOrphanPath)}.pi084-backup`,
  ]);
  for (let i = 0; i < orphanCount; i++) {
    const resolved = path.resolve(sessionPaths.get(`batch-chat-${String(i).padStart(4, "0")}`)!);
    allowedOpenedPaths.add(resolved);
    allowedOpenedPaths.add(`${resolved}.pi084-backup`);
  }
  assert.deepEqual(
    openedJsonlPaths.filter((p) => !allowedOpenedPaths.has(p)),
    [],
  );

  for (const id of orphanIds) {
    const p = sessionPaths.get(id);
    if (p) await assert.rejects(() => stat(p), { code: "ENOENT" });
  }
  await assert.rejects(() => stat(legacyOrphanPath), { code: "ENOENT" });
  await assert.rejects(() => stat(corruptUtf8OrphanPath), { code: "ENOENT" });
  await assert.rejects(() => stat(auxOrphanPath), { code: "ENOENT" });
  await assert.rejects(() => stat(auxMigration.receipt.backupPath), { code: "ENOENT" });
  await assert.rejects(() => stat(auxMigration.receiptPath), { code: "ENOENT" });

  // All 450 valid journals stay intact and dirCache is preserved for the next launch.
  const savedIndex = JSON.parse(
    await readFile(path.join(root, "aiden-journal-index.json"), "utf8"),
  ) as {
    chats: Record<string, string[]>;
    dirCache?: { files: Record<string, unknown> };
  };
  assert.equal(Object.keys(savedIndex.chats).length, totalSessions - orphanCount);
  assert.ok(savedIndex.dirCache);
  assert.equal(Object.keys(savedIndex.dirCache.files).length, totalSessions - orphanCount);
  for (const id of validChatIds) {
    assert.ok(savedIndex.chats[id]);
  }
});

test("reconcileChats with 0 orphans skips index creation on empty root and warms cold dirCache for zero-open subsequent launches", async (t) => {
  const emptyRoot = await temporaryDirectory(t, "aiden-pi-reconcile-empty-");
  const emptyStore = new PiCompactionSessionStore({ root: async () => emptyRoot });
  await emptyStore.reconcileChats(new Set());
  await assert.rejects(() => stat(path.join(emptyRoot, "aiden-journal-index.json")), {
    code: "ENOENT",
  });

  const root = await temporaryDirectory(t, "aiden-pi-reconcile-zero-orphans-");
  const validChatIds = new Set<string>();
  const indexChats: Record<string, string[]> = {};
  for (let i = 0; i < 20; i++) {
    const id = `zero-orphan-${String(i).padStart(2, "0")}`;
    const filePath = await seedV4SessionFile(root, id, 20_000 + i);
    validChatIds.add(id);
    indexChats[id] = [filePath];
  }
  await writeFile(
    path.join(root, "aiden-journal-index.json"),
    `${JSON.stringify({ version: 1, chats: indexChats })}\n`,
    { mode: 0o600 },
  );

  // First cold 0-orphan reconcile warms and persists dirCache once.
  const first = new PiCompactionSessionStore({ root: async () => root });
  await first.reconcileChats(validChatIds);

  // Second launch must open zero .jsonl files and perform zero index writes.
  let indexWrites = 0;
  const openedJsonl: string[] = [];
  const origOpen = fs.promises.open;
  const restore = () => {
    fs.promises.open = origOpen;
    syncBuiltinESMExports();
  };
  t.after(restore);

  fs.promises.open = (async (...args: Parameters<typeof fs.promises.open>) => {
    const p = String(args[0]);
    if (p.includes(".jsonl")) openedJsonl.push(p);
    if (p.includes(".aiden-journal-index.json.") && p.endsWith(".tmp")) indexWrites += 1;
    return origOpen.apply(fs.promises, args);
  }) as typeof fs.promises.open;
  syncBuiltinESMExports();

  try {
    const second = new PiCompactionSessionStore({ root: async () => root });
    await second.reconcileChats(validChatIds);
  } finally {
    restore();
  }

  assert.deepEqual(openedJsonl, []);
  assert.equal(indexWrites, 0);
});

test("batched reconcileChats handles ENOENT, preserves failed orphan index/quarantine on partial failure, and commits succeeded removals", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-batch-partial-fail-");
  const keepPath = await seedV4SessionFile(root, "keep-chat", 30_000);
  const ok1Path = await seedV4SessionFile(root, "orphan-ok-1", 30_001);
  const enoentPath = await seedV4SessionFile(root, "orphan-enoent", 30_002);
  const failPath = await seedV4SessionFile(root, "orphan-bad-backup", 30_003);
  const ok2Path = await seedV4SessionFile(root, "orphan-ok-2", 30_004);

  // Remove orphan-enoent's file on disk while keeping its index reference.
  await unlink(enoentPath);

  // Plant a foreign-owned .pi084-backup belonging to a live chat beside orphan-bad-backup so repo.delete fails ownership check.
  const foreignBackupPath = `${failPath}.pi084-backup`;
  await writeFile(
    foreignBackupPath,
    `${JSON.stringify({
      kind: "header",
      version: 4,
      id: "someone-else",
      createdAt: 1,
      cwd: root,
      metadata: { kind: "aiden-chat-compaction-v1", chatId: "someone-else" },
    })}\n`,
    { mode: 0o600 },
  );

  await writeFile(
    path.join(root, "aiden-journal-index.json"),
    `${JSON.stringify({
      version: 1,
      chats: {
        "keep-chat": [keepPath],
        "orphan-ok-1": [ok1Path],
        "orphan-enoent": [enoentPath],
        "orphan-bad-backup": [failPath],
        "orphan-ok-2": [ok2Path],
      },
    })}\n`,
    { mode: 0o600 },
  );

  const store = new PiCompactionSessionStore({ root: async () => root });
  let releasePending!: () => void;
  store.quarantineChatUntilRecovered(
    "orphan-ok-1",
    new Promise<void>((resolve) => {
      releasePending = resolve;
    }),
  );
  store.quarantineChatUntilRecovered("orphan-bad-backup", Promise.reject(new Error("boom")));

  const validIds = new Set(["keep-chat", "someone-else"]);
  const reconcilePromise = store.reconcileChats(validIds);
  releasePending();
  await assert.rejects(reconcilePromise, /does not belong to this session/u);

  // Succeeded orphans (including ENOENT) are deleted on disk and removed from the index.
  await assert.rejects(() => stat(ok1Path), { code: "ENOENT" });
  await assert.rejects(() => stat(ok2Path), { code: "ENOENT" });
  assert.equal((await stat(keepPath)).isFile(), true);
  assert.equal((await stat(failPath)).isFile(), true);
  assert.equal((await stat(foreignBackupPath)).isFile(), true);

  const midIndex = JSON.parse(
    await readFile(path.join(root, "aiden-journal-index.json"), "utf8"),
  ) as { chats: Record<string, string[]> };
  assert.deepEqual(Object.keys(midIndex.chats).sort(), ["keep-chat", "orphan-bad-backup"]);

  // Failed orphan's quarantine stays fail-closed until deletion actually succeeds.
  await assert.rejects(store.openChat("orphan-bad-backup"), /indeterminate write/u);

  // Removing the foreign backup lets the retry finish deleting orphan-bad-backup and release quarantine.
  await unlink(foreignBackupPath);
  await store.reconcileChats(validIds);
  await assert.rejects(() => stat(failPath), { code: "ENOENT" });
  const finalIndex = JSON.parse(
    await readFile(path.join(root, "aiden-journal-index.json"), "utf8"),
  ) as { chats: Record<string, string[]> };
  assert.deepEqual(Object.keys(finalIndex.chats), ["keep-chat"]);
});

test("batched reconcileChats enforces root-containment and ownership boundaries across index entries and journal bodies", async (t) => {
  const parent = await temporaryDirectory(t, "aiden-pi-batch-security-");
  const root = path.join(parent, "sessions-root");
  const outsideFile = path.join(parent, "outside-secret.jsonl");
  await mkdir(root, { recursive: true });
  await writeFile(outsideFile, "TOP SECRET\n", { mode: 0o600 });

  const store = new PiCompactionSessionStore({ root: async () => root });
  const validSession = await store.openChat("valid-chat");
  await validSession.appendMessage(
    user('{"chatId":"orphan-x","id":"orphan-x","metadata":{"chatId":"orphan-x"}}', 10),
  );
  const validPath = (await validSession.getMetadata()).path;
  const orphanSession = await store.openChat("orphan-x");
  const orphanPath = (await orphanSession.getMetadata()).path;

  // Inject an out-of-root path and an unsafe chat ID into the index.
  const indexPath = path.join(root, "aiden-journal-index.json");
  const index = JSON.parse(await readFile(indexPath, "utf8")) as {
    version: 1;
    chats: Record<string, string[]>;
  };
  index.chats["orphan-x"] = [...(index.chats["orphan-x"] ?? []), outsideFile];
  index.chats["../escape-id"] = [outsideFile];
  await writeFile(indexPath, `${JSON.stringify(index)}\n`, { mode: 0o600 });

  const reconciler = new PiCompactionSessionStore({ root: async () => root });
  await reconciler.reconcileChats(new Set(["valid-chat"]));

  await assert.rejects(() => stat(orphanPath), { code: "ENOENT" });
  assert.equal((await stat(validPath)).isFile(), true);
  assert.equal(await readFile(outsideFile, "utf8"), "TOP SECRET\n");
});

test("batched reconcileChats stays bounded under simulated slow fsync disk latency", async (t) => {
  const root = await temporaryDirectory(t, "aiden-pi-batch-slow-disk-");
  const totalSessions = 60;
  const orphanCount = 20;
  const validChatIds = new Set<string>();
  const indexChats: Record<string, string[]> = {};

  for (let i = 0; i < totalSessions; i++) {
    const id = `slow-disk-${String(i).padStart(3, "0")}`;
    const filePath = await seedV4SessionFile(root, id, 40_000 + i);
    indexChats[id] = [filePath];
    if (i >= orphanCount) validChatIds.add(id);
  }
  await writeFile(
    path.join(root, "aiden-journal-index.json"),
    `${JSON.stringify({ version: 1, chats: indexChats })}\n`,
    { mode: 0o600 },
  );

  // Warm dirCache before measuring reconciliation under slow fsyncs.
  const warmup = new PiCompactionSessionStore({ root: async () => root });
  await warmup.openChat(`slow-disk-${String(orphanCount).padStart(3, "0")}`);

  let indexFsyncCount = 0;
  const origOpen = fs.promises.open;
  const restore = () => {
    fs.promises.open = origOpen;
    syncBuiltinESMExports();
  };
  t.after(restore);

  fs.promises.open = (async (...args: Parameters<typeof fs.promises.open>) => {
    const p = String(args[0]);
    const handle = await origOpen.apply(fs.promises, args);
    if (p === root || p.includes(".aiden-journal-index.json.")) {
      const origSync = handle.sync.bind(handle);
      handle.sync = async () => {
        indexFsyncCount += 1;
        await new Promise((resolve) => setTimeout(resolve, 8));
        return origSync();
      };
    }
    return handle;
  }) as typeof fs.promises.open;
  syncBuiltinESMExports();

  try {
    const reconciler = new PiCompactionSessionStore({ root: async () => root });
    await reconciler.reconcileChats(validChatIds);
  } finally {
    restore();
  }

  // 2 atomic writes × (1 file fsync + 1 dir fsync) = 4 fsyncs total (vs 20 * 4 = 80 before batching).
  assert.equal(indexFsyncCount, 4);
  const savedIndex = JSON.parse(
    await readFile(path.join(root, "aiden-journal-index.json"), "utf8"),
  ) as { chats: Record<string, string[]> };
  assert.equal(Object.keys(savedIndex.chats).length, totalSessions - orphanCount);
});

test("boundPreparationRetainedTail matches exact orphan-safe and system-update-aware cuts across edge cases and 1,200+ messages", () => {
  const { model } = compactionFixture();

  // Reference oracle matching the exact specification for cut-point orphan detection.
  const refOrphansAt = (tail: readonly AgentMessage[], cutIndex: number): boolean => {
    const dropped = new Set<string>();
    for (let i = 0; i < cutIndex; i += 1) {
      const msg = tail[i];
      if (msg?.role !== "assistant" || !Array.isArray(msg.content)) continue;
      for (const part of msg.content) {
        if (part.type === "toolCall" && typeof part.id === "string" && part.id.length > 0) {
          dropped.add(part.id);
        }
      }
    }
    for (let i = cutIndex; i < tail.length; i += 1) {
      const msg = tail[i];
      if (msg?.role === "toolResult" && dropped.has(msg.toolCallId)) return true;
    }
    return false;
  };

  // 1) Multi-tool-call turn with interleaved user/system messages, stray toolResult
  //    without a call, out-of-order toolResult before its call, duplicate toolCallId,
  //    and empty toolCallId.
  const trickyTail: AgentMessage[] = [
    user("Turn 0 " + "u".repeat(2_000), 1),
    {
      // Stray toolResult with no matching toolCall anywhere in tail -> does NOT block cuts
      role: "toolResult",
      toolCallId: "stray-prior-call",
      toolName: "read_file",
      content: [{ type: "text", text: "stray result" }],
      isError: false,
      timestamp: 2,
    },
    {
      // Out-of-order toolResult appearing before its call -> does NOT block cuts after call
      role: "toolResult",
      toolCallId: "reordered-id",
      toolName: "read_file",
      content: [{ type: "text", text: "early result" }],
      isError: false,
      timestamp: 3,
    },
    {
      ...assistant(model, { timestamp: 4 }),
      content: [
        {
          type: "toolCall",
          id: "span-a",
          name: "write_file",
          arguments: { path: "a.ts", content: "a".repeat(8_000) },
        },
        {
          type: "toolCall",
          id: "span-b",
          name: "write_file",
          arguments: { path: "b.ts", content: "b".repeat(8_000) },
        },
        { type: "toolCall", id: "dup-id", name: "read_file", arguments: { path: "dup.ts" } },
        { type: "toolCall", id: "", name: "noop", arguments: {} },
      ],
      stopReason: "toolUse",
    },
    {
      role: "toolResult",
      toolCallId: "span-a",
      toolName: "write_file",
      content: [{ type: "text", text: "ok a" }],
      isError: false,
      timestamp: 5,
    },
    // Interleaved user turn BEFORE span-b resolves: cutting here would orphan span-b!
    user("Interleaved steering note " + "n".repeat(1_500), 6),
    { role: "system", content: "System update " + "s".repeat(2_000), timestamp: 7 },
    {
      role: "toolResult",
      toolCallId: "span-b",
      toolName: "write_file",
      content: [{ type: "text", text: "ok b" }],
      isError: false,
      timestamp: 8,
    },
    {
      ...assistant(model, { timestamp: 9 }),
      content: [
        { type: "toolCall", id: "dup-id", name: "read_file", arguments: { path: "dup2.ts" } },
        { type: "toolCall", id: "reordered-id", name: "read_file", arguments: { path: "r.ts" } },
      ],
      stopReason: "toolUse",
    },
    {
      role: "toolResult",
      toolCallId: "dup-id",
      toolName: "read_file",
      content: [{ type: "text", text: "dup result" }],
      isError: false,
      timestamp: 10,
    },
    // Clean turn boundary AFTER span-b and dup-id both finished
    user("Final clean question", 11),
    {
      ...assistant(model, { timestamp: 12 }),
      content: [{ type: "text", text: "Final answer." }],
      stopReason: "stop",
    },
  ];

  for (const retainsSystemUpdates of [false, true]) {
    const testModel = {
      contextWindow: 12_000,
      compat: retainsSystemUpdates ? { supportsMidConvoSystemMessages: true } : undefined,
    };
    const bounded = boundPreparationRetainedTail(
      {
        messagesToSummarize: [],
        turnPrefixMessages: [],
        retainedTail: trickyTail,
        isSplitTurn: false,
        fileOps: { read: new Set(), written: new Set(), edited: new Set() },
        settings: { ...DEFAULT_COMPACTION_SETTINGS, reserveTokens: 2_000, keepRecentTokens: 1_500 },
      },
      testModel,
    );
    const cutIndex = trickyTail.length - bounded.retainedTail.length;
    assert.ok(cutIndex > 0, "oversized tricky tail must advance cutIndex");
    assert.equal(
      refOrphansAt(trickyTail, cutIndex),
      false,
      "chosen cut must never orphan any toolResult",
    );
    // Must skip index 5 (interleaved user before span-b & dup-id) and land at index 10 ("Final clean question")
    assert.equal(bounded.retainedTail[0], trickyTail[10]);
    assert.equal(bounded.fileOps.written.has("a.ts"), true);
    assert.equal(bounded.fileOps.written.has("b.ts"), true);
    assert.equal(bounded.fileOps.read.has("dup.ts"), true);
  }

  // 2) Differential randomized test across 40 varied transcripts comparing retained tail
  //    invariants (no orphaned toolResults, exact fileOps, valid split-turn transitions).
  let seed = 0x5f3759df;
  const nextRand = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 0x100000000;
  };
  for (let trial = 0; trial < 40; trial += 1) {
    const tail: AgentMessage[] = [];
    const pendingIds: string[] = [];
    let ts = 1;
    const turns = 12 + Math.floor(nextRand() * 15);
    for (let t = 0; t < turns; t += 1) {
      tail.push(user(`u${t}: ${"x".repeat(200 + Math.floor(nextRand() * 600))}`, ts++));
      const callCount = Math.floor(nextRand() * 3);
      const calls: ToolCall[] = [];
      for (let c = 0; c < callCount; c += 1) {
        const id = `t${trial}_${t}_${c}`;
        calls.push({
          type: "toolCall",
          id,
          name: "write_file",
          arguments: {
            path: `f_${t}_${c}.ts`,
            content: "y".repeat(600 + Math.floor(nextRand() * 1_600)),
          },
        });
        pendingIds.push(id);
      }
      tail.push({
        ...assistant(model, { timestamp: ts++ }),
        content: calls.length > 0 ? calls : [{ type: "text", text: "ok ".repeat(50) }],
        stopReason: calls.length > 0 ? "toolUse" : "stop",
      });
      if (nextRand() < 0.25) {
        tail.push({ role: "system", content: "sys " + "s".repeat(400), timestamp: ts++ });
      }
      // Flush either all or a subset of pending tool results to create cross-turn spans
      const flushAll = t === turns - 1 || nextRand() < 0.7;
      const toFlush = flushAll
        ? pendingIds.splice(0)
        : pendingIds.splice(0, Math.min(1, pendingIds.length));
      for (const id of toFlush) {
        tail.push({
          role: "toolResult",
          toolCallId: id,
          toolName: "write_file",
          content: [{ type: "text", text: "z".repeat(400 + Math.floor(nextRand() * 800)) }],
          isError: false,
          timestamp: ts++,
        });
      }
    }
    const bounded = boundPreparationRetainedTail(
      {
        messagesToSummarize: [],
        turnPrefixMessages: [],
        retainedTail: tail,
        isSplitTurn: trial % 2 === 1,
        fileOps: { read: new Set(), written: new Set(), edited: new Set() },
        settings: { ...DEFAULT_COMPACTION_SETTINGS, reserveTokens: 4_000, keepRecentTokens: 2_000 },
      },
      {
        contextWindow: 16_000,
        compat: trial % 3 === 0 ? { supportsMidConvoSystemMessages: true } : undefined,
      },
    );
    const cutIndex = tail.length - bounded.retainedTail.length;
    assert.equal(
      refOrphansAt(tail, cutIndex),
      false,
      `trial ${trial} cut at ${cutIndex} must not orphan any toolResult`,
    );
    assert.deepEqual(bounded.retainedTail, tail.slice(cutIndex));
  }

  // 3) Bad-condition scale test: 400 turns (1,200 messages) bounds cleanly without orphaning.
  const largeTail: AgentMessage[] = [];
  let ts = 1_700_000_000_000;
  for (let i = 0; i < 400; i += 1) {
    const callId = `scale_${i}`;
    largeTail.push(
      user(`Question ${i}: ${"x".repeat(400)}`, ts++),
      {
        ...assistant(model, { timestamp: ts++ }),
        content: [
          {
            type: "toolCall",
            id: callId,
            name: "write_file",
            arguments: { path: `f_${i}.ts`, content: "y".repeat(2_000) },
          },
        ],
        stopReason: "toolUse",
      },
      {
        role: "toolResult",
        toolCallId: callId,
        toolName: "write_file",
        content: [{ type: "text", text: "z".repeat(2_000) }],
        isError: false,
        timestamp: ts++,
      },
    );
  }
  const scaled = boundPreparationRetainedTail(
    {
      messagesToSummarize: [],
      turnPrefixMessages: [],
      retainedTail: largeTail,
      isSplitTurn: false,
      fileOps: { read: new Set(), written: new Set(), edited: new Set() },
      settings: { ...DEFAULT_COMPACTION_SETTINGS, reserveTokens: 16_384, keepRecentTokens: 20_000 },
    },
    { contextWindow: 64_000 },
  );
  const scaledCut = largeTail.length - scaled.retainedTail.length;
  assert.ok(scaled.retainedTail.length > 0 && scaled.retainedTail.length < largeTail.length);
  assert.equal(refOrphansAt(largeTail, scaledCut), false);
  assert.equal(scaled.retainedTail[0]?.role, "user");
  assert.equal(scaled.messagesToSummarize.length, scaledCut);
});
