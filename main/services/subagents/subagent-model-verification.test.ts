import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import type { AgentEvent, AgentTool } from "@earendil-works/pi-agent-core";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import {
  accumulateSubagentRunUsage,
  adaptSubagentRunSnapshotV2ToV1,
  mergeMonotonicSubagentRunUsage,
  parseSubagentRunSnapshotV2,
  parseSubagentRunUsageSummaryV2,
  subagentRunSnapshotUpdateIsMonotonic,
  subagentRunUsageDeltaFromAssistantMessage,
  subagentRunUsageProgresses,
} from "../../../renderer/shared/subagent-runs.js";
import {
  BackgroundSubagentLifecycleV2,
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import { createSubagentRetryPreparationAdapterV2 } from "./subagent-retry-v2.js";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import {
  SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG,
  subagentResponseModelVerifyEnabled,
} from "./feature-flag.js";
import {
  parseSubagentModelResponseAliasesStrict,
  SubagentModelVerificationError,
  verifySubagentResponseModel,
} from "./subagent-model-verification.js";
import {
  matchesModelScopeGlob,
  parseSubagentModelSettingsStrict,
  planSubagentModel,
  subagentModelToolOptions,
  type SubagentModelCandidate,
  type SubagentModelPolicy,
} from "./subagent-model-selection.js";
import { runSubagentChild } from "./subagent-child-runner.js";
import type { SubagentRuntimeChild } from "./child-agent-runtime.js";

function assistantMessage(
  overrides: Partial<AssistantMessage> & { model?: string; text?: string } = {},
): AssistantMessage {
  const { text = "Done.", ...rest } = overrides;
  return {
    role: "assistant",
    content: [{ type: "text", text }],
    api: "anthropic-messages",
    provider: "anthropic",
    model: "claude-sonnet-4",
    usage: {
      input: 1_000,
      output: 250,
      cacheRead: 2_000,
      cacheWrite: 100,
      totalTokens: 3_350,
      cost: {
        input: 0.003,
        output: 0.00375,
        cacheRead: 0.0006,
        cacheWrite: 0.000375,
        total: 0.007725,
      },
    },
    stopReason: "stop",
    timestamp: 1_000,
    ...rest,
  };
}

function makeRuntime(providerId = "anthropic", modelId = "claude-sonnet-4"): ResolvedModelRuntime {
  const model = {
    id: modelId,
    name: modelId,
    api: "anthropic-messages" as const,
    provider: providerId,
    baseUrl: "https://api.anthropic.com",
    reasoning: true,
    input: ["text"] as ("text" | "image")[],
    cost: { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 },
    contextWindow: 200_000,
    maxTokens: 8_192,
  };
  return {
    provider: {
      id: providerId,
      label: providerId,
      kind: "builtin",
      enabled: true,
    } as unknown as ResolvedModelRuntime["provider"],
    model,
    models: {} as unknown as ResolvedModelRuntime["models"],
    headers: {},
    streams: {} as unknown as ResolvedModelRuntime["streams"],
    apiKey: "test-key",
  };
}

test("verifySubagentResponseModel accepts exact matches and exact aliases and fails closed on mismatch or missing model", () => {
  assert.deepEqual(
    verifySubagentResponseModel({
      expectedProviderId: "anthropic",
      expectedModelId: "claude-sonnet-4",
      observedModel: "claude-sonnet-4",
    }),
    { ok: true },
  );
  assert.deepEqual(
    verifySubagentResponseModel({
      expectedProviderId: "anthropic",
      expectedModelId: "claude-sonnet-4",
      observedModel: "anthropic/claude-sonnet-4",
    }),
    { ok: true },
  );
  // OpenRouter-style expectedModelId containing a slash allows exact leaf match.
  assert.deepEqual(
    verifySubagentResponseModel({
      expectedProviderId: "openrouter",
      expectedModelId: "anthropic/claude-sonnet-4",
      observedModel: "claude-sonnet-4",
    }),
    { ok: true },
  );
  // Exact case-sensitive alias match succeeds.
  assert.deepEqual(
    verifySubagentResponseModel({
      expectedProviderId: "anthropic",
      expectedModelId: "claude-sonnet-4",
      observedModel: "claude-sonnet-4-20250514",
      aliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
    }),
    { ok: true },
  );

  // Case-folding, substring, glob, and regex attempts fail closed.
  for (const observed of [
    "CLAUDE-SONNET-4",
    "claude-sonnet-4-mini",
    "claude-sonnet-*",
    "gpt-4.1-mini",
    "",
    "   ",
    undefined,
  ]) {
    const res = verifySubagentResponseModel({
      expectedProviderId: "anthropic",
      expectedModelId: "claude-sonnet-4",
      observedModel: observed,
      aliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
    });
    assert.equal(res.ok, false, `expected ${String(observed)} to fail closed`);
    if (!res.ok) {
      assert.equal(res.code, "model_verification_failed");
      assert.match(res.message, /response model verification failed/iu);
    }
  }

  // Control/bidi characters in observedModel are stripped and length is bounded.
  const injected = verifySubagentResponseModel({
    expectedProviderId: "anthropic",
    expectedModelId: "claude-sonnet-4",
    observedModel: `bad\u202e\n\x07${"x".repeat(300)}`,
  });
  assert.equal(injected.ok, false);
  if (!injected.ok) {
    assert.equal(injected.message.includes("\n"), false);
    assert.equal(injected.message.includes("\r"), false);
    assert.equal(injected.message.includes("\u0007"), false);
    assert.equal(injected.message.includes("\u202e"), false);
    assert.ok(injected.message.length < 400);
  }
});

test("parseSubagentModelResponseAliasesStrict rejects wildcards, invalid keys, and prototype keys", () => {
  assert.deepEqual(
    parseSubagentModelResponseAliasesStrict({
      "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"],
    }),
    { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
  );
  assert.throws(
    () => parseSubagentModelResponseAliasesStrict({ "anthropic/claude-sonnet-4": ["claude-*"] }),
    /wildcards/u,
  );
  assert.throws(
    () => parseSubagentModelResponseAliasesStrict({ "no-slash": ["x"] }),
    /provider\/model/u,
  );
  const protoObj = JSON.parse('{"__proto__":["evil"]}');
  assert.throws(() => parseSubagentModelResponseAliasesStrict(protoObj), /disallowed/u);
});

test("runSubagentChild aborts synchronously on mismatched response model BEFORE any tool executes or usage records", async () => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-c3-verify-"));
  let toolExecuted = false;
  let usageRecorded = 0;
  let cancelledWith: Error | undefined;
  let beforeToolDecision: unknown;

  const probeTool: AgentTool = {
    name: "read_file",
    label: "Read file",
    description: "Read file",
    parameters: { type: "object", properties: {} } as unknown as AgentTool["parameters"],
    execute: async () => {
      toolExecuted = true;
      return { content: [{ type: "text", text: "should never run" }], details: {} };
    },
  };

  try {
    const result = await runSubagentChild({
      authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
      groupId: "group-1",
      runtime: makeRuntime("anthropic", "claude-sonnet-4"),
      thinkingLevel: "off",
      workspaceRoot: dir,
      permission: "ask",
      inheritedCeiling: ["read_file"],
      context: { mode: "fresh", revisionHash: "a".repeat(64), messages: [] },
      request: { role: "scout", label: "Verify scout", task: "Inspect repo" },
      telemetry: {
        starting() {},
        running() {},
        turnStarted() {},
        toolStarted() {},
        textDelta() {},
        textReconciled() {},
        usage() {
          usageRecorded += 1;
        },
      },
      dependencies: {
        buildTools: async () => [probeTool],
        createChild: (input) => {
          const listeners = new Set<(event: AgentEvent) => void>();
          const fakeChild: SubagentRuntimeChild = {
            childId: "child-verify-1",
            sessionId: "session-verify-1",
            agent: {
              subscribe(fn: (event: AgentEvent) => void) {
                listeners.add(fn);
                return () => listeners.delete(fn);
              },
              steer() {},
            } as unknown as SubagentRuntimeChild["agent"],
            async prompt() {
              const wrongMsg = assistantMessage({
                model: "gpt-4o-mini-spoofed",
                stopReason: "toolUse",
                content: [{ type: "toolCall", id: "tc-1", name: "read_file", arguments: {} }],
              });
              for (const fn of listeners) {
                fn({ type: "message_end", message: wrongMsg } as AgentEvent);
              }
              // Immediately attempt tool execution on the same tick to test zero-race latch.
              beforeToolDecision = await input.beforeToolCall?.(
                {
                  toolCall: { type: "toolCall", id: "tc-1", name: "read_file", arguments: {} },
                  args: {},
                  context: {} as never,
                } as never,
                undefined,
              );
              if (!beforeToolDecision || !(beforeToolDecision as { block?: boolean }).block) {
                await probeTool.execute("tc-1", {}, undefined);
              }
              return { kind: "app_cancelled" as const, attempts: 1 };
            },
            cancel(reason) {
              cancelledWith = reason;
            },
          };
          return fakeChild;
        },
      },
    });

    assert.equal(toolExecuted, false, "tool must never execute after response-model mismatch");
    assert.equal(usageRecorded, 0, "mismatched turn must not record usage");
    assert.ok(cancelledWith instanceof SubagentModelVerificationError);
    assert.deepEqual(beforeToolDecision && (beforeToolDecision as { block?: boolean }).block, true);
    assert.equal(result.status, "failed");
    assert.match(result.warning ?? "", /response model verification failed/iu);
    assert.equal(result.usage, undefined);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("runSubagentChild accumulates numeric usage when response model matches or matches an exact alias, and respects kill switch", async () => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-c3-ok-"));
  try {
    const runWith = async (
      observedModel: string,
      responseModelVerification?: { enabled: boolean; aliases?: Record<string, readonly string[]> },
    ) =>
      runSubagentChild({
        authority: { generationId: "gen-1", chatId: "chat-1", workspaceId: "ws-1" },
        groupId: "group-1",
        runtime: makeRuntime("anthropic", "claude-sonnet-4"),
        thinkingLevel: "off",
        workspaceRoot: dir,
        permission: "ask",
        inheritedCeiling: ["read_file"],
        context: { mode: "fresh", revisionHash: "a".repeat(64), messages: [] },
        request: { role: "scout", label: "Usage scout", task: "Inspect repo" },
        responseModelVerification,
        dependencies: {
          buildTools: async () => [],
          createChild: () => {
            const listeners = new Set<(event: AgentEvent) => void>();
            return {
              childId: "child-ok-1",
              sessionId: "session-ok-1",
              agent: {
                subscribe(fn: (event: AgentEvent) => void) {
                  listeners.add(fn);
                  return () => listeners.delete(fn);
                },
                steer() {},
              } as unknown as SubagentRuntimeChild["agent"],
              async prompt() {
                const msg = assistantMessage({ model: observedModel, text: "All clear." });
                for (const fn of listeners) {
                  fn({
                    type: "message_end",
                    message: msg,
                  } as AgentEvent);
                }
                return { kind: "completed" as const, finalMessage: msg, attempts: 1 };
              },
              cancel() {},
            };
          },
        },
      });

    const aliasResult = await runWith("claude-sonnet-4-20250514", {
      enabled: true,
      aliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
    });
    assert.equal(aliasResult.status, "completed");
    assert.deepEqual(aliasResult.usage, {
      inputTokens: 1_000,
      outputTokens: 250,
      cacheReadTokens: 2_000,
      cacheWriteTokens: 100,
      turns: 1,
      estimatedCostUsd: 0.007725,
    });

    // Kill switch AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0 disables verification when no explicit override is set.
    assert.equal(
      subagentResponseModelVerifyEnabled({ [SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG]: "0" }),
      false,
    );
    const disabledResult = await runWith("different-model", { enabled: false });
    assert.equal(disabledResult.status, "completed");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("matchesModelScopeGlob is linear-time (no ReDoS) and treats regex metacharacters literally", () => {
  assert.equal(matchesModelScopeGlob("anthropic/claude-*", "anthropic/claude-sonnet-4"), true);
  assert.equal(matchesModelScopeGlob("anthropic/claude-*", "openai/gpt-5"), false);
  // Regex metacharacters like `.`, `+`, `(`, `[` are literal, not regex syntax.
  assert.equal(matchesModelScopeGlob("openai/gpt-4.1", "openai/gpt-4x1"), false);
  assert.equal(matchesModelScopeGlob("openai/gpt-4.1", "openai/gpt-4.1"), true);
  assert.equal(matchesModelScopeGlob("a+b[0](x)*", "a+b[0](x)tail"), true);
  assert.equal(matchesModelScopeGlob("a+b[0](x)*", "aab0xtail"), false);

  // Adversarial backtracking input completes in milliseconds.
  const evilPattern = `${"*a".repeat(80)}b`;
  const evilValue = `${"a".repeat(400)}c`;
  const start = performance.now();
  assert.equal(matchesModelScopeGlob(evilPattern, evilValue), false);
  assert.ok(performance.now() - start < 50, "glob matcher must stay linear-time");
});

test("planSubagentModel enforces modelScope (globs, inherit, slider, strict), customAgents overrides, and overridesAllowed immunity", () => {
  const candidates: SubagentModelCandidate[] = [
    {
      providerId: "anthropic",
      providerLabel: "Anthropic",
      modelId: "claude-sonnet-4",
      modelLabel: "Claude Sonnet 4",
    },
    {
      providerId: "anthropic",
      providerLabel: "Anthropic",
      modelId: "claude-haiku-4",
      modelLabel: "Claude Haiku 4",
    },
    {
      providerId: "openai",
      providerLabel: "OpenAI",
      modelId: "gpt-4.1-mini",
      modelLabel: "GPT-4.1 Mini",
    },
  ];
  const basePolicy: SubagentModelPolicy = {
    parent: {
      providerId: "anthropic",
      providerLabel: "Anthropic",
      modelId: "claude-sonnet-4",
      modelLabel: "Claude Sonnet 4",
      effort: "medium",
    },
    candidates,
    overridesAllowed: true,
    sliderModels: ["openai/gpt-4.1-mini"],
  };

  // Custom agent override takes precedence over role default and global default.
  const customSelected = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        defaultModel: "anthropic/claude-haiku-4",
        roles: { reviewer: { model: "anthropic/claude-haiku-4" } },
        customAgents: {
          "security-auditor": { model: "openai/gpt-4.1-mini", effort: "high", locked: true },
        },
      },
    },
    { role: "reviewer", customAgentName: "security-auditor" },
  );
  assert.equal(customSelected.ok, true);
  if (customSelected.ok) {
    assert.equal(customSelected.value.candidate.modelId, "gpt-4.1-mini");
    assert.equal(customSelected.value.effort, "high");
  }

  // Locked custom agent ignores parent override and stays on its locked model.
  const lockedIgnored = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        customAgents: {
          "security-auditor": { model: "openai/gpt-4.1-mini", locked: true },
        },
      },
    },
    { role: "reviewer", customAgentName: "security-auditor", model: "anthropic/claude-haiku-4" },
  );
  assert.equal(lockedIgnored.ok, true);
  if (lockedIgnored.ok) {
    assert.equal(lockedIgnored.value.candidate.modelId, "gpt-4.1-mini");
    assert.equal(lockedIgnored.value.modelSource, "role_locked");
  }

  // An effort-only custom-agent override NEVER unlocks or drops a locked base role (#180-3).
  const baseLockPreserved = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        roles: {
          implementer: { model: "anthropic/claude-haiku-4", locked: true },
        },
        customAgents: {
          "my-impl": { effort: "low" },
        },
      },
    },
    {
      role: "implementer",
      customAgentName: "my-impl",
      model: "anthropic/claude-sonnet-4",
    },
  );
  assert.equal(baseLockPreserved.ok, true);
  if (baseLockPreserved.ok) {
    assert.equal(baseLockPreserved.value.candidate.modelId, "claude-haiku-4");
    assert.equal(baseLockPreserved.value.effort, "low");
    assert.equal(baseLockPreserved.value.modelSource, "role_locked");
  }

  // "slider" token allows sliderModels while rejecting others.
  const sliderSelected = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        modelScope: { mode: "selected", patterns: ["slider"], strict: true },
      },
    },
    { role: "scout", model: "openai/gpt-4.1-mini" },
  );
  assert.equal(sliderSelected.ok, true);
  if (sliderSelected.ok) {
    assert.equal(sliderSelected.value.candidate.modelId, "gpt-4.1-mini");
  }

  // strict: true fails closed even when inheriting parent model if parent isn't in scope!
  const strictInherited = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        modelScope: { mode: "selected", patterns: ["openai/*"], strict: true },
      },
    },
    { role: "scout" },
  );
  assert.equal(strictInherited.ok, false);
  if (!strictInherited.ok) {
    assert.match(strictInherited.error, /strict|scope|allowed/iu);
  }

  // Adding "inherit" allows the inherited parent model even in strict mode.
  const inheritStrict = planSubagentModel(
    {
      ...basePolicy,
      settings: {
        modelScope: { mode: "selected", patterns: ["openai/*", "inherit"], strict: true },
      },
    },
    { role: "scout" },
  );
  assert.equal(inheritStrict.ok, true);
  if (inheritStrict.ok) {
    assert.equal(inheritStrict.value.candidate.modelId, "claude-sonnet-4");
  }

  // overridesAllowed: false remains strictly immune (Bot/Assistant).
  const botLocked = planSubagentModel(
    {
      ...basePolicy,
      overridesAllowed: false,
      settings: {
        modelScope: { mode: "selected", patterns: ["openai/*"], strict: true },
        customAgents: { "security-auditor": { model: "openai/gpt-4.1-mini" } },
      },
    },
    { role: "reviewer", customAgentName: "security-auditor" },
  );
  assert.equal(botLocked.ok, true);
  if (botLocked.ok) {
    assert.equal(botLocked.value.candidate.modelId, "claude-sonnet-4");
  }
});

