import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type {
  AgentEvent,
  AgentTool,
  BeforeToolCallContext,
  BeforeToolCallResult,
} from "@earendil-works/pi-agent-core";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import {
  SUBAGENT_V2_FEATURE_FLAG,
  SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG,
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import {
  MAX_SUBAGENT_TOOL_RESULT_CHARS,
  parseSubagentToolRequest,
  type SubagentTaskResult,
} from "./contracts.js";
import { createSubagentTool } from "./subagent-tool.js";
import {
  createSubagentStructuredOutputCollector,
  formatBackgroundStructuredReport,
  redactStructuredOutputValue,
  SUBMIT_RESULT_TOOL_NAME,
  subagentOutputSchemaDigest,
  SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES,
  validateAndFreezeSubagentOutputSchema,
} from "./subagent-structured-output.js";
import { runSubagentChild } from "./subagent-child-runner.js";
import { SubagentSupervisor } from "./subagent-supervisor-core.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import {
  parseBackgroundSubagentRunV2,
  projectBackgroundTerminalReportV2,
  type BackgroundSubagentRunV2,
  type BackgroundSubagentStoreV2,
} from "./background-lifecycle-v2.js";
import {
  sanitizeSubagentSnapshotText,
  sanitizeSubagentText,
} from "../../../renderer/shared/subagent-safe-text.js";
import { createBackgroundSubagentRuntimeV2 } from "./background-subagent-runtime-core.js";
import { buildSubagentNoticeCard, buildSubagentNoticeText } from "./background-subagent-notices.js";
import { createBackgroundRetryResumeAdapter } from "./background-retry-resume-v2.js";
import { createSubagentBackgroundBridge } from "./subagent-background-bridge.js";
import { createForegroundSubagentPersistenceV2 } from "./subagent-foreground-persistence-v2.js";
import {
  createSubagentRunStoreV2,
  parseMutableSubagentPrivateRunManifestV2,
} from "./subagent-run-store-v2-core.js";
import { createSubagentRunStoreDispatcher } from "./subagent-run-store-dispatcher.js";
import type {
  SubagentRunStoreStorage,
  SubagentRunStoreGeneration,
} from "./subagent-run-store-io.js";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import type { SubagentRuntimeChild } from "./child-agent-runtime.js";

function makeTestRuntime(): ResolvedModelRuntime {
  return {
    provider: {
      id: "openai",
      name: "OpenAI",
      api: "openai-responses",
      deployment: "hosted",
      baseUrl: "https://api.openai.com/v1",
      authType: "apiKey",
      models: [],
    },
    model: {
      id: "gpt-4.1-mini",
      name: "GPT-4.1 mini",
      provider: "openai",
      api: "openai-responses",
      baseUrl: "https://api.openai.com/v1",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 128_000,
      maxTokens: 4_096,
    },
    apiKey: "test-key",
  } as unknown as ResolvedModelRuntime;
}

function makeAuthority(overrides: Partial<Parameters<typeof createSubagentAuthorityV2>[0]> = {}) {
  const runId = overrides.runId ?? "run-1";
  return createSubagentAuthorityV2({
    grantId: "grant-1",
    treeRootId: overrides.treeRootId ?? runId,
    runId,
    depth: 1,
    authorityRevision: 1,
    generationId: "gen-1",
    chatId: "chat-1",
    workspaceId: "ws-1",
    workspaceRevision: "ws-rev-1",
    ownerDocumentId: "doc-1",
    providerFingerprint: "prov-fp-1",
    modelFingerprint: "model-fp-1",
    contextRevision: "ctx-rev-1",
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
      deadlineMs: 60_000,
      maxTurns: 24,
      maxToolCalls: 32,
      maxOutputChars: 32_000,
      maxTokens: 128_000,
      maxLaunches: 8,
      maxDepth: 2,
      maxActive: 2,
      maxQueued: 8,
      maxNetworkOperations: 4,
    },
    expiresAt: Date.now() + 300_000,
    ...overrides,
  });
}

function makeSnapshot(
  authority: ReturnType<typeof makeAuthority>,
  overrides: Partial<SubagentRunSnapshotV2> = {},
): SubagentRunSnapshotV2 {
  return {
    version: 2,
    runId: authority.runId,
    groupId: "group-1",
    generationId: authority.generationId,
    chatId: authority.chatId,
    workspaceId: authority.workspaceId,
    childId: "child-1",
    depth: authority.depth,
    execution: authority.execution,
    context: authority.context,
    authorityRevision: authority.authorityRevision,
    role: "reviewer",
    label: "Schema Reviewer",
    taskPreview: "Return structured verdict",
    state: "queued",
    activity: "Queued",
    revision: 1,
    startedAt: 1_000,
    updatedAt: 1_000,
    modelId: "gpt-4.1-mini",
    turns: 0,
    tools: 0,
    tokens: 0,
    warnings: [],
    ...overrides,
  };
}

class MemoryBackgroundStore implements BackgroundSubagentStoreV2 {
  private readonly records = new Map<string, BackgroundSubagentRunV2>();
  async get(runId: string): Promise<BackgroundSubagentRunV2 | null> {
    const found = this.records.get(runId);
    return found ? structuredClone(found) : null;
  }
  async put(run: BackgroundSubagentRunV2, expectedRevision: number | null): Promise<boolean> {
    const parsed = parseBackgroundSubagentRunV2(run);
    if (!parsed) throw new Error("Invalid background record.");
    const current = this.records.get(parsed.snapshot.runId);
    if (expectedRevision === null) {
      if (current) return false;
    } else if (!current || current.snapshot.revision !== expectedRevision) {
      return false;
    }
    this.records.set(parsed.snapshot.runId, structuredClone(parsed));
    return true;
  }
  async list(): Promise<BackgroundSubagentRunV2[]> {
    return [...this.records.values()].map((r) => structuredClone(r));
  }
}

function makeMemoryV2Storage(): {
  readonly storage: SubagentRunStoreStorage;
  rawText: () => string | undefined;
} {
  let contents: Buffer | undefined;
  let generation = 0;
  const genToken = (): SubagentRunStoreGeneration =>
    contents === undefined ? "missing" : `gen-${generation}`;
  const storage: SubagentRunStoreStorage = {
    async cleanup() {
      return true;
    },
    async stat() {
      if (contents === undefined) return { status: "missing", generation: "missing" };
      return { status: "data", generation: genToken() };
    },
    async read() {
      if (contents === undefined) return { status: "missing", generation: "missing" };
      return { status: "data", generation: genToken(), contents: Buffer.from(contents) };
    },
    async write(expected, nextContents) {
      if (expected !== genToken()) {
        throw new Error("Unexpected generation mismatch.");
      }
      contents = Buffer.from(nextContents, "utf8");
      generation += 1;
      return genToken();
    },
    async syncDirectory() {},
    async close() {},
  };
  return {
    storage,
    rawText: () => contents?.toString("utf8"),
  };
}