test("parseSubagentModelSettingsStrict validates C3 schema strictly", () => {
  const valid = parseSubagentModelSettingsStrict({
    defaultModel: "anthropic/claude-haiku-4",
    defaultEffort: "low",
    allowCostlierModels: true,
    roles: { scout: { model: "anthropic/claude-haiku-4", locked: true } },
    customAgents: { "security-auditor": { model: "openai/gpt-4.1-mini", effort: "high" } },
    modelScope: {
      mode: "selected",
      patterns: ["anthropic/claude-*", "inherit", "slider"],
      strict: true,
    },
    verifyResponseModel: false,
    modelResponseAliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
  });
  assert.ok(valid);
  assert.equal(valid.modelScope?.strict, true);
  assert.equal(valid.verifyResponseModel, false);
  assert.deepEqual(valid.customAgents?.["security-auditor"], {
    model: "openai/gpt-4.1-mini",
    effort: "high",
  });

  assert.throws(() => parseSubagentModelSettingsStrict({ unknownKey: 1 }), /unknown keys/u);
  assert.throws(
    () => parseSubagentModelSettingsStrict({ modelScope: { mode: "bogus" } }),
    /modelScope\.mode/u,
  );
  assert.throws(
    () => parseSubagentModelSettingsStrict({ customAgents: { "../evil": { model: "a/b" } } }),
    /Invalid custom agent/u,
  );
});

test("SubagentRunUsageSummaryV2 rejects malformed numbers/extra keys, progresses monotonically, and strips on V1 adaptation", () => {
  assert.equal(
    parseSubagentRunUsageSummaryV2({
      inputTokens: 100,
      outputTokens: 50,
      cacheReadTokens: 20,
      cacheWriteTokens: 10,
      turns: 1,
      estimatedCostUsd: 0.004,
    })?.turns,
    1,
  );

  for (const bad of [
    {
      inputTokens: -1,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: 0,
    },
    {
      inputTokens: 1.5,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: 0,
    },
    {
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: Number.NaN,
    },
    {
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: Number.POSITIVE_INFINITY,
    },
    {
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: -0,
    },
    {
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 0,
      estimatedCostUsd: 0,
      extra: 1,
    },
  ]) {
    assert.equal(parseSubagentRunUsageSummaryV2(bad), undefined);
  }

  const delta = subagentRunUsageDeltaFromAssistantMessage(assistantMessage())!;
  const first = accumulateSubagentRunUsage(undefined, delta);
  const second = accumulateSubagentRunUsage(first, delta);
  assert.ok(first && second);
  assert.equal(second.inputTokens, first.inputTokens * 2);
  assert.equal(second.turns, 2);
  assert.equal(subagentRunUsageProgresses(first, second), true);
  assert.equal(subagentRunUsageProgresses(second, first), false);

  const v2Snap = parseSubagentRunSnapshotV2({
    version: 2,
    runId: "run-usage-1",
    groupId: "group-1",
    generationId: "gen-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    childId: "child-1",
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    role: "scout",
    label: "Usage check",
    taskPreview: "Check usage",
    state: "completed",
    revision: 2,
    startedAt: 1_000,
    updatedAt: 2_000,
    finishedAt: 2_000,
    modelId: "claude-sonnet-4",
    turns: 1,
    tools: 0,
    tokens: 3_350,
    warnings: [],
    usage: first,
  });
  assert.ok(v2Snap?.usage);
  const v1Snap = adaptSubagentRunSnapshotV2ToV1(v2Snap!);
  assert.ok(v1Snap);
  assert.equal("usage" in v1Snap, false, "V1 projection must strip V2 usage");
});