function makeAssistantMessage(
  text: string,
  stopReason: AssistantMessage["stopReason"] = "stop",
): AssistantMessage {
  return {
    role: "assistant",
    content: [{ type: "text", text }],
    api: "openai-responses",
    provider: "openai",
    model: "gpt-4.1-mini",
    usage: {
      input: 10,
      output: 10,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 20,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason,
    timestamp: Date.now(),
  };
}

const VERDICT_SCHEMA = {
  type: "object",
  additionalProperties: false,
  required: ["verdict", "issues"],
  properties: {
    verdict: { type: "string", enum: ["approve", "reject"] },
    issues: {
      type: "array",
      items: { $ref: "#/$defs/issue" },
    },
    note: { type: "string" },
  },
  $defs: {
    issue: {
      type: "object",
      additionalProperties: false,
      required: ["file", "message"],
      properties: {
        file: { type: "string" },
        message: { type: "string" },
      },
    },
  },
};

describe("Slice B1: ReDoS-safe structured output (outputSchema + submit_result)", () => {
  it("validates schemas via result-schema.ts, deep-freezes against caller mutation, rejects ReDoS/external refs/over-cost/hostile JS inputs, and enforces rollback flags", () => {
    assert.equal(subagentStructuredOutputEnabled({}), true);
    assert.equal(
      subagentStructuredOutputEnabled({ [SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG]: "0" }),
      false,
    );
    assert.equal(subagentStructuredOutputEnabled({ [SUBAGENT_V2_FEATURE_FLAG]: "0" }), false);

    // Caller mutation after parseSubagentToolRequest must NOT swap the validated schema.
    const mutableSchema: Record<string, unknown> = structuredClone(VERDICT_SCHEMA);
    const parsed = parseSubagentToolRequest({
      tasks: [
        {
          role: "reviewer",
          label: "Review diff",
          task: "Audit the diff",
          outputSchema: mutableSchema,
        },
      ],
    });
    const frozenSchema = parsed.tasks[0]!.outputSchema!;
    assert.ok(Object.isFrozen(frozenSchema));
    mutableSchema.required = [];
    assert.deepEqual((frozenSchema as { required: string[] }).required, ["verdict", "issues"]);

    // Reject regex keywords (`pattern`, `patternProperties`).
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          type: "object",
          properties: { id: { type: "string", pattern: "^(a+)+$" } },
        }),
      /pattern/iu,
    );
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          type: "object",
          patternProperties: { "^x-": { type: "string" } },
        }),
      /patternProperties/iu,
    );

    // Reject external $ref and looping $ref.
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          $ref: "https://evil.example/schema.json",
        }),
      /only refer to/iu,
    );
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          $defs: { a: { $ref: "#/$defs/b" }, b: { $ref: "#/$defs/a" } },
          $ref: "#/$defs/a",
        }),
      /loop/iu,
    );

    // Reject > 16 KiB schema and exponential anyOf x $defs cost bomb.
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          type: "object",
          description: "x".repeat(17 * 1024),
        }),
      /larger than 16 KB/iu,
    );
    const bombDefs: Record<string, unknown> = {
      d0: { type: "string" },
    };
    for (let i = 1; i <= 15; i += 1) {
      bombDefs[`d${i}`] = { anyOf: [{ $ref: `#/$defs/d${i - 1}` }, { $ref: `#/$defs/d${i - 1}` }] };
    }
    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          $defs: bombDefs,
          $ref: "#/$defs/d15",
        }),
      /too long to check/iu,
    );

    // Reject hostile JS objects: cycles, getters, proxies, non-finite numbers, prototype keys.
    const cyclic: Record<string, unknown> = { type: "object" };
    cyclic.self = cyclic;
    assert.throws(() => validateAndFreezeSubagentOutputSchema(cyclic), /circular/iu);

    const withGetter = Object.defineProperty({ type: "object" }, "properties", {
      enumerable: true,
      get() {
        return {};
      },
    });
    assert.throws(() => validateAndFreezeSubagentOutputSchema(withGetter), /getter|accessor/iu);

    const proxied = new Proxy({ type: "object" }, {});
    assert.throws(() => validateAndFreezeSubagentOutputSchema(proxied), /proxy/iu);

    assert.throws(
      () =>
        validateAndFreezeSubagentOutputSchema({
          type: "number",
          maximum: Number.POSITIVE_INFINITY,
        }),
      /NaN or Infinity/iu,
    );

    const protoKeySchema = JSON.parse('{"type":"object","__proto__":{"polluted":true}}');
    assert.throws(
      () => validateAndFreezeSubagentOutputSchema(protoKeySchema),
      /reserved property/iu,
    );

    // Rollback env flag fails closed at parseSubagentToolRequest.
    const previous = process.env[SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG];
    try {
      process.env[SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG] = "0";
      assert.throws(
        () =>
          parseSubagentToolRequest({
            tasks: [
              {
                role: "scout",
                label: "Scout",
                task: "Inspect",
                outputSchema: VERDICT_SCHEMA,
              },
            ],
          }),
        /unavailable/iu,
      );
    } finally {
      if (previous === undefined) delete process.env[SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG];
      else process.env[SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG] = previous;
    }

    // Explicit allowStructuredOutput: false (e.g. Bots / depth-2) rejects fail-closed.
    assert.throws(
      () =>
        parseSubagentToolRequest(
          {
            tasks: [{ role: "scout", label: "S", task: "T", outputSchema: VERDICT_SCHEMA }],
          },
          { allowStructuredOutput: false },
        ),
      /unavailable/iu,
    );
  });

  it("hardens submit_result against hostile JS payloads, supports self-correction with newest-valid-wins, redacts nested secrets/keys/bidi, and enforces post-redaction 64 KiB cap", () => {
    const collector = createSubagentStructuredOutputCollector({
      type: "object",
      additionalProperties: true,
      required: ["status", "data"],
      properties: {
        status: { type: "string", enum: ["ok", "fail"] },
        data: { type: "object" },
      },
    });

    // Reject extra top-level keys on submit_result params.
    const extraKey = collector.submit({ result: { status: "ok", data: {} }, extra: 1 });
    assert.equal(extraKey.ok, false);
    assert.equal(collector.status, "invalid");

    // Reject cycle, BigInt, function, symbol, getter, Proxy, NaN, prototype-pollution keys cleanly (never throws).
    const cyc: Record<string, unknown> = { status: "ok", data: {} };
    cyc.loop = cyc;
    assert.equal(collector.submit({ result: cyc }).ok, false);
    assert.equal(collector.submit({ result: { status: "ok", data: { n: 1n } } }).ok, false);
    assert.equal(collector.submit({ result: { status: "ok", data: { fn: () => {} } } }).ok, false);
    assert.equal(
      collector.submit({ result: { status: "ok", data: { sym: Symbol("x") } } }).ok,
      false,
    );
    assert.equal(collector.submit({ result: { status: "ok", data: { n: Number.NaN } } }).ok, false);
    assert.equal(collector.submit({ result: new Proxy({ status: "ok", data: {} }, {}) }).ok, false);
    const getterVal = { status: "ok", data: {} };
    Object.defineProperty(getterVal.data, "trap", {
      enumerable: true,
      get() {
        throw new Error("getter should not execute");
      },
    });
    assert.equal(collector.submit({ result: getterVal }).ok, false);

    const protoPayload = JSON.parse(
      '{"status":"ok","data":{"__proto__":{"pwned":true},"constructor":"bad"}}',
    );
    assert.equal(collector.submit({ result: protoPayload }).ok, false);
    assert.equal(({} as Record<string, unknown>).pwned, undefined);

    // Schema mismatch returns field-level error so child can self-correct.
    const mismatch = collector.submit({ result: { status: "maybe", data: {} } });
    assert.equal(mismatch.ok, false);
    assert.match(mismatch.error ?? "", /status/iu);

    // Valid submission with nested credentials, secret-named key, PEM block, and bidi/NUL chars gets recursively redacted.
    const originalPayload = {
      status: "ok",
      data: {
        api_key: "super-literal-secret-999",
        nested: [
          {
            note: "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456",
            token: "ghp_123456789012345678901234567890123456",
            pem: "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC\n-----END PRIVATE KEY-----",
            bidi: "safe\u202etext\0clean",
          },
        ],
      },
    };
    const firstValid = collector.submit({ result: originalPayload });
    assert.equal(firstValid.ok, true);
    assert.equal(collector.status, "valid");

    const redacted = collector.value as {
      status: string;
      data: {
        api_key: string;
        nested: Array<{ note: string; token: string; pem: string; bidi: string }>;
      };
    };
    assert.equal(redacted.status, "ok");
    assert.equal(redacted.data.api_key, "[REDACTED CREDENTIAL]");
    assert.doesNotMatch(
      JSON.stringify(redacted),
      /super-literal-secret|eyJhbGci|ghp_12345|MIIEvQIB/u,
    );
    assert.equal(redacted.data.nested[0]!.bidi, "safetextclean");
    // Input object was not mutated.
    assert.equal(originalPayload.data.api_key, "super-literal-secret-999");

    // Invalid later call must NOT wipe already-accepted valid result.
    assert.equal(collector.submit({ result: { status: "bad" } }).ok, false);
    assert.equal(collector.status, "valid");

    // Newer valid call replaces earlier valid result (newest valid wins).
    const secondValid = collector.submit({
      result: { status: "fail", data: { reason: "updated" } },
    });
    assert.equal(secondValid.ok, true);
    assert.deepEqual(collector.value, { status: "fail", data: { reason: "updated" } });

    // Reporting turn blocks submit_result even when payload is schema-valid.
    const duringReport = collector.submit(
      { result: { status: "ok", data: { forged: true } } },
      { isReportingTurn: () => true },
    );
    assert.equal(duringReport.ok, false);
    assert.match(duringReport.error ?? "", /final text-only report turn/iu);
    assert.deepEqual(collector.value, { status: "fail", data: { reason: "updated" } });

    // Post-redaction 64 KiB cap rejects payloads that expand past 64 KiB after redaction.
    const capCollector = createSubagentStructuredOutputCollector({
      type: "object",
      required: ["items"],
      properties: { items: { type: "array", items: { type: "object" } } },
    });
    // Each {"api_key":"a"} is 15 bytes raw, expanding to {"api_key":"[REDACTED CREDENTIAL]"} (35 bytes) after redaction.
    const items = Array.from({ length: 2_500 }, () => ({ api_key: "a" }));
    assert.ok(
      Buffer.byteLength(JSON.stringify({ items }), "utf8") < SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES,
    );
    const expanded = capCollector.submit({ result: { items } });
    assert.equal(expanded.ok, false);
    assert.match(expanded.error ?? "", /64 KiB/iu);

    // Direct redactStructuredOutputValue test on secret-containing keys.
    const safeObj = redactStructuredOutputValue({
      "Bearer secret_token_12345": "value",
      normal: "ok",
    }) as Record<string, unknown>;
    assert.equal(safeObj.normal, "ok");
    assert.doesNotMatch(JSON.stringify(safeObj), /secret_token_12345/u);
  });

  it("mounts submit_result in runSubagentChild, supports self-correction, strips on reportingWarning, fails missing/invalid truthfully, and never upgrades cancelled runs", async () => {
    const runWithScript = async (
      outputSchema: Record<string, unknown> | undefined,
      script: (ctx: {
        tools: AgentTool[];
        emit: (event: AgentEvent) => void;
        beforeToolCall?: (
          context: BeforeToolCallContext,
          signal?: AbortSignal,
        ) => Promise<BeforeToolCallResult | undefined>;
        prepareNextTurn?: (arg: {
          context: { systemPrompt: string; messages: unknown[]; tools: AgentTool[] };
        }) => Promise<{ context: { tools?: AgentTool[] } } | undefined>;
      }) => Promise<{ kind: "completed" | "app_cancelled" }>,
      policy?: { maxTurns?: number },
    ) => {
      let observedTools: AgentTool[] = [];
      let observedSystemPrompt = "";
      const result = await runSubagentChild({
        authority: {
          generationId: "gen-so-1",
          chatId: "chat-so-1",
          workspaceId: "ws-so-1",
        },
        runId: "run-so-1",
        groupId: "group-so-1",
        runtime: makeTestRuntime(),
        thinkingLevel: "low",
        workspaceRoot: process.cwd(),
        permission: "full",
        inheritedCeiling: ["read_file"],
        context: { mode: "fresh", revisionHash: "ctx-1", messages: [] },
        request: {
          role: "reviewer",
          label: "Schema Reviewer",
          task: "Audit and submit JSON",
          ...(outputSchema ? { outputSchema } : {}),
        },
        policy,
        dependencies: {
          buildTools: async () => [],
          createChild: (spec) => {
            observedTools = spec.tools;
            observedSystemPrompt = spec.systemPrompt;
            const listeners = new Set<(event: AgentEvent) => void | Promise<void>>();
            const emit = (event: AgentEvent) => {
              for (const listener of listeners) void listener(event);
            };
            const child: SubagentRuntimeChild = {
              childId: "child-so-1",
              sessionId: "session-so-1",
              agent: {
                state: { messages: [] },
                subscribe(listener: (event: AgentEvent) => void | Promise<void>) {
                  listeners.add(listener);
                  return () => listeners.delete(listener);
                },
              } as never,
              prompt: async () =>
                (await script({
                  tools: spec.tools,
                  emit,
                  beforeToolCall: spec.beforeToolCall,
                  prepareNextTurn: spec.prepareNextTurnWithContext as never,
                })) as never,
              cancel: () => {},
            };
            return child;
          },
        },
      });
      return { result, observedTools, observedSystemPrompt };
    };

    // 1. Without outputSchema, submit_result is NOT mounted.
    const plain = await runWithScript(undefined, async ({ emit }) => {
      emit({ type: "turn_start" } as AgentEvent);
      emit({ type: "message_end", message: makeAssistantMessage("Plain summary.") } as AgentEvent);
      return { kind: "completed" };
    });
    assert.equal(
      plain.observedTools.some((t) => t.name === SUBMIT_RESULT_TOOL_NAME),
      false,
    );
    assert.equal(plain.result.status, "completed");
    assert.equal(plain.result.structuredOutputStatus, undefined);

    // 2. With outputSchema: invalid first submit_result returns field error; second valid succeeds.
    const valid = await runWithScript(VERDICT_SCHEMA, async ({ tools, emit }) => {
      const submitTool = tools.find((t) => t.name === SUBMIT_RESULT_TOOL_NAME)!;
      assert.ok(submitTool);
      emit({ type: "turn_start" } as AgentEvent);
      const bad = await submitTool.execute("call-1", {
        result: { verdict: "invalid_choice", issues: [] },
      });
      assert.equal((bad.details as { ok: boolean }).ok, false);
      const good = await submitTool.execute("call-2", {
        result: {
          verdict: "approve",
          issues: [{ file: "src/app.ts", message: "Looks good" }],
        },
      });
      assert.equal((good.details as { ok: boolean }).ok, true);
      emit({
        type: "message_end",
        message: makeAssistantMessage("Verified and submitted."),
      } as AgentEvent);
      return { kind: "completed" };
    });
    assert.match(valid.observedSystemPrompt, /submit_result/u);
    assert.equal(valid.result.status, "completed");
    assert.equal(valid.result.structuredOutputStatus, "valid");
    assert.equal(valid.result.outputSchemaDigest, subagentOutputSchemaDigest(VERDICT_SCHEMA));
    assert.deepEqual(valid.result.structuredOutput, {
      verdict: "approve",
      issues: [{ file: "src/app.ts", message: "Looks good" }],
    });

    // 3. Missing submit_result settles truthfully as status: "failed" with partial work.
    const missing = await runWithScript(VERDICT_SCHEMA, async ({ emit }) => {
      emit({ type: "turn_start" } as AgentEvent);
      emit({
        type: "message_end",
        message: makeAssistantMessage("Found one typo in README.md but forgot submit_result."),
      } as AgentEvent);
      return { kind: "completed" };
    });
    assert.equal(missing.result.status, "failed");
    assert.equal(missing.result.structuredOutputStatus, "missing");
    assert.equal(missing.result.structuredOutput, undefined);
    assert.match(missing.result.summary, /README\.md/u);
    assert.match(missing.result.warning ?? "", /submit_result/u);

    // 4. Only invalid submit_result settles as status: "failed" + structuredOutputStatus: "invalid".
    const invalidOnly = await runWithScript(VERDICT_SCHEMA, async ({ tools, emit }) => {
      const submitTool = tools.find((t) => t.name === SUBMIT_RESULT_TOOL_NAME)!;
      emit({ type: "turn_start" } as AgentEvent);
      await submitTool.execute("call-bad", { result: { verdict: "nope" } });
      emit({
        type: "message_end",
        message: makeAssistantMessage("Could not satisfy schema."),
      } as AgentEvent);
      return { kind: "completed" };
    });
    assert.equal(invalidOnly.result.status, "failed");
    assert.equal(invalidOnly.result.structuredOutputStatus, "invalid");
    assert.equal(invalidOnly.result.structuredOutput, undefined);

    // 5. reportingWarning strips tools and refuses submit_result so turn-limit runs fail truthfully.
    const reporting = await runWithScript(
      VERDICT_SCHEMA,
      async ({ tools, emit, prepareNextTurn, beforeToolCall }) => {
        const submitTool = tools.find((t) => t.name === SUBMIT_RESULT_TOOL_NAME)!;
        emit({ type: "turn_start" } as AgentEvent);
        // Hit maxTurns - 1 -> triggers reportingWarning!
        const prepared = await prepareNextTurn?.({
          context: { systemPrompt: "", messages: [], tools },
        });
        assert.deepEqual(prepared?.context.tools, []);
        // Even if a stale model tries to call submit_result during reporting turn, both
        // beforeToolCall AND submit_result.execute block it.
        const gate = await beforeToolCall?.({
          toolCall: {
            type: "toolCall",
            id: "call-r",
            name: SUBMIT_RESULT_TOOL_NAME,
            arguments: {},
          },
          args: { result: { verdict: "approve", issues: [] } },
          assistantMessage: makeAssistantMessage(""),
          context: { messages: [], tools },
        } as never);
        assert.equal(gate?.block, true);
        const directCall = await submitTool.execute("call-r", {
          result: { verdict: "approve", issues: [] },
        });
        assert.equal((directCall.details as { ok: boolean }).ok, false);
        emit({
          type: "message_end",
          message: makeAssistantMessage("Ran out of turns."),
        } as AgentEvent);
        return { kind: "completed" };
      },
      { maxTurns: 2 },
    );
    assert.equal(reporting.result.status, "failed");
    assert.equal(reporting.result.structuredOutputStatus, "missing");
    assert.equal(reporting.result.structuredOutput, undefined);

    // 6. Cancelled/aborted child that called submit_result earlier NEVER upgrades to "completed".
    const cancelledAfterSubmit = await runWithScript(VERDICT_SCHEMA, async ({ tools, emit }) => {
      const submitTool = tools.find((t) => t.name === SUBMIT_RESULT_TOOL_NAME)!;
      emit({ type: "turn_start" } as AgentEvent);
      const ok = await submitTool.execute("call-1", {
        result: { verdict: "approve", issues: [] },
      });
      assert.equal((ok.details as { ok: boolean }).ok, true);
      return { kind: "app_cancelled" };
    });
    assert.equal(cancelledAfterSubmit.result.status, "interrupted");
    assert.equal(cancelledAfterSubmit.result.structuredOutput, undefined);
    assert.equal(
      cancelledAfterSubmit.result.outputSchemaDigest,
      subagentOutputSchemaDigest(VERDICT_SCHEMA),
    );
  });

  it("projects fenced JSON under SECURITY BOUNDARY with fair budgeting, rejects Bot/depth-2 outputSchema, and keeps prompt declarations cache-stable", async () => {
    // Tool declaration prompt-cache stability: default omits outputSchema; static flag declares it.
    const defaultToolA = createSubagentTool({ execute: async () => "ok" }, [
      { serverId: "a", tools: ["read"] },
    ]);
    const defaultToolB = createSubagentTool({ execute: async () => "ok" }, [
      { serverId: "b", tools: ["write"] },
    ]);
    assert.equal(defaultToolA.description, defaultToolB.description);
    assert.deepEqual(defaultToolA.parameters, defaultToolB.parameters);
    const defaultTaskProps = (
      defaultToolA.parameters as {
        properties: { tasks: { items: { properties: Record<string, unknown> } } };
      }
    ).properties.tasks.items.properties;
    assert.equal("outputSchema" in defaultTaskProps, false);

    const structuredTool = createSubagentTool(
      { execute: async () => "ok" },
      [],
      false,
      [],
      false,
      false,
      undefined,
      { structuredOutputDeclared: true },
    );
    const structuredTaskProps = (
      structuredTool.parameters as {
        properties: { tasks: { items: { properties: Record<string, unknown> } } };
      }
    ).properties.tasks.items.properties;
    assert.equal("outputSchema" in structuredTaskProps, true);
    assert.match(structuredTool.description, /outputSchema/u);

    // Bot supervisor refuses outputSchema fail-closed.
    const botSupervisor = new SubagentSupervisor({
      generationId: "gen-bot-1",
      chatId: "chat-bot-1",
      workspaceId: "ws-bot-1",
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      workspaceRoot: process.cwd(),
      permission: "full",
      inheritedCeiling: ["read_file"],
      policy: { timeLimit: "bot" },
      runChild: async () => {
        throw new Error("should not run");
      },
    });
    await assert.rejects(
      () =>
        botSupervisor.execute({
          tasks: [
            { role: "scout", label: "Bot Scout", task: "Check", outputSchema: VERDICT_SCHEMA },
          ],
        }),
      /unavailable/iu,
    );

    // Foreground supervisor formats fenced verified JSON under SECURITY BOUNDARY within 24k fair budget
    // without clipping valid JSON mid-object.
    const bigPayload = {
      verdict: "approve",
      issues: Array.from({ length: 120 }, (_, i) => ({
        file: `src/module-${i}.ts`,
        message: "x".repeat(250),
      })),
    };
    const supervisor = new SubagentSupervisor({
      generationId: "gen-fg-so-1",
      chatId: "chat-fg-so-1",
      workspaceId: "ws-fg-so-1",
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      workspaceRoot: process.cwd(),
      permission: "full",
      inheritedCeiling: ["read_file"],
      runChild: async (childInput): Promise<SubagentTaskResult> => {
        if (childInput.request.label === "Small JSON") {
          return {
            role: childInput.request.role,
            label: childInput.request.label,
            status: "completed",
            summary: "Long prose ".repeat(900),
            structuredOutput: { verdict: "approve", issues: [] },
            structuredOutputStatus: "valid",
            outputSchemaDigest: subagentOutputSchemaDigest(VERDICT_SCHEMA),
          };
        }
        return {
          role: childInput.request.role,
          label: childInput.request.label,
          status: "completed",
          summary: "Oversized JSON summary.",
          structuredOutput: bigPayload,
          structuredOutputStatus: "valid",
          outputSchemaDigest: subagentOutputSchemaDigest(VERDICT_SCHEMA),
        };
      },
    });
    const output = await supervisor.execute({
      tasks: [
        { role: "reviewer", label: "Small JSON", task: "Review 1", outputSchema: VERDICT_SCHEMA },
        { role: "reviewer", label: "Huge JSON", task: "Review 2", outputSchema: VERDICT_SCHEMA },
      ],
    });
    assert.ok(output.length <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
    assert.match(output, /^SECURITY BOUNDARY:/u);
    assert.match(output, /Structured Output: valid/u);
    // Small JSON survived completely intact inside fenceAsData despite huge prose summary.
    assert.match(output, /"verdict":\s*"approve"/u);
    assert.match(output, /"issues":\s*\[\]/u);
    // Huge >24k JSON was omitted cleanly rather than sliced mid-JSON.
    assert.match(output, /omitted rather than truncated mid-JSON/u);

    // Event projector maps submit_result cleanly and never leaks schema/payload into snapshot.
    const snapshots: unknown[] = [];
    const projector = new SubagentEventProjector({
      generationId: "gen-proj-1",
      chatId: "chat-proj-1",
      workspaceId: "ws-proj-1",
      modelId: "gpt-4.1-mini",
      onSnapshot: (snap) => {
        snapshots.push(snap);
      },
    });
    projector.begin(
      { runId: "run-p-1", groupId: "g-1", childId: "c-1" },
      { role: "reviewer", label: "Reviewer", task: "Inspect", outputSchema: VERDICT_SCHEMA },
    );
    projector.running("run-p-1");
    projector.toolStarted("run-p-1", SUBMIT_RESULT_TOOL_NAME);
    await projector.flush();
    const latest = snapshots[snapshots.length - 1] as { activity?: string };
    assert.equal(latest.activity, "Submitting structured result");
    assert.doesNotMatch(JSON.stringify(snapshots), /\$defs|outputSchema/u);
  });

  it("persists digest-only metadata in V2 manifests (foreground & background), keeps legacy manifests readable, and propagates through notices, detach, and retry/resume fail-closed", async () => {
    // 1. V2 manifest parser backward compatibility + strict validation.
    const legacyManifest = {
      version: 2,
      provenance: "v2_native",
      runId: "run-legacy-1",
      generationId: "gen-1",
      childId: "child-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      task: "Inspect code",
      reusableAuthority: false,
      authority: makeAuthority({ runId: "run-legacy-1", execution: "foreground" }),
    };
    assert.ok(parseMutableSubagentPrivateRunManifestV2(legacyManifest));
    // Status without digest must fail closed.
    assert.equal(
      parseMutableSubagentPrivateRunManifestV2({
        ...legacyManifest,
        structuredOutputStatus: "valid",
      }),
      undefined,
    );
    // Valid digest + status parses cleanly.
    const digest = subagentOutputSchemaDigest(VERDICT_SCHEMA);
    const withDigest = parseMutableSubagentPrivateRunManifestV2({
      ...legacyManifest,
      outputSchemaDigest: digest,
      structuredOutputStatus: "valid",
    });
    assert.equal(withDigest?.provenance, "v2_native");
    if (withDigest?.provenance === "v2_native") {
      assert.equal(withDigest.outputSchemaDigest, digest);
      assert.equal(withDigest.structuredOutputStatus, "valid");
    }

    // 2. Real V2 store + foreground persistence stores ONLY digest + status in private manifest,
    // never raw schema or 64 KiB JSON payloads.
    const memStorage = makeMemoryV2Storage();
    const v2Store = createSubagentRunStoreV2(async () => "/tmp/unused", {
      storageFactory: () => memStorage.storage,
    });
    const dispatcher = createSubagentRunStoreDispatcher({
      selection: "v2",
      prepareV2: async () => {
        await memStorage.storage.write(
          "missing",
          JSON.stringify({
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
          }),
        );
      },
      checkpointV1Mutation: async () => {},
      v1: {} as never,
      v2: v2Store,
    });
    await dispatcher.initialize();

    const workspace = {
      id: "ws-1",
      name: "Repo",
      folderPath: process.cwd(),
      permission: "full" as const,
      createdAt: 1,
      updatedAt: 1,
    };
    const fgPersistence = createForegroundSubagentPersistenceV2({
      store: dispatcher,
      generationId: "gen-1",
      chatId: "chat-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
    });
    const prepared = await fgPersistence.prepareRun({
      identity: { runId: "run-fg-manifest", groupId: "g-1", childId: "c-1" },
      task: {
        role: "reviewer",
        label: "FG Reviewer",
        task: "Check",
        outputSchema: VERDICT_SCHEMA,
      },
      contextMode: "fresh",
      contextRevision: "ctx-1",
      deadlineMs: 60_000,
      stop: () => {},
    });
    await fgPersistence.upsert({
      version: 1,
      runId: "run-fg-manifest",
      groupId: "g-1",
      generationId: "gen-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      childId: "c-1",
      role: "reviewer",
      label: "FG Reviewer",
      taskPreview: "Check",
      state: "running",
      activity: "Running",
      revision: 1,
      startedAt: 100,
      updatedAt: 100,
      modelId: "gpt-4.1-mini",
      turns: 0,
      tools: 0,
      tokens: 0,
      warnings: [],
    });
    await prepared.complete({
      role: "reviewer",
      label: "FG Reviewer",
      status: "completed",
      summary: "Done.",
      structuredOutput: { verdict: "approve", issues: [], note: "SECRET_PAYLOAD_NEVER_PERSISTED" },
      structuredOutputStatus: "valid",
      outputSchemaDigest: digest,
    });
    await fgPersistence.upsert({
      version: 1,
      runId: "run-fg-manifest",
      groupId: "g-1",
      generationId: "gen-1",
      chatId: "chat-1",
      workspaceId: "ws-1",
      childId: "c-1",
      role: "reviewer",
      label: "FG Reviewer",
      taskPreview: "Check",
      state: "completed",
      activity: "Completed",
      revision: 2,
      startedAt: 100,
      updatedAt: 200,
      finishedAt: 200,
      modelId: "gpt-4.1-mini",
      turns: 1,
      tools: 1,
      tokens: 20,
      warnings: [],
    });
    const persistedRaw = memStorage.rawText() ?? "";
    const persistedDb = JSON.parse(persistedRaw) as {
      manifests: Array<{ outputSchemaDigest?: string; structuredOutputStatus?: string }>;
    };
    assert.equal(persistedDb.manifests[0]?.outputSchemaDigest, digest);
    assert.equal(persistedDb.manifests[0]?.structuredOutputStatus, "valid");
    assert.doesNotMatch(persistedRaw, /SECRET_PAYLOAD_NEVER_PERSISTED|\$defs/u);

    // 3. Background runtime persists digest + structuredOutputStatus, formats valid JSON cleanly,
    // preserves web/MCP outside taint on notices, and supports in-process retry + post-restart fail-closed.
    const bgStore = new MemoryBackgroundStore();
    let resolveBgDone: (() => void) | undefined;
    const bgDone = new Promise<void>((resolve) => {
      resolveBgDone = resolve;
    });
    const bgRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: bgStore },
      onTerminal: () => {
        resolveBgDone?.();
      },
      runChild: async (childInput) => {
        assert.ok(childInput.request.outputSchema);
        return {
          role: childInput.request.role,
          label: childInput.request.label,
          status: "completed",
          summary: "Audit finished cleanly.",
          structuredOutput: {
            verdict: "approve",
            issues: [{ file: "src/index.ts", message: "No defects" }],
          },
          structuredOutputStatus: "valid",
          outputSchemaDigest: digest,
        };
      },
    });
    const bgAuth = makeAuthority({
      runId: "run-bg-so-1",
      capabilities: {
        workspaceRead: true,
        workspaceWrite: false,
        shell: false,
        web: true,
        delegation: false,
        mcp: [],
      },
    });
    await bgRuntime.launch({
      prepared: {
        authority: bgAuth,
        snapshot: makeSnapshot(bgAuth),
        task: "Audit diff",
        groupId: "group-bg-so",
        outputSchemaDigest: digest,
      },
      execution: {
        runtime: makeTestRuntime(),
        thinkingLevel: "low",
        workspaceRoot: process.cwd(),
        permission: "full",
        inheritedCeiling: ["read_file"],
        request: {
          role: "reviewer",
          label: "Schema Reviewer",
          task: "Audit diff",
          outputSchema: VERDICT_SCHEMA,
        },
      },
    });
    await bgDone;
    const completedBg = await bgStore.get("run-bg-so-1");
    assert.ok(completedBg);
    assert.equal(completedBg.manifest.outputSchemaDigest, digest);
    assert.equal(completedBg.structuredOutputStatus, "valid");
    assert.match(completedBg.terminalReport ?? "", /"verdict":"approve"/u);
    assert.doesNotMatch(JSON.stringify(completedBg.snapshot), /\$defs|outputSchema|verdict/u);

    // Notice preserves outside: true taint (web capability) and fenced structured JSON.
    const noticeCard = buildSubagentNoticeCard([completedBg], []);
    assert.equal(noticeCard.outside, true);
    const noticeText = buildSubagentNoticeText("group-bg-so", [completedBg], []);
    assert.match(noticeText, /Structured output: valid\./u);
    assert.match(noticeText, /"verdict":"approve"/u);

    // formatBackgroundStructuredReport omits cleanly rather than slicing >8k JSON mid-object.
    const oversizedReport = formatBackgroundStructuredReport(
      "Summary.",
      {
        verdict: "approve",
        issues: Array.from({ length: 200 }, (_, i) => ({
          file: `f${i}.ts`,
          message: "m".repeat(60),
        })),
      },
      8_000,
    );
    assert.equal(oversizedReport.reportTruncated, true);
    assert.ok(oversizedReport.report.length <= 8_000);
    assert.match(oversizedReport.report, /omitted rather than truncated mid-JSON/u);

    // Retry adapter succeeds while outputSchema is in memory, and fails closed when unavailable (post-restart).
    let launchedRetrySchema: unknown;
    const retryAdapterInMemory = createBackgroundRetryResumeAdapter({
      getChat: async () => ({
        id: "chat-1",
        workspaceId: "ws-1",
        providerId: "openai",
        model: "gpt-4.1-mini",
      }),
      getWorkspace: async () => workspace,
      validateWorkspace: async () => {},
      resolveRuntime: async () => makeTestRuntime(),
      launch: async (launchInput) => {
        launchedRetrySchema = launchInput.execution.request.outputSchema;
      },
      resolveOutputSchema: (runId, scope) => bgRuntime.getOutputSchemaForRun(runId, scope),
    });
    assert.deepEqual(
      bgRuntime.getOutputSchemaForRun("run-bg-so-1", { chatId: "chat-1", workspaceId: "ws-1" }),
      VERDICT_SCHEMA,
    );
    assert.equal(
      bgRuntime.getOutputSchemaForRun("run-bg-so-1", { chatId: "chat-other", workspaceId: "ws-1" }),
      undefined,
    );
    assert.equal(
      bgRuntime.getOutputSchemaForRun("run-bg-so-1", { chatId: "chat-1", workspaceId: "ws-other" }),
      undefined,
    );
    await retryAdapterInMemory.retry({
      scope: { chatId: "chat-1", workspaceId: "ws-1" },
      prior: {
        ...completedBg,
        manifest: {
          ...completedBg.manifest,
          authority: makeAuthority({ runId: "run-bg-so-1" }),
        },
      },
    });
    assert.deepEqual(launchedRetrySchema, VERDICT_SCHEMA);

    const retryAdapterPostRestart = createBackgroundRetryResumeAdapter({
      getChat: async () => ({
        id: "chat-1",
        workspaceId: "ws-1",
        providerId: "openai",
        model: "gpt-4.1-mini",
      }),
      getWorkspace: async () => workspace,
      validateWorkspace: async () => {},
      resolveRuntime: async () => makeTestRuntime(),
      launch: async () => {
        throw new Error("should not launch");
      },
      resolveOutputSchema: () => undefined,
    });
    await assert.rejects(
      () =>
        retryAdapterPostRestart.retry({
          scope: { chatId: "chat-1", workspaceId: "ws-1" },
          prior: {
            ...completedBg,
            manifest: {
              ...completedBg.manifest,
              authority: makeAuthority({ runId: "run-bg-so-1" }),
            },
          },
        }),
      /original outputSchema is no longer available/iu,
    );

    // Detach foreground -> background preserves outputSchemaDigest & structuredOutputStatus.
    let detachedDoneResolve: (() => void) | undefined;
    const detachedDone = new Promise<void>((resolve) => {
      detachedDoneResolve = resolve;
    });
    const detachRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: new MemoryBackgroundStore() },
      onTerminal: () => {
        detachedDoneResolve?.();
      },
      runChild: async () => {
        throw new Error("detachedRunner should execute instead");
      },
    });
    const bridge = createSubagentBackgroundBridge({
      store: dispatcher,
      generationId: "gen-1",
      chatId: "chat-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
      inheritedCeiling: ["read_file"],
      currentWorkspace: async () => workspace,
      chatExists: async () => true,
      backgroundRuntime: detachRuntime,
      detachForegroundRun: (runId) =>
        runId === "run-fg-det"
          ? {
              runId: "run-fg-det",
              groupId: "g-det",
              authority: makeAuthority({ runId: "run-fg-det", execution: "foreground" }),
              task: {
                role: "reviewer",
                label: "Detached Reviewer",
                task: "Check",
                outputSchema: VERDICT_SCHEMA,
              },
              runtime: makeTestRuntime(),
              thinkingLevel: "low",
              workspaceRoot: process.cwd(),
              hasAllocatedWorktree: false,
              hasUpfrontBackgroundGrants: false,
              waitForResult: async () => ({
                role: "reviewer",
                label: "Detached Reviewer",
                status: "completed",
                summary: "Detached structured work.",
                structuredOutput: { verdict: "approve", issues: [] },
                structuredOutputStatus: "valid",
                outputSchemaDigest: digest,
              }),
              cancel: () => {},
              markDetached: () => {},
            }
          : undefined,
    });
    const detached = await bridge.detachRun("run-fg-det");
    await detachedDone;
    const storedDetached = await detachRuntime.getRun(detached.snapshot.runId);
    assert.ok(storedDetached);
    assert.equal(storedDetached.manifest.outputSchemaDigest, digest);
    assert.equal(storedDetached.structuredOutputStatus, "valid");
    assert.ok(
      detachRuntime.getOutputSchemaForRun(detached.snapshot.runId, {
        chatId: "chat-1",
        workspaceId: "ws-1",
      }),
    );
    assert.equal(
      detachRuntime.getOutputSchemaForRun(detached.snapshot.runId, {
        chatId: "chat-other",
        workspaceId: "ws-1",
      }),
      undefined,
    );

    // Bridge manage retry/resume also fails closed when schema is missing after restart.
    const restartedBridge = createSubagentBackgroundBridge({
      store: dispatcher,
      generationId: "gen-1",
      chatId: "chat-1",
      workspace,
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      ownerDocumentId: "doc-1",
      permission: "full",
      inheritedCeiling: ["read_file"],
      currentWorkspace: async () => workspace,
      chatExists: async () => true,
      backgroundRuntime: {
        ...detachRuntime,
        getRun: async () => storedDetached,
        getOutputSchemaForRun: () => undefined,
      },
    });
    await assert.rejects(
      () => restartedBridge.manage({ action: "retry", runId: detached.snapshot.runId }),
      /original outputSchema is no longer available/iu,
    );
    await assert.rejects(
      () =>
        restartedBridge.manage({
          action: "resume",
          runId: detached.snapshot.runId,
          instruction: "Continue",
        }),
      /original outputSchema is no longer available/iu,
    );

    await bgRuntime.shutdown(1_000);
    await detachRuntime.shutdown(1_000);
    await v2Store.close();
  });

  it("preserves parseable redacted JSON in background reports/notices, redacts nested secret containers, and keeps budgets and omission notes intact", async () => {
    // 1. Secret-named keys holding strings, arrays, nested objects, and inline secret assignments
    // survive collector -> background runtime -> projectBackgroundTerminalReportV2 -> buildSubagentNoticeText
    // as valid parseable JSON with every secret redacted.
    const auditSchema = validateAndFreezeSubagentOutputSchema({
      type: "object",
      properties: {
        secret: { type: "string" },
        token: { type: "string" },
        verdict: { type: "string" },
        summary: { type: "string" },
        api_key: { type: "array", items: { type: "string" } },
        credentials: {
          type: "object",
          properties: {
            primary: { type: "string" },
            nested: {
              type: "object",
              properties: { secondary: { type: "string" } },
              required: ["secondary"],
              additionalProperties: false,
            },
            count: { type: "integer" },
          },
          required: ["primary", "nested", "count"],
          additionalProperties: false,
        },
      },
      required: ["secret", "token", "verdict", "summary", "api_key", "credentials"],
      additionalProperties: false,
    });
    const collector = createSubagentStructuredOutputCollector(auditSchema.schema);
    const submitOutcome = collector.submit(
      {
        result: {
          secret: "sk-ant-12345678901234567890123456",
          token: "plain-status",
          verdict: "approve",
          summary: "ok; token=my-secret-value-123456",
          api_key: ["live-secret-987654321"],
          credentials: {
            primary: "live-secret-987654321",
            nested: { secondary: "another-secret-value-999" },
            count: 2,
          },
        },
      },
      { isReportingTurn: () => false },
    );
    assert.equal(submitOutcome.ok, true);
    assert.ok(collector.value);

    const bgStore = new MemoryBackgroundStore();
    let bgDoneResolve: (() => void) | undefined;
    const bgDone = new Promise<void>((resolve) => {
      bgDoneResolve = resolve;
    });
    const bgRuntime = createBackgroundSubagentRuntimeV2({
      store: { selection: "v2", background: bgStore },
      onTerminal: () => {
        bgDoneResolve?.();
      },
      runChild: async () => ({
        role: "reviewer",
        label: "Redaction Reviewer",
        status: "completed",
        summary: "Audit completed cleanly.",
        structuredOutput: collector.value,
        structuredOutputStatus: "valid",
        outputSchemaDigest: auditSchema.digest,
      }),
    });
    const bgAuth = makeAuthority({ runId: "run-bg-redact-1", execution: "background" });
    await bgRuntime.launch({
      prepared: {
        authority: bgAuth,
        snapshot: makeSnapshot(bgAuth),
        task: "Audit secrets",
        groupId: "group-bg-redact",
        outputSchemaDigest: auditSchema.digest,
      },
      execution: {
        runtime: makeTestRuntime(),
        thinkingLevel: "low",
        workspaceRoot: process.cwd(),
        permission: "full",
        inheritedCeiling: ["read_file"],
        request: {
          role: "reviewer",
          label: "Redaction Reviewer",
          task: "Audit secrets",
          outputSchema: auditSchema.schema,
        },
      },
    });
    await bgDone;

    const completed = await bgStore.get("run-bg-redact-1");
    assert.ok(completed?.terminalReport);
    assert.doesNotMatch(
      completed.terminalReport,
      /sk-ant-123456|plain-status|my-secret-value-123456|live-secret-987654321|another-secret-value-999|REDACTED ENCODED TEXT/u,
    );
    const reportJsonMatch = completed.terminalReport.match(
      /Verified structured output \(JSON\):\n([^\n]+)$/u,
    );
    assert.ok(
      reportJsonMatch?.[1],
      `Expected intact JSON in terminalReport: ${completed.terminalReport}`,
    );
    const parsedReport = JSON.parse(reportJsonMatch[1]) as {
      secret: string;
      token: string;
      verdict: string;
      summary: string;
      api_key: string[];
      credentials: { primary: string; nested: { secondary: string }; count: number };
    };
    assert.equal(parsedReport.verdict, "approve");
    assert.equal(parsedReport.secret, "[REDACTED CREDENTIAL]");
    assert.equal(parsedReport.token, "[REDACTED CREDENTIAL]");
    assert.deepEqual(parsedReport.api_key, ["[REDACTED CREDENTIAL]"]);
    assert.equal(parsedReport.credentials.primary, "[REDACTED CREDENTIAL]");
    assert.equal(parsedReport.credentials.nested.secondary, "[REDACTED CREDENTIAL]");
    assert.equal(parsedReport.credentials.count, 2);
    assert.doesNotMatch(parsedReport.summary, /my-secret-value-123456/u);

    const noticeText = buildSubagentNoticeText("group-bg-redact", [completed], []);
    assert.doesNotMatch(
      noticeText,
      /sk-ant-123456|plain-status|my-secret-value-123456|live-secret-987654321|another-secret-value-999|REDACTED ENCODED TEXT/u,
    );
    const noticeJsonMatch = noticeText.match(/Verified structured output \(JSON\):\n([^\n]+)/u);
    assert.ok(noticeJsonMatch?.[1], `Expected intact JSON in noticeText: ${noticeText}`);
    const parsedNotice = JSON.parse(noticeJsonMatch[1]) as typeof parsedReport;
    assert.deepEqual(parsedNotice, parsedReport);
    await bgRuntime.shutdown(1_000);

    // 2. Negative security tests: sibling secrets and non-exact placeholders are NEVER bypassed.
    const siblingLeak =
      '{"secret":"[REDACTED CREDENTIAL]","api_key":"sk-ant-real-12345678901234567890"}';
    const sanitizedSibling = sanitizeSubagentText(siblingLeak);
    assert.doesNotMatch(sanitizedSibling, /sk-ant-real-12345678901234567890/u);
    assert.doesNotMatch(
      sanitizeSubagentSnapshotText(siblingLeak),
      /sk-ant-real-12345678901234567890/u,
    );

    const tailLeak = '{"secret":"[REDACTED CREDENTIAL] leaked-secret-tail","verdict":"approve"}';
    assert.doesNotMatch(sanitizeSubagentText(tailLeak), /leaked-secret-tail/u);
    assert.doesNotMatch(sanitizeSubagentSnapshotText(tailLeak), /leaked-secret-tail/u);

    const mixedArrayLeak =
      '{"api_key":["[REDACTED CREDENTIAL]","live-secret-987654321"],"verdict":"approve"}';
    assert.doesNotMatch(sanitizeSubagentText(mixedArrayLeak), /live-secret-987654321/u);
    assert.doesNotMatch(sanitizeSubagentSnapshotText(mixedArrayLeak), /live-secret-987654321/u);

    const secretKeyInsideObject =
      '{"credentials":{"sk-ant-api03-secretvalue1234567890abcdef":"[REDACTED CREDENTIAL]"},"verdict":"approve"}';
    assert.doesNotMatch(
      sanitizeSubagentText(secretKeyInsideObject),
      /sk-ant-api03-secretvalue1234567890abcdef/u,
    );
    assert.doesNotMatch(
      sanitizeSubagentSnapshotText(secretKeyInsideObject),
      /sk-ant-api03-secretvalue1234567890abcdef/u,
    );

    const bypassRepros: ReadonlyArray<readonly [string, RegExp]> = [
      ['token: "[REDACTED]" my-real-secret-value-12345', /my-real-secret-value-12345/u],
      ['"token": "[REDACTED]" my-real-secret-value-12345', /my-real-secret-value-12345/u],
      ['secret: {"a":"[REDACTED]"} real-secret-after-object', /real-secret-after-object/u],
      ['DATABASE_URL="[REDACTED]" my-real-db-password-12345', /my-real-db-password-12345/u],
      ['API_KEY="[REDACTED]" super-secret-key-99999', /super-secret-key-99999/u],
      ['{"password":{"pin":847291}}', /847291/u],
      ['password: {"pin": 847291}', /847291/u],
      ['{"token":{"a":12345678901234567890}}', /12345678901234567890/u],
    ];
    for (const [sample, forbidden] of bypassRepros) {
      assert.doesNotMatch(
        sanitizeSubagentText(sample),
        forbidden,
        `sanitizeSubagentText leaked secret for ${sample}`,
      );
      assert.doesNotMatch(
        sanitizeSubagentSnapshotText(sample),
        forbidden,
        `sanitizeSubagentSnapshotText leaked secret for ${sample}`,
      );
    }
    assert.doesNotMatch(
      sanitizeSubagentSnapshotText('{"recovery_codes":[123456,654321]}'),
      /123456|654321/u,
    );

    // 3. Expanding redactions in summary never push formatted background report over 8,000 chars or clip JSON.
    const expandingPayload = { verdict: "approve", summary: "x".repeat(7_912) };
    const formatted = formatBackgroundStructuredReport(
      "api_key=1234\n/a/0\n/a/1",
      expandingPayload,
      8_000,
    );
    assert.ok(formatted.report.length <= 8_000);
    const projected = projectBackgroundTerminalReportV2(formatted.report);
    assert.ok(projected.terminalReport);
    assert.ok(projected.terminalReport.length <= 8_000);
    assert.equal(projected.reportTruncated, false);
    const projectedJsonMatch = projected.terminalReport.match(
      /Verified structured output \(JSON\):\n([^\n]+)$/u,
    );
    assert.ok(
      projectedJsonMatch?.[1],
      `Expected unclipped JSON after projection: ${projected.terminalReport}`,
    );
    const parsedProjected = JSON.parse(projectedJsonMatch[1]) as {
      verdict: string;
      summary: string;
    };
    assert.equal(parsedProjected.verdict, "approve");
    assert.equal(parsedProjected.summary.length, 7_912);

    // 4. Foreground supervisor preserves omissionNote even when summary alone exceeds the task budget.
    const supervisor = new SubagentSupervisor({
      generationId: "gen-fg-omission-1",
      chatId: "chat-fg-omission-1",
      workspaceId: "ws-fg-omission-1",
      runtime: makeTestRuntime(),
      thinkingLevel: "low",
      workspaceRoot: process.cwd(),
      permission: "full",
      inheritedCeiling: ["read_file"],
      runChild: async (childInput): Promise<SubagentTaskResult> => ({
        role: childInput.request.role,
        label: childInput.request.label ?? childInput.request.role,
        status: "completed",
        summary: "S".repeat(8_000),
        structuredOutput: {
          verdict: "approve",
          issues: Array.from({ length: 180 }, (_, index) => ({
            file: `src/mod-${index}.ts`,
            message: "detailed finding ".repeat(6),
          })),
        },
        structuredOutputStatus: "valid",
        outputSchemaDigest: subagentOutputSchemaDigest(VERDICT_SCHEMA),
      }),
    });
    const batch = await supervisor.execute({
      tasks: [1, 2, 3, 4].map((index) => ({
        role: "reviewer",
        label: `Reviewer ${index}`,
        task: `Review shard ${index}`,
        outputSchema: VERDICT_SCHEMA,
      })),
    });
    assert.ok(batch.length <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
    const omissionMatches = batch.match(/omitted rather than truncated mid-JSON/gu) ?? [];
    assert.equal(
      omissionMatches.length,
      4,
      `Expected all 4 tasks to preserve omissionNote, got ${omissionMatches.length}`,
    );
  });
});