test("subagentModelToolOptions exposes model choice when strict modelScope allows a single non-parent model (#181-2)", () => {
  const haiku: SubagentModelCandidate = {
    providerId: "anthropic",
    providerLabel: "Anthropic",
    modelId: "claude-haiku-4",
    modelLabel: "Claude Haiku 4",
  };
  const parent = {
    providerId: "openai",
    providerLabel: "OpenAI",
    modelId: "gpt-5",
    modelLabel: "GPT-5",
    effort: "medium" as const,
  };
  const strictSingleNonParent = subagentModelToolOptions({
    parent,
    candidates: [haiku],
    overridesAllowed: true,
    settings: {
      modelScope: { mode: "selected", patterns: ["anthropic/claude-haiku-4"], strict: true },
    },
  });
  assert.ok(strictSingleNonParent);
  assert.deepEqual(
    strictSingleNonParent.models.map((m) => `${m.providerId}/${m.modelId}`),
    ["anthropic/claude-haiku-4"],
  );

  // Parent-only still hides the model option.
  assert.equal(
    subagentModelToolOptions({
      parent,
      candidates: [],
      overridesAllowed: true,
      settings: {
        modelScope: { mode: "selected", patterns: ["inherit"], strict: true },
      },
    }),
    undefined,
  );
});

test("BackgroundSubagentLifecycleV2.complete merges usage monotonically over prior snapshot usage (#181-4)", async () => {
  const runs = new Map<string, BackgroundSubagentRunV2>();
  const store: BackgroundSubagentStoreV2 = {
    async get(runId) {
      const existing = runs.get(runId);
      return existing ? structuredClone(existing) : null;
    },
    async put(run, expectedRevision) {
      const existing = runs.get(run.snapshot.runId);
      if (
        expectedRevision === null
          ? existing !== undefined
          : existing?.snapshot.revision !== expectedRevision
      ) {
        return false;
      }
      runs.set(run.snapshot.runId, structuredClone(run));
      return true;
    },
    async list() {
      return [...runs.values()].map((r) => structuredClone(r));
    },
  };
  let clock = 1_000;
  const lifecycle = new BackgroundSubagentLifecycleV2(store, {}, () => (clock += 100));
  const authority = createSubagentAuthorityV2({
    grantId: "grant-mono-1",
    treeRootId: "run-mono-1",
    runId: "run-mono-1",
    depth: 1,
    authorityRevision: 1,
    generationId: "gen-mono-1",
    chatId: "chat-mono-1",
    workspaceId: "ws-mono-1",
    workspaceRevision: "rev-1",
    ownerDocumentId: "doc-1",
    providerFingerprint: "p-1",
    modelFingerprint: "m-1",
    contextRevision: "ctx-1",
    execution: "background",
    context: "fresh",
    thinkingLevel: "off",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [],
    },
    budgets: {
      maxLaunches: 4,
      maxDepth: 2,
      maxActive: 2,
      maxQueued: 4,
      maxTurns: 8,
      maxToolCalls: 24,
      maxOutputChars: 32_000,
      maxTokens: 100_000,
      maxNetworkOperations: 1,
      deadlineMs: 60_000,
    },
    expiresAt: 100_000,
  });
  const initialSnapshot = parseSubagentRunSnapshotV2({
    version: 2,
    runId: "run-mono-1",
    groupId: "group-mono-1",
    generationId: "gen-mono-1",
    chatId: "chat-mono-1",
    workspaceId: "ws-mono-1",
    childId: "child-mono-1",
    depth: 1,
    execution: "background",
    context: "fresh",
    authorityRevision: 1,
    role: "scout",
    label: "Mono usage",
    taskPreview: "Check usage monotonicity",
    state: "queued",
    revision: 1,
    startedAt: 1_000,
    updatedAt: 1_000,
    modelId: "claude-sonnet-4",
    turns: 2,
    tools: 0,
    tokens: 5_000,
    warnings: [],
    usage: {
      inputTokens: 3_000,
      outputTokens: 1_000,
      cacheReadTokens: 1_000,
      cacheWriteTokens: 0,
      turns: 2,
      estimatedCostUsd: 0.05,
    },
  })!;
  await lifecycle.accept({
    authority,
    snapshot: initialSnapshot,
    task: "Check usage monotonicity",
  });
  const proof = (rev: number) => ({
    version: 2,
    action: "status",
    runId: "run-mono-1",
    chatId: "chat-mono-1",
    workspaceId: "ws-mono-1",
    authorityRevision: 1,
    expectedRevision: rev,
  });
  const starting = await lifecycle.transition(proof(1), "starting", "Starting");
  const running = await lifecycle.transition(
    proof(starting.snapshot.revision),
    "running",
    "Running",
  );
  // Terminal usage reports smaller inputTokens and omits estimatedCostUsd -> must merge monotonically.
  const completed = await lifecycle.complete(proof(running.snapshot.revision), "completed", {
    usage: {
      inputTokens: 1_000,
      outputTokens: 1_500,
      cacheReadTokens: 500,
      cacheWriteTokens: 200,
      turns: 1,
    },
  });
  assert.deepEqual(completed.snapshot.usage, {
    inputTokens: 3_000,
    outputTokens: 1_500,
    cacheReadTokens: 1_000,
    cacheWriteTokens: 200,
    turns: 2,
    estimatedCostUsd: 0.05,
  });
  assert.equal(subagentRunSnapshotUpdateIsMonotonic(running.snapshot, completed.snapshot), true);
  assert.deepEqual(
    mergeMonotonicSubagentRunUsage(initialSnapshot.usage, {
      inputTokens: 10,
      outputTokens: 20,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      turns: 1,
    }),
    initialSnapshot.usage,
  );
});

test("background retry/resume and foreground retry propagate responseModelVerification, providerId/thinkingLevel, and usage (#181-3)", async () => {
  const dir = mkdtempSync(join(tmpdir(), "aiden-c3-retry-verify-"));
  try {
    const verification = {
      enabled: true as const,
      aliases: { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] },
    };
    const runtime = makeRuntime("anthropic", "claude-sonnet-4");
    const workspace = {
      id: "ws-1",
      name: "Core",
      folderPath: dir,
      permission: "ask" as const,
      createdAt: 1_000,
      updatedAt: 1_000,
    };

    // 1. Background retry propagates responseModelVerification + snapshot providerId/thinkingLevel.
    let capturedLaunch:
      | Parameters<Parameters<typeof createBackgroundRetryResumeAdapter>[0]["launch"]>[0]
      | undefined;
    const bgAdapter = createBackgroundRetryResumeAdapter({
      getChat: async () => ({
        id: "chat-1",
        workspaceId: "ws-1",
        providerId: "anthropic",
        model: "claude-sonnet-4",
        thinkingLevel: "high",
      }),
      getWorkspace: async () => workspace,
      validateWorkspace: async () => undefined,
      resolveRuntime: async () => runtime,
      launch: async (launchInput) => {
        capturedLaunch = launchInput;
      },
      resolveResponseModelVerification: async () => verification,
      now: () => 5_000,
    });
    const priorAuthority = createSubagentAuthorityV2({
      grantId: "grant-prior-1",
      treeRootId: "tree-prior-1",
      runId: "run-prior-1",
      depth: 1,
      authorityRevision: 1,
      generationId: "gen-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      workspaceRevision: "rev-1",
      ownerDocumentId: "doc-1",
      providerFingerprint: "p-1",
      modelFingerprint: "m-1",
      contextRevision: "ctx-1",
      execution: "background",
      context: "fresh",
      thinkingLevel: "high",
      capabilities: {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: false,
        delegation: false,
        mcp: [],
      },
      budgets: {
        maxLaunches: 4,
        maxDepth: 2,
        maxActive: 2,
        maxQueued: 4,
        maxTurns: 8,
        maxToolCalls: 24,
        maxOutputChars: 32_000,
        maxTokens: 100_000,
        maxNetworkOperations: 1,
        deadlineMs: 60_000,
      },
      expiresAt: 100_000,
    });
    const priorSnapshot = parseSubagentRunSnapshotV2({
      version: 2,
      runId: "run-prior-1",
      groupId: "group-1",
      generationId: "gen-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      childId: "child-1",
      depth: 1,
      execution: "background",
      context: "fresh",
      authorityRevision: 1,
      role: "scout",
      label: "Scout prior",
      taskPreview: "Inspect auth",
      state: "failed",
      revision: 3,
      startedAt: 1_000,
      updatedAt: 2_000,
      finishedAt: 2_000,
      modelId: "claude-sonnet-4",
      turns: 1,
      tools: 0,
      tokens: 100,
      warnings: [],
    })!;
    await bgAdapter.retry({
      scope: { chatId: "chat-1", workspaceId: "ws-1" },
      prior: {
        version: 2,
        manifest: {
          version: 2,
          execution: "background",
          context: "fresh",
          reusableAuthority: false,
          acceptedAt: 1_000,
          task: "Inspect auth",
          authority: priorAuthority,
        },
        snapshot: priorSnapshot,
        events: [{ sequence: 1, at: 1_000, kind: "accepted", state: "queued" }],
        steering: [],
        waitCount: 0,
        waitedMs: 0,
      },
    });
    assert.ok(capturedLaunch);
    assert.deepEqual(capturedLaunch.execution.responseModelVerification, verification);
    assert.equal(capturedLaunch.prepared.snapshot.providerId, "anthropic");
    assert.equal(capturedLaunch.prepared.snapshot.thinkingLevel, "high");

    // 2. Foreground retry propagates responseModelVerification and persists terminal result.usage.
    const fgSnapshots: Array<ReturnType<typeof parseSubagentRunSnapshotV2>> = [];
    let capturedFgVerify: unknown;
    const fgAdapter = createSubagentRetryPreparationAdapterV2({
      store: {
        selection: "v2",
        reserveRun: async () => undefined,
        releaseRunReservation: () => undefined,
        upsert: async (snap) => {
          fgSnapshots.push(snap);
        },
      },
      control: {
        update: (_runId, snap) => snap,
      },
      getChat: async () => ({
        id: "chat-1",
        workspaceId: "ws-1",
        providerId: "anthropic",
        model: "claude-sonnet-4",
        thinkingLevel: "medium",
      }),
      getWorkspace: async () => workspace,
      validateWorkspace: async () => undefined,
      resolveRuntime: async () => runtime,
      resolveResponseModelVerification: async () => verification,
      runChild: async (childInput) => {
        capturedFgVerify = childInput.responseModelVerification;
        return {
          role: "scout",
          label: "Scout prior",
          status: "completed",
          summary: "Retry done",
          usage: {
            inputTokens: 900,
            outputTokens: 100,
            cacheReadTokens: 300,
            cacheWriteTokens: 0,
            turns: 1,
            estimatedCostUsd: 0.004,
          },
        };
      },
      now: () => 5_000,
    });
    const fgSource = parseSubagentRunSnapshotV2({
      ...priorSnapshot,
      runId: "run-fg-prior-1",
      execution: "foreground",
    })!;
    const prepared = await fgAdapter({
      source: fgSource,
      retryOfRunId: fgSource.runId,
      owner: {
        chatId: "chat-1",
        workspaceId: "ws-1",
        ownerDocumentId: "doc-1",
        authorityRevision: 1,
      },
      runId: "run-fg-retry-1",
      childId: "child-fg-retry-1",
      groupId: "group-fg-retry-1",
    });
    prepared.start(new AbortController().signal);
    await new Promise((resolve) => setTimeout(resolve, 40));
    await prepared.registration.settle();
    assert.deepEqual(capturedFgVerify, verification);
    const finalFg = fgSnapshots[fgSnapshots.length - 1];
    assert.equal(finalFg?.state, "completed");
    assert.deepEqual(finalFg?.usage, {
      inputTokens: 900,
      outputTokens: 100,
      cacheReadTokens: 300,
      cacheWriteTokens: 0,
      turns: 1,
      estimatedCostUsd: 0.004,
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
